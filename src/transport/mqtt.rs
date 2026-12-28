//! Asynchronous MQTT 5 session for one route pair.
//!
//! Poll [`Session::next`] all the time, for example as one branch of `tokio::select!`.
//! It connects, answers pings and reports events. Any error it returns ends the
//! connection. Then call [`Session::reconnect`] after a backoff of your choice, and read
//! the device to settle commands without an answer.
//!
//! # Late commands
//!
//! A CLS.EEDI control carries no send time, so a device cannot recognize one that was
//! held back on the way ([arXiv 2608.03751](https://arxiv.org/abs/2608.03751)). The
//! session bounds the delay instead. It pings the broker every 15 seconds. TLS keeps the
//! order, so whatever follows a ping answer was sent after that ping. If the last answered
//! ping is more than 30 seconds old, the session ends and drops what arrives. A broker
//! that weakens the keep-alive is refused. Backend messages also expire after 60 seconds
//! in the broker. None of this protects against the broker itself: give every limit a
//! [duration](crate::wire::Limit::lasting).
//!
//! ```no_run
//! use cls_eedi::transport::{mqtt::{Broker, Session, SessionEvent}, Role, Routes, Target};
//! use cls_eedi::wire::{Message, Read};
//!
//! # async fn run(ca: Vec<u8>) -> Result<(), Box<dyn std::error::Error>> {
//! let broker = Broker::tls("backend-1", "broker.example", 8883, ca, None)?;
//! let routes = Routes::new("cls/site-1/down", "cls/site-1/up")?;
//! let mut session = Session::new(broker, Role::Backend, routes, "operator")?;
//! loop {
//!     match session.next().await? {
//!         SessionEvent::Ready => {
//!             let read = Message::new("read-1", "operator", Read::All);
//!             session.publish(&Target::Local, &read)?;
//!         }
//!         SessionEvent::Message { target, message } => println!("{target:?}: {message:?}"),
//!         other => eprintln!("{other:?}"),
//!     }
//! }
//! # }
//! ```
use super::{Role, RouteError, Routes, Target};
use crate::wire::{Ack, Message, Payload, Status, WireError, MAX_MESSAGE_BYTES};
use futures_util::{
    future::BoxFuture,
    stream::{BoxStream, FuturesUnordered},
    FutureExt, StreamExt,
};
use rumqttc::mqttbytes::v5::{
    LastWill, PubAckReason, PublishProperties, SubscribeFilter, SubscribeReasonCode,
};
use rumqttc::mqttbytes::QoS;
use rumqttc::tokio_rustls::rustls::{
    self,
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
    ClientConfig, RootCertStore,
};
use rumqttc::{AsyncClient, ConnectionError, Event, Incoming, MqttOptions, PublishOptions};
use rumqttc::{DisconnectProperties, DisconnectReasonCode, Outgoing, Transport};
use rumqttc::{PublishNoticeError, PublishResult};
use std::collections::VecDeque;
use std::net::IpAddr;
use std::task::Poll;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::time::Instant;
use uuid::Uuid;

/// Seconds between pings. An unanswered ping ends the session when the next one is due.
const KEEP_ALIVE: u16 = 15;
/// Oldest answered ping that still vouches for an incoming publication.
const MAX_DELAY: Duration = Duration::from_secs(2 * KEEP_ALIVE as u64);
/// Seconds after which the broker drops an undelivered backend message.
const EXPIRY: u32 = 60;
/// Topic length limit plus packet header and properties.
const PACKET_OVERHEAD: u32 = u16::MAX as u32 + 1024;
const MAX_PACKET_BYTES: u32 = MAX_MESSAGE_BYTES as u32 + PACKET_OVERHEAD;

/// Broker settings. Credentials and private keys stay out of Debug output.
#[derive(Clone)]
pub struct Broker(MqttOptions);

impl Broker {
    /// Verify the broker against PEM trust anchors. Supply a PEM certificate chain
    /// and private key when mutual TLS is required. TLS uses [`crate::CRYPTO_PROVIDER`].
    pub fn tls(
        client_id: &str,
        host: &str,
        port: u16,
        ca: Vec<u8>,
        identity: Option<(Vec<u8>, Vec<u8>)>,
    ) -> Result<Self, Error> {
        if ca.is_empty() || host.is_empty() {
            return Err(Error::Config);
        }
        let mut options = Self::options(client_id, host, port)?;
        let mut roots = RootCertStore::empty();
        for cert in CertificateDer::pem_slice_iter(&ca) {
            roots
                .add(cert.map_err(|_| Error::TrustAnchors)?)
                .map_err(|_| Error::TrustAnchors)?;
        }
        if roots.is_empty() {
            return Err(Error::TrustAnchors);
        }
        // Use the compiled provider; never install or read the process default.
        #[cfg(feature = "aws-lc-rs")]
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        #[cfg(all(feature = "ring", not(feature = "aws-lc-rs")))]
        // Deprecated for lacking post-quantum key exchange. The consumer chose `ring`.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let config = ClientConfig::builder_with_provider(provider.into())
            .with_safe_default_protocol_versions()
            .map_err(|_| Error::Config)?
            .with_root_certificates(roots);
        let config = if let Some((cert, key)) = identity {
            let chain = CertificateDer::pem_slice_iter(&cert)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| Error::Identity)?;
            let key = PrivateKeyDer::from_pem_slice(&key).map_err(|_| Error::Identity)?;
            config
                .with_client_auth_cert(chain, key)
                .map_err(|_| Error::Identity)?
        } else {
            config.with_no_client_auth()
        };
        options.set_transport(Transport::tls_with_config(config.into()));
        Ok(Self(options))
    }

    /// Plaintext local testing or a separately protected tunnel ending on loopback.
    pub fn loopback(client_id: &str, address: IpAddr, port: u16) -> Result<Self, Error> {
        if !address.is_loopback() {
            return Err(Error::Config);
        }
        Self::options(client_id, &address.to_string(), port).map(Self)
    }

    fn options(client_id: &str, host: &str, port: u16) -> Result<MqttOptions, Error> {
        if client_id.is_empty()
            || client_id.len() > u16::MAX.into()
            || client_id.contains('\0')
            || port == 0
        {
            return Err(Error::Config);
        }
        let mut options = MqttOptions::new(client_id, (host, port));
        options
            .set_keep_alive(KEEP_ALIVE)
            .set_clean_start(true)
            .set_session_expiry_interval(Some(0))
            .set_receive_maximum(Some(32))
            .set_outgoing_inflight_upper_limit(32)
            .set_max_packet_size(Some(MAX_PACKET_BYTES));
        Ok(options)
    }

    /// Add broker credentials for deployments using password authentication.
    pub fn credentials(mut self, username: String, password: String) -> Result<Self, Error> {
        if username.len() > u16::MAX.into()
            || password.len() > u16::MAX.into()
            || username.contains('\0')
        {
            return Err(Error::Config);
        }
        self.0.set_credentials(username, password);
        Ok(self)
    }
}

/// The connection could not be set up or is gone. Every error from [`Session::next`] is
/// final until [`Session::reconnect`].
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    #[error("invalid broker address, credential, client ID or trust settings")]
    Config,
    #[error("invalid CA trust anchors; supply PEM certificates")]
    TrustAnchors,
    #[error("invalid client identity; supply a PEM certificate chain and matching private key")]
    Identity,
    #[error("broker connection failed; reconnect and reconcile outstanding commands")]
    Connection(#[source] Box<rumqttc::ConnectionError>),
    #[error("broker declined the QoS 1 subscription")]
    Subscription,
    #[error("broker switched the keep-alive off or set it above 15 seconds")]
    KeepAlive,
    #[error("a publication may be more than 30 seconds late and was dropped")]
    Late,
    #[error("graceful MQTT disconnect timed out; pending outcomes are uncertain")]
    DrainTimeout,
    #[error("broker did not deliver every message sent before the disconnect")]
    Undelivered,
    #[error("the session ended; reconnect")]
    Closed,
    #[error("system clock cannot supply a Unix timestamp")]
    Clock,
}

/// This message was not queued. The session goes on.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PublishError {
    #[error("session is not ready")]
    NotReady,
    #[error("outgoing queue is full")]
    Busy,
    #[error("message exceeds the packet size the broker accepts")]
    TooLarge,
    #[error(transparent)]
    Route(#[from] RouteError),
    #[error(transparent)]
    Wire(#[from] WireError),
}

/// Why a message did not reach the peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Undelivered {
    /// The broker took the message, but nobody is subscribed.
    NoSubscribers,
    /// The broker refused the message, for example for lack of permission.
    Refused(PubAckReason),
    /// The broker does not keep retained messages, so it refused the presence.
    RetainUnsupported,
    /// The session could not queue its own answer or presence.
    NotQueued,
}

/// What the application can act on. MQTT delivery is distinct from a CLS.EEDI answer.
#[derive(Debug)]
#[non_exhaustive]
pub enum SessionEvent {
    /// Subscribed. A local device has also announced its presence.
    Ready,
    Message {
        target: Target,
        message: Box<Message>,
    },
    /// The payload on a provisioned route is invalid. The session has queued the negative
    /// answer, if the protocol asks for one.
    Invalid { target: Target, error: WireError },
    /// A publication with a foreign topic, a wrong retain mark or a kind that its sender
    /// may not use. It was dropped without an answer.
    Rejected(RouteError),
    /// The message with this ID did not reach the peer.
    Undelivered {
        target: Target,
        message_id: String,
        reason: Undelivered,
    },
}

type Receipt = (Target, String, Result<PublishResult, PublishNoticeError>);

// Lives only from `step` to its caller, so boxing would cost more than it saves.
#[allow(clippy::large_enum_variant)]
enum Step {
    Broker(Option<Result<Event, ConnectionError>>),
    Receipt(Receipt),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Connecting,
    Ready,
    Ended,
}

/// One MQTT client for a single provisioned route pair and role.
pub struct Session {
    broker: Broker,
    role: Role,
    routes: Routes,
    source: String,
    client: AsyncClient,
    events: BoxStream<'static, Result<Event, ConnectionError>>,
    receipts: FuturesUnordered<BoxFuture<'static, Receipt>>,
    queued: VecDeque<SessionEvent>,
    phase: Phase,
    packet_limit: u32,
    ping_sent: Option<Instant>,
    // When the last answered ping, or the subscription, was sent.
    vouched: Instant,
}

impl Session {
    /// Prepare a session. The first call to [`next`](Self::next) connects.
    pub fn new(
        broker: Broker,
        role: Role,
        routes: Routes,
        source: impl Into<String>,
    ) -> Result<Self, Error> {
        let source = source.into();
        let mut options = broker.0.clone();
        if role == Role::LocalDevice {
            let topic = routes
                .topic(role, &Target::Presence)
                .map_err(|_| Error::Config)?;
            let offline = status(&source, None).encode().map_err(|_| Error::Config)?;
            options.set_last_will(LastWill::new(topic, offline, QoS::AtLeastOnce, true, None));
        }
        let (client, event_loop) = AsyncClient::builder(options)
            .capacity(64)
            .try_build()
            .map_err(|_| Error::Config)?;
        Ok(Self {
            broker,
            role,
            routes,
            source,
            client,
            events: event_loop.into_stream().boxed(),
            receipts: FuturesUnordered::new(),
            queued: VecDeque::new(),
            phase: Phase::Connecting,
            packet_limit: u32::MAX,
            ping_sent: None,
            vouched: Instant::now(),
        })
    }

    /// Replace the connection by a new one with a clean MQTT session. The outcome of
    /// messages sent before is uncertain.
    pub fn reconnect(&mut self) -> Result<(), Error> {
        *self = Self::new(
            self.broker.clone(),
            self.role,
            self.routes.clone(),
            self.source.clone(),
        )?;
        Ok(())
    }

    /// Wait for the next event. Needs a tokio runtime with I/O and time enabled.
    ///
    /// Dropping the future loses nothing, not even a connection attempt, so it fits
    /// `tokio::select!` and `tokio::time::timeout`.
    pub async fn next(&mut self) -> Result<SessionEvent, Error> {
        loop {
            if let Some(event) = self.queued.pop_front() {
                return Ok(event);
            }
            if self.phase == Phase::Ended {
                return Err(Error::Closed);
            }
            let event = match self.step().await {
                Step::Receipt(receipt) => undelivered(receipt),
                Step::Broker(event) => self.on_broker(event).inspect_err(|_| {
                    self.phase = Phase::Ended;
                })?,
            };
            if let Some(event) = event {
                return Ok(event);
            }
        }
    }

    // The stream owns the connection attempt and any partial read, so a dropped wait
    // leaves both in place.
    async fn step(&mut self) -> Step {
        std::future::poll_fn(|cx| {
            if let Poll::Ready(Some(receipt)) = self.receipts.poll_next_unpin(cx) {
                return Poll::Ready(Step::Receipt(receipt));
            }
            self.events.poll_next_unpin(cx).map(Step::Broker)
        })
        .await
    }

    /// Queue a message at QoS 1. Only presence is retained. A message that does not reach
    /// the peer comes back as [`SessionEvent::Undelivered`].
    pub fn publish(&mut self, target: &Target, message: &Message) -> Result<(), PublishError> {
        if self.phase != Phase::Ready {
            return Err(PublishError::NotReady);
        }
        Routes::check_kind(self.role, target, message.payload.kind())?;
        let topic = self.routes.topic(self.role, target)?;
        let payload = message.encode()?;
        // 16 bytes cover the packet header, the packet ID and the expiry property.
        if topic.len() + payload.len() + 16 > self.packet_limit as usize {
            return Err(PublishError::TooLarge);
        }
        let mut options = PublishOptions::at_least_once().retain(target == &Target::Presence);
        if self.role == Role::Backend {
            options = options.properties(PublishProperties {
                message_expiry_interval: Some(EXPIRY),
                ..PublishProperties::default()
            });
        }
        let notice = self
            .client
            .try_publish_tracked(topic, payload, options)
            .map_err(|_| PublishError::Busy)?;
        let (target, id) = (target.clone(), message.id.clone());
        self.receipts
            .push(async move { (target, id, notice.wait_async().await) }.boxed());
        Ok(())
    }

    // The session's own messages have no caller to tell, so a failure becomes an event.
    fn answer(&mut self, target: Target, message: Message) {
        if self.publish(&target, &message).is_err() {
            self.queued.push_back(SessionEvent::Undelivered {
                target,
                message_id: message.id,
                reason: Undelivered::NotQueued,
            });
        }
    }

    fn on_broker(
        &mut self,
        event: Option<Result<Event, ConnectionError>>,
    ) -> Result<Option<SessionEvent>, Error> {
        let event = event
            .ok_or(Error::Closed)?
            .map_err(|e| Error::Connection(Box::new(e)))?;
        match event {
            Event::Incoming(Incoming::ConnAck(ack)) => {
                if let Some(properties) = ack.properties {
                    if !matches!(properties.server_keep_alive, None | Some(1..=KEEP_ALIVE)) {
                        return Err(Error::KeepAlive);
                    }
                    self.packet_limit = properties.max_packet_size.unwrap_or(u32::MAX);
                }
                let path = format!("{}/#", self.routes.base(self.role.peer()));
                // Retain As Published preserves the live publisher's RETAIN bit
                // as well as retained messages delivered after subscription.
                let mut filter = SubscribeFilter::new(path, QoS::AtLeastOnce);
                filter.preserve_retain = true;
                self.vouched = Instant::now();
                self.client
                    .try_subscribe_many([filter])
                    .map_err(|_| Error::Subscription)?;
            }
            Event::Incoming(Incoming::SubAck(ack)) => {
                if ack.return_codes != [SubscribeReasonCode::Success(QoS::AtLeastOnce)] {
                    return Err(Error::Subscription);
                }
                self.phase = Phase::Ready;
                if self.role == Role::LocalDevice {
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .ok()
                        .and_then(|t| i64::try_from(t.as_secs()).ok())
                        .ok_or(Error::Clock)?;
                    self.answer(Target::Presence, status(&self.source, Some(now)));
                }
                return Ok(Some(SessionEvent::Ready));
            }
            Event::Outgoing(Outgoing::PingReq) => self.ping_sent = Some(Instant::now()),
            Event::Incoming(Incoming::PingResp) => {
                if let Some(sent) = self.ping_sent.take() {
                    self.vouched = sent;
                }
            }
            Event::Incoming(Incoming::Publish(packet)) => {
                if self.vouched.elapsed() > MAX_DELAY {
                    return Err(Error::Late);
                }
                return Ok(Some(
                    self.on_publish(&packet.topic, packet.retain, &packet.payload)
                        .unwrap_or_else(SessionEvent::Rejected),
                ));
            }
            _ => {}
        }
        Ok(None)
    }

    fn on_publish(
        &mut self,
        topic: &[u8],
        retain: bool,
        payload: &[u8],
    ) -> Result<SessionEvent, RouteError> {
        let topic = std::str::from_utf8(topic).map_err(|_| RouteError::Unprovisioned)?;
        let target = self.routes.receive(self.role, topic, retain)?;
        let failure = match Message::decode_for_reply(payload) {
            Ok(message) => {
                Routes::check_kind(self.role.peer(), &target, message.payload.kind())?;
                return Ok(SessionEvent::Message {
                    target,
                    message: Box::new(message),
                });
            }
            Err(failure) => failure,
        };
        if let Some(reply) = failure.reply {
            Routes::check_kind(self.role.peer(), &target, reply.kind)?;
            let ack = Message::new(
                Uuid::new_v4().to_string(),
                &self.source,
                Payload::Ack(Ack {
                    error_number: reply.error_number,
                }),
            )
            .related_to(reply.id);
            let to = match &target {
                Target::Presence => Target::Local,
                other => other.clone(),
            };
            self.answer(to, ack);
        }
        Ok(SessionEvent::Invalid {
            target,
            error: failure.error,
        })
    }

    /// Send what is queued, wait for the broker to confirm it and disconnect.
    ///
    /// A local device asks the broker to publish its offline presence. Incoming messages
    /// are dropped. Dropping a live session instead looks like a lost connection.
    pub async fn disconnect(mut self, timeout: Duration) -> Result<(), Error> {
        match self.phase {
            Phase::Connecting => return Ok(()),
            Phase::Ended => return Err(Error::Closed),
            Phase::Ready => {}
        }
        let reason = match self.role {
            Role::Backend => DisconnectReasonCode::NormalDisconnection,
            Role::LocalDevice => DisconnectReasonCode::DisconnectWithWillMessage,
        };
        let properties = DisconnectProperties {
            session_expiry_interval: None,
            reason_string: None,
            user_properties: Vec::new(),
            server_reference: None,
        };
        self.client
            .try_disconnect_with_properties(reason, properties)
            .map_err(|_| Error::DrainTimeout)?;
        let drain = async {
            let mut complete = true;
            loop {
                match self.step().await {
                    Step::Broker(Some(Ok(Event::Outgoing(Outgoing::Disconnect)))) => break,
                    Step::Broker(Some(Ok(_))) => {}
                    Step::Broker(Some(Err(e))) => return Err(Error::Connection(Box::new(e))),
                    Step::Broker(None) => return Err(Error::Closed),
                    Step::Receipt(receipt) => complete &= undelivered(receipt).is_none(),
                }
            }
            while let Some(Some(receipt)) = self.receipts.next().now_or_never() {
                complete &= undelivered(receipt).is_none();
            }
            complete.then_some(()).ok_or(Error::Undelivered)
        };
        tokio::time::timeout(timeout, drain)
            .await
            .unwrap_or(Err(Error::DrainTimeout))
    }
}

/// A lost connection answers no receipt. The error from the event stream reports it.
fn undelivered((target, message_id, result): Receipt) -> Option<SessionEvent> {
    let reason = match result {
        Ok(PublishResult::Qos1(ack)) => match ack.reason {
            PubAckReason::Success => return None,
            PubAckReason::NoMatchingSubscribers => Undelivered::NoSubscribers,
            reason => Undelivered::Refused(reason),
        },
        Err(PublishNoticeError::RetainNotSupported) => Undelivered::RetainUnsupported,
        _ => return None,
    };
    Some(SessionEvent::Undelivered {
        target,
        message_id,
        reason,
    })
}

fn status(source: &str, timestamp: Option<i64>) -> Message {
    Message::new(
        Uuid::new_v4().to_string(),
        source,
        Payload::LocalDeviceStatus(Status {
            connected: timestamp.is_some(),
            timestamp,
        }),
    )
}
