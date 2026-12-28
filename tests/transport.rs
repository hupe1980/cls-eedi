//! MQTT routing and independent-broker regressions.
use cls_eedi::transport::{Role, RouteError, Routes, Target};
use cls_eedi::wire::Kind;

#[test]
fn routes_are_exact_and_canonical() {
    let id = "meter/出 %2F+#$\x00\x7f";
    let routes = Routes::new("site/A/in", "site/A/out")
        .unwrap()
        .with_ship(id)
        .unwrap();
    let target = Target::Ship(id.to_owned());
    let topic = routes.topic(Role::Backend, &target).unwrap();
    assert_eq!(topic, "site/A/in/ship/meter%2F出%20%252F%2B%23%24%00%7F");
    assert_eq!(routes.receive(Role::LocalDevice, &topic, false), Ok(target));
    for invalid in [
        "site/B/in",
        "site/A/input",
        "site/A/in/ship/other",
        "site/A/in/ship/%4D",
        "site/A/in/ship/%2f",
        "site/A/in/ship/a/b",
        "site/A/in/ship/%",
    ] {
        assert!(routes.receive(Role::LocalDevice, invalid, false).is_err());
    }
    for invalid in [
        "",
        "site/A/#",
        "site/A/",
        "site//A",
        "x\0y",
        "$share/g/topic",
        "site/A/in",
        "site/A",
        "site/A/in/nested",
    ] {
        assert!(Routes::new("site/A/in", invalid).is_err());
    }
    assert!(routes.with_ship("x".repeat(65535)).is_err());
}

#[test]
fn only_presence_can_be_retained_and_only_on_its_route() {
    let routes = Routes::new("d/a", "u/a").unwrap();
    assert_eq!(
        routes.receive(Role::LocalDevice, "d/a", true),
        Err(RouteError::Retain)
    );
    assert!(routes
        .receive(Role::LocalDevice, "d/a/deviceStatus", true)
        .is_err());
    assert!(routes
        .receive(Role::Backend, "u/a/deviceStatus", false)
        .is_err());
    assert_eq!(
        routes.receive(Role::Backend, "u/a/deviceStatus", true),
        Ok(Target::Presence)
    );
    assert!(Routes::check_kind(Role::LocalDevice, &Target::Presence, Kind::State).is_err());
    assert!(Routes::check_kind(Role::LocalDevice, &Target::Local, Kind::Control).is_err());
}

#[cfg(feature = "mqtt")]
mod broker {
    use super::*;
    use cls_eedi::transport::mqtt::{Broker, Error, Session, SessionEvent};
    use cls_eedi::wire::{Message, Payload, Read};
    use rumqttc::{AsyncClient, Event, EventLoop, Incoming, MqttOptions, PublishOptions};
    use std::net::{IpAddr, Ipv4Addr};
    use std::time::Duration;
    use uuid::Uuid;

    const LIMIT: Duration = Duration::from_secs(10);

    /// Wait for an event of `session` while the other sessions stay connected.
    async fn until<T>(
        session: &mut Session,
        others: &mut [&mut Session],
        mut check: impl FnMut(SessionEvent) -> Option<T>,
    ) -> T {
        let wait = async {
            loop {
                if let Some(found) = check(session.next().await.unwrap()) {
                    return found;
                }
            }
        };
        let alone = others.is_empty();
        let idle = futures_util::future::join_all(others.iter_mut().map(|other| async {
            loop {
                other.next().await.unwrap();
            }
        }));
        tokio::select! {
            found = wait => found,
            _ = idle, if !alone => unreachable!(),
            () = tokio::time::sleep(LIMIT) => panic!("broker event timed out"),
        }
    }
    async fn ready(session: &mut Session) {
        until(session, &mut [], |event| {
            matches!(event, SessionEvent::Ready).then_some(())
        })
        .await;
    }
    async fn presence(
        session: &mut Session,
        others: &mut [&mut Session],
    ) -> (String, bool, Option<i64>) {
        until(session, others, |event| match event {
            SessionEvent::Message {
                target: Target::Presence,
                message,
            } => match &message.payload {
                Payload::LocalDeviceStatus(s) => {
                    Some((message.id.clone(), s.connected, s.timestamp))
                }
                _ => None,
            },
            _ => None,
        })
        .await
    }
    async fn message(session: &mut Session, others: &mut [&mut Session]) -> (Target, Box<Message>) {
        until(session, others, |event| match event {
            SessionEvent::Message { target, message } if target != Target::Presence => {
                Some((target, message))
            }
            _ => None,
        })
        .await
    }
    /// Drive a raw client, which bypasses the router, to one incoming packet.
    async fn raw<T>(events: &mut EventLoop, mut check: impl FnMut(Incoming) -> Option<T>) -> T {
        let wait = async {
            loop {
                if let Event::Incoming(packet) = events.poll().await.unwrap() {
                    if let Some(found) = check(packet) {
                        return found;
                    }
                }
            }
        };
        tokio::time::timeout(LIMIT, wait).await.unwrap()
    }

    #[test]
    fn tls_uses_the_compiled_provider_without_the_process_default() {
        use rumqttc::tokio_rustls::rustls::crypto::CryptoProvider;
        const ANCHOR: &str = "-----BEGIN CERTIFICATE-----
MIIBdTCCARqgAwIBAgIUH4Q1ilYNLhTogcKQziFbDePG4gYwCgYIKoZIzj0EAwIw
HzEdMBsGA1UEAwwUY2xzLWVlZGkgdGVzdCBhbmNob3IwIBcNMjYxMTMwMDYxNTE1
WhgPMjEyNjExMDYwNjE1MTVaMB8xHTAbBgNVBAMMFGNscy1lZWRpIHRlc3QgYW5j
aG9yMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAELLSn8MsygVbkvafSHmHfn8Cc
NOW178L9ZPVf+95qrb4tr6IzRtxUe9dawkCWrWWryhU2o93EwtYbF96y8sAsK6My
MDAwHQYDVR0OBBYEFMhM2/iMLQlCH4bOJp8aPvVA/0YlMA8GA1UdEwEB/wQFMAMB
Af8wCgYIKoZIzj0EAwIDSQAwRgIhAMJ5SzVuesoZSsYU58CUPgeGn1cZT+/E1/FW
yhXP/opkAiEAmjF6Q90ThLwvVQWoKN6H14hBYFtOXRY4zmFnW/ibfA0=
-----END CERTIFICATE-----
";
        assert!(CryptoProvider::get_default().is_none());
        Broker::tls("gw", "broker.example", 8883, ANCHOR.into(), None).unwrap();
        assert!(CryptoProvider::get_default().is_none());
    }

    #[test]
    fn plaintext_is_restricted_to_numeric_loopback() {
        assert!(Broker::loopback("test", IpAddr::V4(Ipv4Addr::UNSPECIFIED), 1883).is_err());
        assert!(Broker::loopback("", IpAddr::V4(Ipv4Addr::LOCALHOST), 1883).is_err());
    }

    /// Provision the disposable CA and broker with scripts/check-mqtt.sh.
    #[tokio::test]
    #[ignore = "requires the mutual TLS broker configured by scripts/check-mqtt.sh"]
    async fn independent_mqtt5_mutual_tls() {
        let dir = std::path::PathBuf::from(
            std::env::var("CLS_EEDI_TEST_PKI").expect("set CLS_EEDI_TEST_PKI"),
        );
        let pem = |name: &str| std::fs::read(dir.join(name)).unwrap();
        let port = std::env::var("CLS_EEDI_TLS_PORT")
            .expect("set CLS_EEDI_TLS_PORT")
            .parse()
            .unwrap();
        let make = |role, ca: &str, authenticate: bool| {
            let client_id = format!("tls-{}", Uuid::new_v4());
            let identity = match role {
                Role::Backend => "backend",
                Role::LocalDevice => "device-a",
            };
            let cert = authenticate.then(|| {
                (
                    pem(&format!("{identity}.crt")),
                    pem(&format!("{identity}.key")),
                )
            });
            let broker = Broker::tls(&client_id, "127.0.0.1", port, pem(ca), cert).unwrap();
            Session::new(
                broker,
                role,
                Routes::new("grid/down/A", "grid/up/A").unwrap(),
                "mtls",
            )
            .unwrap()
        };
        let mut device = make(Role::LocalDevice, "ca.crt", true);
        ready(&mut device).await;
        let mut backend = make(Role::Backend, "ca.crt", true);
        ready(&mut backend).await;
        let (_, connected, timestamp) = presence(&mut backend, &mut [&mut device]).await;
        assert!(connected && timestamp.is_some());
        device.disconnect(Duration::from_secs(5)).await.unwrap();
        let (_, connected, timestamp) = presence(&mut backend, &mut []).await;
        assert!(!connected && timestamp.is_none());
        backend.disconnect(Duration::from_secs(5)).await.unwrap();
        for (ca, identity) in [("untrusted.crt", true), ("ca.crt", false)] {
            let mut rejected = make(Role::Backend, ca, identity);
            let result = tokio::time::timeout(LIMIT, rejected.next()).await.unwrap();
            assert!(matches!(result, Err(Error::Connection(_))), "{result:?}");
        }
    }

    /// Cross identity checks deliberately use a raw client to bypass our local router.
    #[tokio::test]
    #[ignore = "requires the identity-bound EMQX configuration in scripts/check-mqtt.sh"]
    async fn independent_mqtt5_certificate_acls() {
        use cls_eedi::wire::{Control, Meter, MeterSource, Notify, State};
        use rumqttc::{PubAckReason, QoS, SubscribeReasonCode, Transport};
        let dir = std::path::PathBuf::from(std::env::var("CLS_EEDI_TEST_PKI").unwrap());
        let pem = |file: &str| std::fs::read(dir.join(file)).unwrap();
        let identity = |cn: &str| Some((pem(&format!("{cn}.crt")), pem(&format!("{cn}.key"))));
        let port = std::env::var("CLS_EEDI_TLS_PORT").unwrap().parse().unwrap();
        let make = |cn: &str, role, site| {
            let broker = Broker::tls(cn, "127.0.0.1", port, pem("ca.crt"), identity(cn)).unwrap();
            let routes =
                Routes::new(format!("grid/down/{site}"), format!("grid/up/{site}")).unwrap();
            Session::new(broker, role, routes, cn).unwrap()
        };
        let mut device_b = make("device-b", Role::LocalDevice, "B");
        let mut backend = make("backend", Role::Backend, "B");
        ready(&mut backend).await;
        ready(&mut device_b).await;
        let (_, online, _) = presence(&mut backend, &mut [&mut device_b]).await;
        assert!(online);

        // A supplies B's MQTT client ID and the backend's CONNECT username.
        // EMQX maps both fields from the certificate it verified during mTLS.
        let mut options = MqttOptions::new("device-b", ("127.0.0.1", port));
        options.set_transport(Transport::tls(pem("ca.crt"), identity("device-a"), None));
        options.set_credentials("backend", "unused");
        let (client, mut events) = AsyncClient::builder(options).capacity(8).build();
        raw(&mut events, |packet| {
            matches!(packet, Incoming::ConnAck(_)).then_some(())
        })
        .await;
        for (filter, expected) in [
            ("grid/up/B/#", SubscribeReasonCode::NotAuthorized),
            ("grid/up/#", SubscribeReasonCode::NotAuthorized),
            (
                "grid/down/A/#",
                SubscribeReasonCode::Success(QoS::AtLeastOnce),
            ),
        ] {
            client.try_subscribe(filter, QoS::AtLeastOnce).unwrap();
            let codes = raw(&mut events, |packet| match packet {
                Incoming::SubAck(ack) => Some(ack.return_codes),
                _ => None,
            })
            .await;
            assert_eq!(codes, [expected]);
        }
        let attempted = Message::new("denied-control", "backend", Control::notify(Notify::off()));
        client
            .try_publish(
                "grid/down/B",
                attempted.encode().unwrap(),
                PublishOptions::at_least_once(),
            )
            .unwrap();
        let reason = raw(&mut events, |packet| match packet {
            Incoming::PubAck(ack) => Some(ack.reason),
            _ => None,
        })
        .await;
        assert_eq!(reason, PubAckReason::NotAuthorized);

        let read = Message::new("allowed-B", "backend", Payload::Read(Read::All));
        backend.publish(&Target::Local, &read).unwrap();
        // B must receive only its authorized backend request.
        let (_, received) = message(&mut device_b, &mut [&mut backend]).await;
        assert_eq!(*received, read);
        let state = Message::new(
            "observation-B",
            "device-b",
            Payload::State(State {
                timestamp: 1_800_000_000,
                measurements: Some(vec![Meter::new("B-grid", MeterSource::Gcp)]),
                ..State::default()
            }),
        )
        .related_to(&read.id);
        device_b.publish(&Target::Local, &state).unwrap();
        let (_, received) = message(&mut backend, &mut [&mut device_b]).await;
        assert_eq!(*received, state);

        // A can still receive on its allowed route. The first publication after
        // the denials must be the marker, without B's preceding telemetry.
        backend.disconnect(Duration::from_secs(2)).await.unwrap();
        let mut backend_a = make("backend", Role::Backend, "A");
        ready(&mut backend_a).await;
        let marker = Message::new("allowed-A", "backend", Payload::Read(Read::All));
        backend_a.publish(&Target::Local, &marker).unwrap();
        let received = raw(&mut events, |packet| match packet {
            Incoming::Publish(packet) => Some(packet),
            _ => None,
        });
        let packet = tokio::select! {
            packet = received => packet,
            event = async { loop { backend_a.next().await.unwrap(); } } => event,
        };
        assert_eq!(&packet.topic[..], b"grid/down/A");
        assert_eq!(Message::decode(&packet.payload).unwrap(), marker);
    }

    /// Run against a disposable, anonymous MQTT 5 broker bound to loopback.
    #[tokio::test]
    #[ignore = "requires a real broker; set CLS_EEDI_BROKER_PORT and pass --ignored"]
    async fn independent_mqtt5_broker() {
        let port: u16 = std::env::var("CLS_EEDI_BROKER_PORT")
            .expect("set CLS_EEDI_BROKER_PORT")
            .parse()
            .unwrap();
        let prefix = format!("eedi-tests/{}", Uuid::new_v4());
        let down = format!("{prefix}/down");
        let routes = Routes::new(&down, format!("{prefix}/up"))
            .unwrap()
            .with_ship("abc/%")
            .unwrap();
        let make = |role, tag: &str| {
            let id = format!("test-{tag}-{}", Uuid::new_v4());
            let broker = Broker::loopback(&id, Ipv4Addr::LOCALHOST.into(), port).unwrap();
            Session::new(broker, role, routes.clone(), tag).unwrap()
        };
        let mut backend = make(Role::Backend, "backend");
        let mut device = make(Role::LocalDevice, "device");
        ready(&mut device).await;
        ready(&mut backend).await;
        let (online_id, connected, timestamp) = presence(&mut backend, &mut [&mut device]).await;
        assert!(connected && timestamp.is_some());

        let target = Target::Ship("abc/%".into());
        let read = Message::new("query", "backend", Payload::Read(Read::All));
        backend.publish(&target, &read).unwrap();
        let (actual, received) = message(&mut device, &mut [&mut backend]).await;
        assert_eq!((actual, *received), (target, read.clone()));

        // Bypass the send guard with a separate MQTT client to exercise receiver
        // admission for a *live* retained publication.
        let id = format!("test-producer-{}", Uuid::new_v4());
        let options = MqttOptions::new(id, ("127.0.0.1", port));
        let (client, mut events) = AsyncClient::builder(options).capacity(4).build();
        let mut send_raw = async |retain: bool, bytes: Vec<u8>| {
            let options = PublishOptions::at_least_once().retain(retain);
            client.try_publish(down.as_str(), bytes, options).unwrap();
            raw(&mut events, |packet| {
                matches!(packet, Incoming::PubAck(_)).then_some(())
            })
            .await;
        };
        let invalid_event = |event| matches!(event, SessionEvent::Invalid { .. }).then_some(());
        let retained_event =
            |event| matches!(event, SessionEvent::Rejected(RouteError::Retain)).then_some(());
        let template: serde_json::Value = serde_json::from_slice(&read.encode().unwrap()).unwrap();
        // An incompatible acknowledgement must produce no response. Publish it
        // ahead of a bad read on the same connection: the first response must
        // be the ack for the read.
        let mut incompatible_ack = template.clone();
        incompatible_ack["id"] = "old-ack".into();
        incompatible_ack["relation"] = "previous".into();
        incompatible_ack["type"] = "de.keo-connectivity.clseedi.ack".into();
        incompatible_ack["data"] = serde_json::json!({"protocol":"2.0.0","errorNumber":0});
        send_raw(false, serde_json::to_vec(&incompatible_ack).unwrap()).await;
        until(&mut device, &mut [], invalid_event).await;
        for (id, data, code) in [
            ("wrong-major", serde_json::json!({"protocol":"2.0.0"}), 2u64),
            (
                "bad-shape",
                serde_json::json!({"protocol":"1.2.0","parameters":5}),
                1u64,
            ),
        ] {
            let mut invalid = template.clone();
            invalid["id"] = id.into();
            invalid["data"] = data;
            send_raw(false, serde_json::to_vec(&invalid).unwrap()).await;
            until(&mut device, &mut [], invalid_event).await;
            let (target, reply) = message(&mut backend, &mut [&mut device]).await;
            assert_eq!(target, Target::Local);
            assert_eq!(reply.relation.as_deref(), Some(id));
            assert!(matches!(&reply.payload, Payload::Ack(ack) if ack.error_number == code));
        }
        send_raw(true, read.encode().unwrap()).await;
        until(&mut device, &mut [], retained_event).await;

        drop(device);
        let (offline_id, connected, timestamp) = presence(&mut backend, &mut []).await;
        assert!(!connected && timestamp.is_none());
        assert_ne!(online_id, offline_id);

        // A fresh subscription receives the same stored offline will.
        let mut observer = make(Role::Backend, "observer");
        ready(&mut observer).await;
        let stored = presence(&mut observer, &mut []).await;
        assert_eq!(stored, (offline_id, false, None));
        let mut reconnected = make(Role::LocalDevice, "device");
        ready(&mut reconnected).await;
        // Retained control is rejected on subscription replay too.
        until(&mut reconnected, &mut [], retained_event).await;
        let (reconnected_id, connected, timestamp) =
            presence(&mut backend, &mut [&mut reconnected]).await;
        assert!(connected && timestamp.is_some());
        assert_ne!(reconnected_id, online_id);
    }
}
