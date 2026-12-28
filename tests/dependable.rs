//! A limit always gets through: a full memory, a corrected clock, an interrupted write.
use cls_eedi::engine::{Clock, ControlPath, DeviceEvent, EngineError, LocalDevice, Outcome};
use cls_eedi::wire::{Control, Limit, Message, Notify, Payload, Power, UseCase};
use serde_json::{json, Value};

const DAY: i64 = 1_800_000_000;

fn device() -> LocalDevice {
    LocalDevice::new(ControlPath::ControlBox, "site", "box").with_capacity(4)
}
fn ready(now: Clock) -> LocalDevice {
    let mut device = device();
    device
        .capabilities("caps", vec![UseCase::Lpc, UseCase::Lpp], now)
        .unwrap();
    device
}
fn limit(id: &str, watts: i64, seconds: u32) -> Message {
    let limit = Limit::active(watts).lasting(seconds);
    Message::new(id, "operator", Control::limits(Power::consumption(limit)))
}
fn receive(device: &mut LocalDevice, message: &Message, now: Clock) -> DeviceEvent {
    device.receive("site", message, "reply", now).unwrap()
}
fn code(message: &Message) -> u64 {
    let Payload::Ack(ack) = &message.payload else {
        panic!("expected an acknowledgement")
    };
    ack.error_number
}
fn held(device: &mut LocalDevice, now: Clock) -> Limit {
    let limits = device.snapshot(now).unwrap().limits.unwrap();
    limits.consumption.unwrap()
}

// One limit per quarter hour with room for four, on a drifting clock.
#[test]
fn a_day_of_limits_passes_through_four_slots() {
    let mut d = ready(Clock::new(DAY, 0));
    for i in 0..96 {
        let elapsed = i * 900;
        let step = [0, -3600, 3600, -1][i as usize % 4];
        let now = Clock::new(DAY + elapsed as i64 + step, elapsed);
        let id = format!("limit-{i}");
        let watts = 4200 + i as i64;
        assert!(matches!(
            receive(&mut d, &limit(&id, watts, 900), now),
            DeviceEvent::Apply { .. }
        ));
        d.control_for_dispatch(&id, now).unwrap().unwrap();
        let ack = d.complete(&id, Outcome::Accepted, now).unwrap().unwrap();
        assert_eq!(code(&ack), 0);
        assert_eq!(held(&mut d, now), Limit::active(watts).lasting(900));
        assert!(d.evidence().count() <= 5);
    }
    // The gap at the start tells a reader that older records existed.
    let numbers: Vec<_> = d.evidence().map(|e| e.sequence).collect();
    assert_eq!(numbers, [93, 94, 95, 96]);
}
#[test]
fn a_flood_never_displaces_a_control_without_outcome() {
    let now = Clock::new(DAY, 0);
    let mut d = ready(now);
    let pending = limit("pending", 4200, 900);
    receive(&mut d, &pending, now);
    d.control_for_dispatch("pending", now).unwrap().unwrap();
    d.complete("pending", Outcome::Unknown, now).unwrap();
    for i in 0..1000 {
        let id = format!("flood-{i}");
        let message = if i % 2 == 0 {
            limit(&id, 1, 1)
        } else {
            Message::new(&id, "peer", Control::notify(Notify::off()))
        };
        if let DeviceEvent::Apply { request_id } = receive(&mut d, &message, now) {
            d.complete(&request_id, Outcome::Accepted, now).unwrap();
        }
    }
    assert_eq!(
        d.pending().map(|(id, _)| id).collect::<Vec<_>>(),
        ["pending"]
    );
    assert!(matches!(
        receive(&mut d, &pending, now),
        DeviceEvent::Silent
    ));
    let journal: Value = serde_json::from_slice(&d.checkpoint(now).unwrap()).unwrap();
    assert!(journal["ledger"].as_object().unwrap().len() <= 5);
}

#[test]
fn four_pending_properties_still_leave_an_answer_for_a_fifth_control() {
    let now = Clock::new(DAY, 0);
    let mut d = ready(now);
    let controls = [
        Control::limits(Power::consumption(Limit::active(1))),
        Control::failsafes(Power::consumption(1)),
        Control::trust(vec![]),
        Control::notify(Notify::off()),
    ];
    for (i, control) in controls.into_iter().enumerate() {
        let message = Message::new(format!("p{i}"), "operator", control);
        assert!(matches!(
            receive(&mut d, &message, now),
            DeviceEvent::Apply { .. }
        ));
    }
    for i in 0..10 {
        let DeviceEvent::Reply(ack) = receive(&mut d, &limit(&format!("x{i}"), 2, 1), now) else {
            panic!("a conflicting control gets an answer")
        };
        assert_eq!(code(&ack), 3);
    }
    assert_eq!(d.pending().count(), 4);
}
#[test]
fn clock_steps_do_not_move_the_end_of_a_limit() {
    let mut d = ready(Clock::new(DAY, 0));
    receive(&mut d, &limit("a", 4200, 600), Clock::new(DAY, 0));
    d.complete("a", Outcome::Accepted, Clock::new(DAY, 0))
        .unwrap();
    for (utc, elapsed, left) in [
        (DAY - 3600, 100, Some(500)),
        (DAY + 3600, 200, Some(400)),
        (0, 599, Some(1)),
        (DAY, 600, None),
    ] {
        let limit = held(&mut d, Clock::new(utc, elapsed));
        assert_eq!((limit.active, limit.duration), (left.is_some(), left));
    }
    for bad in [Clock::new(DAY, 599), Clock::new(-1, 601)] {
        assert!(matches!(d.snapshot(bad), Err(EngineError::Clock)));
    }
    assert!(d.snapshot(Clock::new(DAY, 601)).is_ok());
}
#[test]
fn a_checkpoint_from_the_future_resumes_and_keeps_the_limit() {
    let mut d = ready(Clock::new(DAY, 0));
    receive(&mut d, &limit("a", 4200, 600), Clock::new(DAY, 0));
    d.complete("a", Outcome::Accepted, Clock::new(DAY, 0))
        .unwrap();
    // One bad sample a year ahead ends up in the file.
    let bytes = d.checkpoint(Clock::new(DAY + 31_536_000, 100)).unwrap();
    let now = Clock::new(DAY + 110, 0);
    let mut d = device().restore(&bytes, now).unwrap();
    assert_eq!(held(&mut d, now).duration, Some(500));

    // A plain restart counts the time off.
    let bytes = d.checkpoint(now).unwrap();
    let later = Clock::new(DAY + 150, 7);
    let mut d = device().restore(&bytes, later).unwrap();
    assert_eq!(held(&mut d, later).duration, Some(460));
}

#[test]
fn a_smaller_memory_takes_over_a_larger_checkpoint() {
    let now = Clock::new(DAY, 0);
    let mut d = LocalDevice::new(ControlPath::ControlBox, "site", "box");
    for i in 0..20 {
        // Not supported yet, so each is answered at once.
        receive(&mut d, &limit(&format!("r{i}"), 1, 1), now);
    }
    assert_eq!(d.evidence().count(), 20);
    let mut d = device().restore(&d.checkpoint(now).unwrap(), now).unwrap();
    receive(&mut d, &limit("next", 1, 1), now);
    assert_eq!(
        d.evidence().map(|e| e.sequence).collect::<Vec<_>>(),
        [18, 19, 20, 21]
    );
}
#[test]
fn an_interrupted_limit_is_released_once_with_its_remaining_time() {
    let mut d = ready(Clock::new(DAY, 0));
    receive(&mut d, &limit("a", 4200, 600), Clock::new(DAY, 0));
    let bytes = d.checkpoint(Clock::new(DAY, 0)).unwrap();
    let now = Clock::new(DAY + 100, 0);
    let mut d = device().restore(&bytes, now).unwrap();
    let blocked = |d: &mut LocalDevice, now| {
        assert!(matches!(
            d.control_for_dispatch("a", now),
            Err(EngineError::ReconciliationRequired)
        ));
    };
    blocked(&mut d, now);
    d.retry("a").unwrap();

    // The permission is not stored.
    let bytes = d.checkpoint(now).unwrap();
    blocked(&mut device().restore(&bytes, now).unwrap(), now);

    let write = d.control_for_dispatch("a", now).unwrap().unwrap();
    assert_eq!(
        write.limits.unwrap().consumption,
        Some(Limit::active(4200).lasting(500))
    );
    assert_eq!(
        d.evidence_for("a").unwrap().dispatched,
        Some(d.stamp(now).unwrap())
    );
    blocked(&mut d, now);

    // Released again after the time ran out, nothing is left to write.
    d.retry("a").unwrap();
    let late = Clock::new(DAY + 600, 500);
    assert!(d.control_for_dispatch("a", late).unwrap().is_none());
    let ack = d.complete("a", Outcome::Rejected, late).unwrap().unwrap();
    assert_eq!(code(&ack), 3);
    for id in ["a", "unknown"] {
        assert!(matches!(d.retry(id), Err(EngineError::Unexpected)));
    }
}

// Names of a later protocol version select nothing.
#[test]
fn unknown_names_never_widen_a_read() {
    let now = Clock::new(DAY, 0);
    let mut d = ready(now);
    receive(&mut d, &limit("a", 4200, 600), now);
    d.complete("a", Outcome::Accepted, now).unwrap();
    for (parameters, properties) in [
        (json!(["future"]), 0),
        (json!(["future", "limits"]), 1),
        (json!([]), 2),
    ] {
        let read = json!({
            "type": "de.keo-connectivity.clseedi.read", "id": "r", "source": "operator",
            "specversion": "1.0", "data": {"protocol": "1.2.0", "parameters": parameters},
        });
        let read = Message::decode(read.to_string().as_bytes()).unwrap();
        let DeviceEvent::Reply(state) = receive(&mut d, &read, now) else {
            panic!("a read gets an answer")
        };
        let bytes = state.encode().unwrap();
        let state: Value = serde_json::from_slice(&bytes).unwrap();
        let data = state["data"].as_object().unwrap();
        assert_eq!(data.len(), 2 + properties, "{parameters}: {data:?}");
    }
}
