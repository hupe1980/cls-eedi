//! A loopback equipment fixture. The test driver releases each write through stdin.
use cls_eedi::{
    engine::{Clock, ControlPath, DeviceEvent, LocalDevice, Outcome},
    transport::{
        mqtt::{Broker, Session, SessionEvent},
        Role, Routes, Target,
    },
    wire::{Message, Payload, UseCase},
};
use std::{error::Error, net::Ipv4Addr, time::Duration};
use tokio::{
    io::{stdin, AsyncBufReadExt, BufReader},
    time::{sleep_until, Instant},
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let port = std::env::args().nth(1).ok_or("expected port")?.parse()?;
    let broker = Broker::loopback("overlap-fixture", Ipv4Addr::LOCALHOST.into(), port)?;
    let routes = Routes::new(
        "clseedi/to-localdevice/overlap",
        "clseedi/from-localdevice/overlap",
    )?;
    let mut link = Session::new(broker, Role::LocalDevice, routes, "equipment")?;
    let mut device = LocalDevice::new(ControlPath::ControlBox, "overlap", "equipment");
    let clock = Clock::new(1_800_000_000, 0);
    let capabilities = device.capabilities("caps", vec![UseCase::Lpc], clock)?;
    let mut commands = BufReader::new(stdin()).lines();
    let publish = |link: &mut Session, reply: &Message| -> Result<(), Box<dyn Error>> {
        link.publish(&Target::Local, reply)?;
        if let Payload::Ack(a) = &reply.payload {
            println!("ACK {} {}", reply.id, a.error_number);
        }
        Ok(())
    };
    let mut deadline: Option<Instant> = None;
    let mut sequence = 0;
    loop {
        let probe_over = sleep_until(deadline.unwrap_or_else(Instant::now));
        let event = tokio::select! {
            command = commands.next_line() => {
                let Some(command) = command? else { return Ok(()) };
                if command == "read" {
                    link.publish(&Target::Local, &device.read_control("desired-probe")?)?;
                    deadline = Some(Instant::now() + Duration::from_secs(2));
                } else {
                    let reply = device
                        .complete(&command, Outcome::Accepted, clock)?
                        .ok_or("expected ACK")?;
                    publish(&mut link, &reply)?;
                }
                continue;
            }
            () = probe_over, if deadline.is_some() => {
                device.cancel_read();
                deadline = None;
                println!("SETTINGS TIMEOUT");
                continue;
            }
            event = link.next() => event?,
        };
        match event {
            SessionEvent::Ready => {
                link.publish(&Target::Local, &capabilities)?;
                println!("READY");
            }
            SessionEvent::Message {
                target: Target::Local,
                message,
            } => {
                if deadline.is_some()
                    && matches!(message.payload, Payload::Control(_) | Payload::Ack(_))
                {
                    return Err("unexpected response during desired-settings probe".into());
                }
                sequence += 1;
                match device.receive("overlap", &message, &format!("response-{sequence}"), clock)? {
                    DeviceEvent::Apply { request_id } => {
                        let limit = device
                            .control_for_dispatch(&request_id, clock)?
                            .and_then(|c| c.limits?.consumption)
                            .ok_or("expected consumption limit")?;
                        println!("WRITE {request_id} {}", limit.value);
                    }
                    DeviceEvent::Reply(reply) => publish(&mut link, &reply)?,
                    DeviceEvent::Silent => {}
                }
            }
            SessionEvent::Invalid { error, .. } => return Err(error.into()),
            _ => {}
        }
    }
}
