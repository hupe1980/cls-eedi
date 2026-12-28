//! Exercise REQ-50 with one confirmed direction and then with both directions.
use cls_eedi::{
    engine::{Backend, BackendEvent, Clock, EngineError},
    transport::{
        mqtt::{Broker, Session, SessionEvent},
        Role, Routes, Target,
    },
    wire::{Control, Limit, Power, Property, Read},
};
use std::{error::Error, net::Ipv4Addr, time::Duration};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    tokio::time::timeout(Duration::from_secs(15), exchange())
        .await
        .map_err(|_| "timed out during desired-settings exchange")?
}

async fn exchange() -> Result<(), Box<dyn Error>> {
    let port = std::env::args().nth(1).ok_or("expected port")?.parse()?;
    let routes = Routes::new("desired/to", "desired/from")?;
    let broker = Broker::loopback("desired-backend", Ipv4Addr::LOCALHOST.into(), port)?;
    let mut session = Session::new(broker, Role::Backend, routes, "operator")?;
    let mut backend = Backend::new("site", "operator");
    let clock = Clock::new(1_800_000_000, 0);
    let consumption = Power::consumption(Limit::active(4200));
    let production = Power::production(Limit::active(1500));
    loop {
        match session.next().await? {
            SessionEvent::Ready => {
                let first =
                    backend.send_control("in", Control::limits(consumption.clone()), clock)?;
                session.publish(&Target::Local, &first)?;
            }
            SessionEvent::Message {
                target: Target::Local,
                message,
            } => match backend.receive("site", &message, "settings", clock) {
                Ok(BackendEvent::Accepted { .. }) => (),
                Ok(BackendEvent::Reply(reply)) if message.id == "single" => {
                    session.publish(&Target::Local, &reply)?;
                    let second =
                        backend.send_control("out", Control::limits(production.clone()), clock)?;
                    session.publish(&Target::Local, &second)?;
                }
                Err(EngineError::DesiredState) if message.id == "mixed" => {
                    let settings = backend.confirmed_settings(clock)?.limits.unwrap();
                    assert_eq!(settings.consumption, consumption.consumption);
                    assert_eq!(settings.production, production.production);
                    println!(
                        "Mixed read returned DesiredState and preserved both confirmed settings."
                    );
                }
                Err(EngineError::DesiredState) if message.id == "barrier" => {
                    let probe = backend.read("still-connected", Read::only([Property::Limits]))?;
                    session.publish(&Target::Local, &probe)?;
                    session.disconnect(Duration::from_secs(2)).await?;
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
                Ok(_) => return Err("unexpected backend event".into()),
            },
            SessionEvent::Invalid { error, .. } => return Err(error.into()),
            _ => {}
        }
    }
}
