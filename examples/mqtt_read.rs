//! Read selected state from a local MQTT 5 broker. This example sends one read.
use cls_eedi::{
    engine::{Backend, BackendEvent, Clock, EngineError},
    transport::{
        mqtt::{Broker, Session, SessionEvent},
        Role, Routes, Target,
    },
    wire::{Payload, Property, Read, TrustReport},
};
use std::{
    env,
    error::Error,
    net::Ipv4Addr,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const USAGE: &str = "\
Usage: mqtt_read PORT TO_DEVICE FROM_DEVICE [--ship ID] [--timeout SECONDS] [--field NAME]...
       mqtt_read PORT TO_DEVICE FROM_DEVICE --trust-summary [--timeout SECONDS]
Connects to 127.0.0.1. A field read prints the correlated state envelope.
--trust-summary reads local trust and prints only aggregate counts and the timestamp.
Fields: limits (default), failsafes, measurements, notify, supportedEebusUseCases.
Timeout: 10 seconds by default, 1–300 seconds allowed.";

struct Query {
    port: u16,
    routes: Routes,
    target: Target,
    fields: Vec<Property>,
    trust_summary: bool,
    timeout: Duration,
}

impl Query {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, Box<dyn Error>> {
        let port = args.next().ok_or(USAGE)?.parse()?;
        let mut routes = Routes::new(args.next().ok_or(USAGE)?, args.next().ok_or(USAGE)?)?;
        let mut target = Target::Local;
        let mut fields = Vec::new();
        let mut timeout = 10;
        let mut trust_summary = false;
        while let Some(flag) = args.next() {
            if flag == "--trust-summary" {
                if trust_summary {
                    return Err("--trust-summary may be specified only once".into());
                }
                trust_summary = true;
                continue;
            }
            let value = args.next().ok_or(USAGE)?;
            match flag.as_str() {
                "--ship" if target == Target::Local => {
                    routes = routes.with_ship(value.clone())?;
                    target = Target::Ship(value);
                }
                "--field" => {
                    // Trust holds pairing secrets, so only the summary may read it.
                    let field = Property::ALL
                        .iter()
                        .find(|p| p.as_str() == value && **p != Property::Trust)
                        .ok_or(USAGE)?;
                    if !fields.contains(field) {
                        fields.push(*field);
                    }
                }
                "--timeout" => {
                    timeout = value.parse()?;
                    if !(1..=300).contains(&timeout) {
                        return Err(USAGE.into());
                    }
                }
                _ => return Err(USAGE.into()),
            }
        }
        if trust_summary {
            if target != Target::Local || !fields.is_empty() {
                return Err("--trust-summary requires a local target and cannot be combined with --ship or --field".into());
            }
            fields.push(Property::Trust);
        } else if fields.is_empty() {
            fields.push(Property::Limits);
        }
        Ok(Self {
            port,
            routes,
            target,
            fields,
            trust_summary,
            timeout: Duration::from_secs(timeout),
        })
    }
}

async fn run(query: Query) -> Result<String, Box<dyn Error>> {
    let id = Uuid::new_v4().to_string();
    let route = query.routes.topic(Role::Backend, &query.target)?;
    let mut backend = Backend::new(&route, "mqtt-read");
    let request = backend.read(&id, Read::Only(query.fields))?;
    let broker = Broker::loopback(
        &format!("read-{id}"),
        Ipv4Addr::LOCALHOST.into(),
        query.port,
    )?;
    let mut session = Session::new(broker, Role::Backend, query.routes, "mqtt-read")?;
    let start = Instant::now();
    loop {
        let message = match session.next().await? {
            SessionEvent::Ready => {
                session.publish(&query.target, &request)?;
                continue;
            }
            SessionEvent::Undelivered { reason, .. } => {
                return Err(format!("the read did not reach the device: {reason:?}").into())
            }
            SessionEvent::Message { target, message } if target == query.target => message,
            _ => continue,
        };
        let unix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let clock = Clock::new(unix.try_into()?, start.elapsed().as_secs());
        // A peer may answer without `relation` and repeat the request's ID in an ack.
        let ours = message.relation.as_deref() == Some(&id);
        let is_ack = matches!(message.payload, Payload::Ack(_));
        if !ours && !(is_ack && message.relation.is_none() && message.id == id) {
            continue;
        }
        match backend.receive(&route, &message, &Uuid::new_v4().to_string(), clock) {
            Ok(BackendEvent::StateUpdated) => {
                let Payload::State(state) = &message.payload else {
                    return Err("expected a state".into());
                };
                let output = if query.trust_summary {
                    serde_json::to_vec(&TrustReport::from_state(state))?
                } else {
                    message.encode()?
                };
                session.disconnect(Duration::from_secs(2)).await?;
                return Ok(String::from_utf8(output)?);
            }
            Ok(BackendEvent::Refused { error_number, .. }) => {
                return Err(
                    format!("device rejected read with CLS.EEDI error {error_number}").into(),
                )
            }
            Ok(BackendEvent::Stale) => {
                return Err("newer state arrived before the reply; read again".into())
            }
            Err(EngineError::Unexpected) if !is_ack => {
                return Err(
                    "device returned a state reply outside the requested field selection".into(),
                )
            }
            Ok(_) => return Err("unexpected response to read".into()),
            Err(error) => return Err(error.into()),
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut args = env::args().skip(1).peekable();
    if matches!(args.peek().map(String::as_str), Some("--help" | "-h")) {
        println!("{USAGE}");
        return;
    }
    let result = match Query::parse(args) {
        Ok(query) => tokio::time::timeout(query.timeout, run(query))
            .await
            .unwrap_or_else(|_| Err("timed out waiting for a correlated state reply".into())),
        Err(error) => Err(error),
    };
    match result {
        Ok(output) => println!("{output}"),
        Err(error) => {
            eprintln!("mqtt_read: {error}");
            std::process::exit(1);
        }
    }
}
