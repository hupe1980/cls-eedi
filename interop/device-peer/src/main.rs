//! Test driver for a single synthetic load inside OpenEnergyTwin's virtual device.
use cls_eedi::{
    engine::{Backend, BackendEvent, Clock},
    transport::{
        mqtt::{Broker, Session, SessionEvent},
        Role, Routes, Target,
    },
    wire::{Control, Limit, Power},
};
use std::{error::Error, net::Ipv4Addr, time::Duration};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let port: u16 = std::env::args()
        .nth(1)
        .ok_or("missing test broker port")?
        .parse()?;
    let device = std::env::args()
        .nth(2)
        .ok_or("missing unique simulator ID")?;
    let routes = Routes::new(
        format!("clseedi/to-localdevice/{device}"),
        format!("clseedi/from-localdevice/{device}"),
    )?;
    let broker = Broker::loopback(
        &format!("test-backend-{device}"),
        Ipv4Addr::LOCALHOST.into(),
        port,
    )?;
    let mut session = Session::new(broker, Role::Backend, routes, "interop")?;
    let mut backend = Backend::new(&device, "interop");
    let clock = Clock::new(1_800_000_000, 0);
    let request = backend.send_control(
        "simulated-limit",
        Control::limits(Power::consumption(Limit::active(4200).lasting(60))),
        clock,
    )?;
    let exchange = async {
        loop {
            match session.next().await? {
                SessionEvent::Ready => session.publish(&Target::Local, &request)?,
                SessionEvent::Message {
                    target: Target::Local,
                    message,
                } => match backend.receive(&device, &message, "unused", clock)? {
                    BackendEvent::Accepted { request_id } if request_id == request.id => {
                        return Ok::<_, Box<dyn Error>>(())
                    }
                    event => return Err(format!("unexpected vSMGW answer: {event:?}").into()),
                },
                event @ (SessionEvent::Invalid { .. } | SessionEvent::Undelivered { .. }) => {
                    return Err(format!("{event:?}").into())
                }
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), exchange)
        .await
        .map_err(|_| "vSMGW acknowledgement timed out")??;
    session.disconnect(Duration::from_secs(2)).await?;
    println!("Rust backend received a successful correlated LPC acknowledgement.");
    Ok(())
}
