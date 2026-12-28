//! Loopback-only simulated equipment for testing an independent backend.
use cls_eedi::{
    engine::{Clock, ControlPath, DeviceEvent, LocalDevice, Outcome},
    transport::{
        mqtt::{Broker, Session, SessionEvent},
        Role, Routes, Target,
    },
    wire::{Control, Limit, Message, Power, UseCase},
};
use std::{
    error::Error,
    net::Ipv4Addr,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const ROUTE: &str = "demo";

struct Equipment {
    device: LocalDevice,
    start: Instant,
}

impl Equipment {
    fn now(&self) -> Result<Clock, Box<dyn Error>> {
        let unix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        Ok(Clock::new(unix.try_into()?, self.start.elapsed().as_secs()))
    }

    fn handle(&mut self, message: &Message) -> Result<Option<Message>, Box<dyn Error>> {
        let now = self.now()?;
        let reply_id = Uuid::new_v4().to_string();
        match self.device.receive(ROUTE, message, &reply_id, now)? {
            DeviceEvent::Apply { request_id } => {
                let control = self.device.control_for_dispatch(&request_id, now)?;
                let outcome = control.map_or(Outcome::Rejected, apply);
                Ok(self.device.complete(&request_id, outcome, now)?)
            }
            DeviceEvent::Reply(reply) => Ok(Some(*reply)),
            DeviceEvent::Silent => Ok(None),
        }
    }
}

/// This equipment takes a consumption limit and nothing else.
fn apply(control: Control) -> Outcome {
    let Control {
        limits:
            Some(Power {
                consumption: Some(Limit { value, active, .. }),
                production: None,
            }),
        failsafes: None,
        trust: None,
        notify: None,
        ..
    } = control
    else {
        return Outcome::Unsupported;
    };
    println!("Simulated equipment received {value} W (active={active})");
    Outcome::Accepted
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let port: u16 = std::env::args()
        .nth(1)
        .ok_or("usage: mqtt_device PORT")?
        .parse()?;
    let mut equipment = Equipment {
        device: LocalDevice::new(ControlPath::ControlBox, ROUTE, "simulated-equipment"),
        start: Instant::now(),
    };
    let broker = Broker::loopback(
        &Uuid::new_v4().to_string(),
        Ipv4Addr::LOCALHOST.into(),
        port,
    )?;
    let routes = Routes::new(
        "clseedi/to-localdevice/demo",
        "clseedi/from-localdevice/demo",
    )?;
    let mut session = Session::new(broker, Role::LocalDevice, routes, "simulated-equipment")?;
    loop {
        let reply = match session.next().await {
            Ok(SessionEvent::Ready) => {
                println!("Ready for controls on clseedi/to-localdevice/demo");
                let now = equipment.now()?;
                let id = Uuid::new_v4().to_string();
                let supported = vec![UseCase::Lpc];
                Some(equipment.device.capabilities(&id, supported, now)?)
            }
            Ok(SessionEvent::Message {
                target: Target::Local,
                message,
            }) => equipment.handle(&message).unwrap_or_else(|error| {
                eprintln!("Ignored message {}: {error}", message.id);
                None
            }),
            Ok(event) => {
                eprintln!("{event:?}");
                None
            }
            Err(error) => {
                eprintln!("Session ended: {error}");
                tokio::time::sleep(Duration::from_secs(2)).await;
                session.reconnect()?;
                None
            }
        };
        if let Some(reply) = reply {
            if let Err(error) = session.publish(&Target::Local, &reply) {
                eprintln!("Message {} not sent: {error}", reply.id);
            }
        }
    }
}
