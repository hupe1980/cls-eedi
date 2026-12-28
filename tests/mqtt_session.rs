//! The MQTT session against a scripted broker, one packet at a time.
#![cfg(feature = "mqtt")]

use cls_eedi::{
    engine::{Clock, ControlPath, LocalDevice},
    transport::{
        mqtt::{Broker, Error, PublishError, Session, SessionEvent, Undelivered},
        Role, RouteError, Routes, Target,
    },
    wire::{Control, Limit, Message, Payload, Power, Read},
};
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{advance, pause, resume, timeout, Instant},
};

const DOWN: &str = "site/down";
const UP: &str = "site/up";

struct Peer(TcpStream);

struct Packet {
    kind: u8,
    body: Vec<u8>,
}

struct Publication {
    id: [u8; 2],
    properties: Vec<u8>,
    message: Message,
}

impl Packet {
    fn publication(&self) -> Publication {
        assert_eq!(self.kind & 0xf6, 0x32, "expected QoS 1 PUBLISH");
        let topic = 2 + usize::from(u16::from_be_bytes([self.body[0], self.body[1]]));
        let properties = topic + 3 + usize::from(self.body[topic + 2]);
        Publication {
            id: [self.body[topic], self.body[topic + 1]],
            properties: self.body[topic + 3..properties].to_vec(),
            message: Message::decode(&self.body[properties..]).unwrap(),
        }
    }
}

impl Peer {
    async fn read(&mut self) -> Packet {
        let kind = self.0.read_u8().await.unwrap();
        let mut length = 0usize;
        for shift in [0, 7, 14, 21] {
            let byte = self.0.read_u8().await.unwrap();
            length |= usize::from(byte & 127) << shift;
            if byte & 128 == 0 {
                break;
            }
        }
        let mut body = vec![0; length];
        self.0.read_exact(&mut body).await.unwrap();
        Packet { kind, body }
    }

    async fn write(&mut self, bytes: &[u8]) {
        self.0.write_all(bytes).await.unwrap();
    }

    /// Answer CONNECT with these properties and SUBSCRIBE with QoS 1.
    async fn admit(&mut self, properties: &[u8]) {
        assert_eq!(self.read().await.kind, 0x10);
        let length = properties.len() as u8;
        self.write(&[&[0x20, 3 + length, 0, 0, length], properties].concat())
            .await;
        let subscribe = self.read().await;
        assert_eq!(subscribe.kind, 0x82);
        self.write(&[0x90, 4, subscribe.body[0], subscribe.body[1], 0, 1])
            .await;
    }

    async fn confirm(&mut self, id: [u8; 2], reason: u8) {
        self.write(&[0x40, 4, id[0], id[1], reason, 0]).await;
    }
}

fn publish(topic: &str, retain: bool, payload: &[u8]) -> Vec<u8> {
    let mut length = 2 + topic.len() + 2 + 1 + payload.len();
    let mut packet = vec![0x32 | u8::from(retain)];
    while length > 127 {
        packet.push(length as u8 & 127 | 128);
        length >>= 7;
    }
    packet.push(length as u8);
    packet.extend((topic.len() as u16).to_be_bytes());
    packet.extend(topic.as_bytes());
    packet.extend([0, 7, 0]);
    packet.extend(payload);
    packet
}

async fn listen(role: Role) -> (TcpListener, Session) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let broker = Broker::loopback("client", Ipv4Addr::LOCALHOST.into(), port).unwrap();
    let routes = Routes::new(DOWN, UP).unwrap();
    let session = Session::new(broker, role, routes, "tester").unwrap();
    (listener, session)
}

async fn accept(listener: &TcpListener) -> Peer {
    Peer(listener.accept().await.unwrap().0)
}

/// A subscribed session and its broker side. A device's online presence is confirmed.
async fn ready(role: Role) -> (Peer, Session) {
    let (listener, mut session) = listen(role).await;
    let broker = async {
        let mut peer = accept(&listener).await;
        peer.admit(&[]).await;
        peer
    };
    let (mut peer, event) = tokio::join!(broker, session.next());
    assert!(matches!(event, Ok(SessionEvent::Ready)));
    if role == Role::LocalDevice {
        let presence = async {
            let packet = peer.read().await;
            assert_eq!(packet.kind, 0x33, "presence is retained");
            let presence = packet.publication();
            assert!(
                matches!(presence.message.payload, Payload::LocalDeviceStatus(s) if s.connected)
            );
            peer.confirm(presence.id, 0).await;
        };
        tokio::select! {
            () = presence => {}
            event = session.next() => panic!("{event:?}"),
        }
    }
    (peer, session)
}

fn limit(id: &str) -> Message {
    Message::new(
        id,
        "operator",
        Control::limits(Power::consumption(Limit::active(4200))),
    )
}

fn control(id: &str) -> Vec<u8> {
    publish(DOWN, false, &limit(id).encode().unwrap())
}

const PING_ANSWER: [u8; 2] = [0xd0, 0];

#[tokio::test]
async fn a_dropped_wait_keeps_the_connection_attempt() {
    let (listener, mut session) = listen(Role::Backend).await;
    let short = Duration::from_millis(20);
    let mut peer = tokio::select! {
        peer = accept(&listener) => peer,
        event = session.next() => panic!("{event:?}"),
    };
    // No CONNACK yet. Each expired wait must leave the attempt in place.
    for _ in 0..3 {
        assert!(timeout(short, session.next()).await.is_err());
    }
    let (event, ()) = tokio::join!(session.next(), peer.admit(&[]));
    assert!(matches!(event, Ok(SessionEvent::Ready)));
    assert!(timeout(short, listener.accept()).await.is_err());
}

// An attacker on the path holds back every packet to the device.
#[tokio::test]
async fn held_back_packets_end_the_session_within_thirty_seconds() {
    let (mut peer, mut session) = ready(Role::LocalDevice).await;
    let mut device = LocalDevice::new(ControlPath::ControlBox, DOWN, "device");
    pause();
    // From here on nothing reaches the device. The runtime skips idle time.
    let held = control("held");
    let start = Instant::now();
    let error = session.next().await.unwrap_err();
    assert!(matches!(error, Error::Connection(_)), "{error}");
    // Tokio rounds timers up to the next millisecond.
    assert!(start.elapsed() <= Duration::from_millis(30_010));
    // The attacker lets go. The command has nowhere to arrive.
    let _ = peer.0.write_all(&held).await;
    assert!(matches!(session.next().await, Err(Error::Closed)));
    assert!(device.pending().next().is_none());
    let now = Clock::new(1_800_000_000, 0);
    assert_eq!(device.snapshot(now).unwrap().limits, None);
}

/// Let the clock reach the next ping and take it from the socket. The clock stands still
/// only while the test moves it: a paused runtime would skip the time a packet needs.
async fn next_ping(peer: &mut Peer, session: &mut Session) {
    pause();
    advance(Duration::from_secs(15)).await;
    tokio::select! {
        biased;
        event = session.next() => panic!("{event:?}"),
        () = tokio::task::yield_now() => {}
    }
    resume();
    let ping = timeout(Duration::from_secs(5), async {
        tokio::select! {
            packet = peer.read() => packet,
            event = session.next() => panic!("{event:?}"),
        }
    });
    assert_eq!(ping.await.unwrap().kind, 0xc0);
}

// The host is stalled meanwhile, so no timer of the session runs. The held
// command comes out together with an answer to the old ping.
async fn stalled_host(released: Vec<u8>) {
    let (mut peer, mut session) = ready(Role::LocalDevice).await;
    next_ping(&mut peer, &mut session).await;
    peer.write(&released).await;
    pause();
    advance(Duration::from_secs(31)).await;
    let error = session.next().await.unwrap_err();
    // Whichever the session notices first, the age or the missing answer.
    assert!(
        matches!(error, Error::Late | Error::Connection(_)),
        "{error}"
    );
    assert!(matches!(session.next().await, Err(Error::Closed)));
}

// The client picks at random between its timer and a readable socket. Without the age
// rule about one run in six would deliver the command, so repeat it often enough.
#[test]
fn a_stalled_host_never_receives_a_late_command() {
    for run in 0..80 {
        let command = control("late");
        let released = if run % 2 == 0 {
            [PING_ANSWER.as_slice(), &command].concat()
        } else {
            [command.as_slice(), &PING_ANSWER].concat()
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(stalled_host(released));
    }
}

#[tokio::test]
async fn answered_pings_keep_the_session_open() {
    let (mut peer, mut session) = ready(Role::LocalDevice).await;
    let start = Instant::now();
    for n in 0..8 {
        next_ping(&mut peer, &mut session).await;
        let id = format!("in-time-{n}");
        peer.write(&[PING_ANSWER.as_slice(), &control(&id)].concat())
            .await;
        let event = session.next().await;
        let Ok(SessionEvent::Message { message, .. }) = event else {
            panic!("{event:?}")
        };
        assert_eq!(message.id, id);
        // The acknowledgement of the publication precedes the next ping.
        let acknowledged = tokio::select! {
            packet = peer.read() => packet,
            event = session.next() => panic!("{event:?}"),
        };
        assert_eq!(acknowledged.kind, 0x40);
    }
    assert!(start.elapsed() >= Duration::from_secs(120));
}

// MQTT 5 lets the broker replace the client's keep-alive.
#[tokio::test]
async fn a_broker_cannot_weaken_the_keep_alive() {
    for (seconds, accepted) in [(0u16, false), (16, false), (u16::MAX, false), (15, true)] {
        let (listener, mut session) = listen(Role::LocalDevice).await;
        let broker = async {
            let mut peer = accept(&listener).await;
            let [high, low] = seconds.to_be_bytes();
            assert_eq!(peer.read().await.kind, 0x10);
            peer.write(&[0x20, 6, 0, 0, 3, 0x13, high, low]).await;
            if accepted {
                let subscribe = peer.read().await;
                peer.write(&[0x90, 4, subscribe.body[0], subscribe.body[1], 0, 1])
                    .await;
            }
            peer
        };
        let (_peer, event) = tokio::join!(broker, session.next());
        if accepted {
            assert!(matches!(event, Ok(SessionEvent::Ready)));
        } else {
            assert!(matches!(event, Err(Error::KeepAlive)), "{seconds}");
            assert!(matches!(session.next().await, Err(Error::Closed)));
        }
    }
}

#[tokio::test]
async fn strange_publications_do_not_end_the_session() {
    let (mut peer, mut session) = ready(Role::LocalDevice).await;
    let read = Message::new("read", "operator", Read::All);
    let state = r#"{"specversion":"1.0","type":"de.keo-connectivity.clseedi.state","source":"x",
        "id":"s","data":{"protocol":"1.2.0","timestamp":0}}"#;
    let mut released = Vec::new();
    for (topic, retain, payload) in [
        ("other/down", false, limit("foreign").encode().unwrap()),
        (DOWN, true, limit("retained").encode().unwrap()),
        (DOWN, false, state.into()),
        (DOWN, false, b"{".to_vec()),
    ] {
        released.extend(publish(topic, retain, &payload));
    }
    released.extend(publish(DOWN, false, &read.encode().unwrap()));
    peer.write(&released).await;
    let expected: [fn(&SessionEvent) -> bool; 5] = [
        |e| matches!(e, SessionEvent::Rejected(RouteError::Unprovisioned)),
        |e| matches!(e, SessionEvent::Rejected(RouteError::Retain)),
        |e| matches!(e, SessionEvent::Rejected(_)),
        |e| matches!(e, SessionEvent::Invalid { .. }),
        |e| matches!(e, SessionEvent::Message { message, .. } if message.id == "read"),
    ];
    for (n, check) in expected.iter().enumerate() {
        let event = session.next().await.unwrap();
        assert!(check(&event), "{n}: {event:?}");
    }
}

#[tokio::test]
async fn an_undelivered_message_is_named() {
    let (mut peer, mut session) = ready(Role::Backend).await;
    for (id, reason) in [("nobody", 0x10), ("denied", 0x87), ("fine", 0)] {
        session.publish(&Target::Local, &limit(id)).unwrap();
        let broker = async {
            let sent = peer.read().await.publication();
            assert_eq!(sent.message.id, id);
            // The broker forgets a command that it cannot deliver for 60 seconds.
            assert_eq!(sent.properties, [2, 0, 0, 0, 60]);
            peer.confirm(sent.id, reason).await;
        };
        let wait = timeout(Duration::from_millis(300), session.next());
        let (event, ()) = tokio::join!(wait, broker);
        if reason == 0 {
            assert!(event.is_err(), "a delivered message needs no event");
            continue;
        }
        let Ok(Ok(SessionEvent::Undelivered {
            target: Target::Local,
            message_id,
            reason: actual,
        })) = event
        else {
            panic!("{event:?}")
        };
        assert_eq!(message_id, id);
        assert_eq!(actual == Undelivered::NoSubscribers, reason == 0x10);
    }
}

#[tokio::test]
async fn publishing_is_bounded_and_checked_before_it_is_queued() {
    let (listener, mut session) = listen(Role::Backend).await;
    let message = limit("a");
    assert_eq!(
        session.publish(&Target::Local, &message),
        Err(PublishError::NotReady)
    );
    let broker = async {
        let mut peer = accept(&listener).await;
        // Maximum packet size: 1024 bytes.
        peer.admit(&[0x27, 0, 0, 4, 0]).await;
        peer
    };
    let (_peer, event) = tokio::join!(broker, session.next());
    event.unwrap();
    assert_eq!(
        session.publish(&Target::Local, &limit(&"x".repeat(1024))),
        Err(PublishError::TooLarge)
    );
    assert!(matches!(
        session.publish(&Target::Presence, &message),
        Err(PublishError::Route(_))
    ));
    let queued = (0..1000)
        .take_while(|_| session.publish(&Target::Local, &message).is_ok())
        .count();
    assert!((32..200).contains(&queued), "{queued}");
    assert_eq!(
        session.publish(&Target::Local, &message),
        Err(PublishError::Busy)
    );
}

#[tokio::test]
async fn disconnect_waits_for_confirmation_and_reports_its_absence() {
    for (role, reason) in [(Role::Backend, 0), (Role::LocalDevice, 4)] {
        let (mut peer, mut session) = ready(role).await;
        let message = Message::new("last", "tester", Read::All);
        session.publish(&Target::Local, &message).unwrap();
        let broker = async {
            let sent = peer.read().await.publication();
            peer.confirm(sent.id, 0).await;
            let end = peer.read().await;
            assert_eq!(end.kind, 0xe0);
            // Reason 4 asks the broker to publish the offline presence.
            assert_eq!(end.body.first().copied().unwrap_or(0), reason);
        };
        let (result, ()) = tokio::join!(session.disconnect(Duration::from_secs(5)), broker);
        result.unwrap();
    }
    let (_peer, mut session) = ready(Role::Backend).await;
    session.publish(&Target::Local, &limit("lost")).unwrap();
    assert!(matches!(
        session.disconnect(Duration::from_millis(50)).await,
        Err(Error::DrainTimeout)
    ));
}

#[tokio::test]
async fn a_lost_session_reconnects() {
    let (listener, mut session) = listen(Role::Backend).await;
    for _ in 0..2 {
        let broker = async {
            let mut peer = accept(&listener).await;
            peer.admit(&[]).await;
        };
        let (event, ()) = tokio::join!(session.next(), broker);
        assert!(matches!(event, Ok(SessionEvent::Ready)));
        assert!(matches!(session.next().await, Err(Error::Connection(_))));
        assert_eq!(
            session.publish(&Target::Local, &limit("a")),
            Err(PublishError::NotReady)
        );
        session.reconnect().unwrap();
    }
}

#[test]
fn a_session_can_move_to_another_thread() {
    fn assert_send<T: Send>() {}
    assert_send::<Session>();
    assert_send::<SessionEvent>();
}
#[tokio::test]
async fn debug_output_of_events_shows_no_payload() {
    let (mut peer, mut session) = ready(Role::LocalDevice).await;
    let secret = "c3".repeat(16);
    let body = serde_json::json!({
        "specversion": "1.0", "type": "de.keo-connectivity.clseedi.control",
        "source": "operator", "id": "pair",
        "data": {"protocol": "1.2.0", "trust": [{"shipPairingService": {
            "forId": "private-peer", "forPar": "b2".repeat(32), "secret": secret}}]}
    });
    let valid = serde_json::to_vec(&body).unwrap();
    // A string where the protocol wants an object.
    let mut body = body;
    body["data"]["trust"] = serde_json::json!(secret);
    let invalid = serde_json::to_vec(&body).unwrap();
    peer.write(&[publish(DOWN, false, &valid), publish(DOWN, false, &invalid)].concat())
        .await;
    let event = session.next().await.unwrap();
    assert!(matches!(event, SessionEvent::Message { .. }), "{event:?}");
    let refused = session.next().await.unwrap();
    assert!(
        matches!(refused, SessionEvent::Invalid { .. }),
        "{refused:?}"
    );
    for text in [format!("{event:?}"), format!("{refused:?}")] {
        assert!(!text.contains(&secret) && !text.contains("private-peer"));
    }
}

// The session cannot queue its negative answer, says so and goes on.
#[tokio::test]
async fn a_full_queue_does_not_end_the_session() {
    let (mut peer, mut session) = ready(Role::LocalDevice).await;
    let reply = Message::new("state", "tester", Read::All);
    // The broker confirms nothing, so the second round finds no room in flight either.
    for _ in 0..2 {
        while session.publish(&Target::Local, &reply).is_ok() {}
        assert!(timeout(Duration::from_millis(50), session.next())
            .await
            .is_err());
    }
    while session.publish(&Target::Local, &reply).is_ok() {}
    let invalid = r#"{"specversion":"1.0","type":"de.keo-connectivity.clseedi.read",
        "source":"x","id":"bad","data":{"protocol":"1.2.0","parameters":5}}"#;
    let packets = [publish(DOWN, false, invalid.as_bytes()), control("next")];
    peer.write(&packets.concat()).await;
    let mut events = Vec::new();
    for _ in 0..3 {
        events.push(session.next().await.unwrap());
    }
    assert!(events
        .iter()
        .any(|e| matches!(e, SessionEvent::Invalid { .. })));
    assert!(events.iter().any(|e| matches!(
        e,
        SessionEvent::Undelivered {
            reason: Undelivered::NotQueued,
            ..
        }
    )));
    assert!(events
        .iter()
        .any(|e| matches!(e, SessionEvent::Message { message, .. } if message.id == "next")));
}
