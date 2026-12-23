use cls_eedi::engine::{
    Clock, ControlPath, DeviceEvent, EngineError, Evidence, LocalDevice, Outcome,
};
use cls_eedi::wire::{Control, Limit, Message, Pairing, Power, TrustEntry};
use serde_json::{json, Value};

const ROUTE: &str = "pump";

fn at(second: u64) -> Clock {
    Clock::new(1000 + second as i64, second)
}
fn device(path: ControlPath) -> LocalDevice {
    let mut device = LocalDevice::new(path, ROUTE, "edge", false, 2)
        .with_replay_window(100)
        .unwrap();
    device
        .capabilities("caps", vec!["lpc".into()], at(0))
        .unwrap();
    device
}
fn limit(id: &str, seconds: u32) -> Message {
    let limit = Limit::active(4200).lasting(seconds);
    Message::new(id, "operator", Control::limits(Power::consumption(limit)))
}
fn receive(device: &mut LocalDevice, message: &Message, second: u64) -> DeviceEvent {
    device.receive(ROUTE, message, "reply", at(second)).unwrap()
}
fn record(device: &LocalDevice, id: &str) -> Value {
    serde_json::to_value(device.evidence_for(id).unwrap()).unwrap()
}

#[test]
fn each_step_adds_only_what_is_known() {
    let mut d = device(ControlPath::Gateway);
    receive(&mut d, &limit("a", 60), 1);
    let mut expected = json!({
        "path": "gateway", "route": ROUTE, "requestId": "a", "receivedAt": 1001,
        "limits": {"consumption": {"value": 4200, "active": true, "duration": 60}},
    });
    assert_eq!(record(&d, "a"), expected);

    d.control_for_dispatch("a", at(2)).unwrap().unwrap();
    expected["dispatchedAt"] = json!(1002);
    assert_eq!(record(&d, "a"), expected);
    d.complete("a", Outcome::Unknown, at(3)).unwrap();
    assert_eq!(record(&d, "a"), expected);

    d.complete("a", Outcome::Rejected, at(4)).unwrap();
    expected["completedAt"] = json!(1004);
    expected["errorNumber"] = json!(3);
    assert_eq!(record(&d, "a"), expected);
    let parsed: Evidence = serde_json::from_value(expected).unwrap();
    assert_eq!(Some(parsed), d.evidence_for("a"));
}

#[test]
fn a_limit_expired_in_the_queue_shows_no_dispatch() {
    let mut d = device(ControlPath::ControlBox);
    receive(&mut d, &limit("a", 5), 0);
    assert!(d.control_for_dispatch("a", at(5)).unwrap().is_none());
    d.complete("a", Outcome::Rejected, at(5)).unwrap();
    let evidence = d.evidence_for("a").unwrap();
    assert_eq!(evidence.dispatched_at, None);
    assert_eq!(evidence.error_number, Some(3));
}

#[test]
fn refusals_leave_one_record_and_capacity_bounds_them() {
    let mut d = device(ControlPath::ControlBox);
    let unsupported = Control::limits(Power::production(Limit::active(100)));
    let unsupported = Message::new("a", "operator", unsupported);
    receive(&mut d, &unsupported, 0);
    receive(&mut d, &unsupported, 9);
    let evidence: Vec<_> = d.evidence().collect();
    assert_eq!(evidence.len(), 1);
    assert_eq!(evidence[0].error_number, Some(4));
    assert_eq!(evidence[0].dispatched_at, None);
    assert_eq!(evidence[0].completed_at, Some(1000));

    receive(&mut d, &limit("b", 60), 10);
    assert!(matches!(
        d.receive(ROUTE, &limit("c", 60), "reply", at(10)),
        Err(EngineError::Capacity)
    ));
    assert_eq!(d.evidence().count(), 2);
    d.snapshot(at(100)).unwrap();
    assert!(d.evidence_for("a").is_none(), "past the replay window");
    assert!(d.evidence_for("b").is_some(), "still pending");
}

#[test]
fn credentials_stay_out_of_evidence_and_completed_entries() {
    let secret = "5e".repeat(16);
    let mut d = device(ControlPath::ControlBox);
    d.read_control("read").unwrap();
    let mut control = Control::limits(Power::consumption(Limit::active(4200)));
    control.trust = Some(vec![TrustEntry {
        ship_pairing_service: Some(Pairing {
            for_id: "manager".into(),
            for_par: "aa".repeat(32),
            secret: secret.clone(),
            ski: None,
        }),
        ..Default::default()
    }]);
    let reply = Message::new("a", "operator", control).related_to("read");
    receive(&mut d, &reply, 0);
    assert!(!record(&d, "a").to_string().contains(&secret));
    d.complete("a", Outcome::Accepted, at(1)).unwrap();
    assert!(!record(&d, "a").to_string().contains(&secret));
    let journal: Value = serde_json::from_slice(&d.checkpoint(at(1)).unwrap()).unwrap();
    assert!(!journal["ledger"].to_string().contains(&secret));
}

#[test]
fn evidence_survives_a_restart_unchanged() {
    let mut d = device(ControlPath::Gateway);
    receive(&mut d, &limit("a", 60), 1);
    d.control_for_dispatch("a", at(2)).unwrap();
    d.complete("a", Outcome::Accepted, at(3)).unwrap();
    receive(&mut d, &limit("b", 60), 4);
    d.control_for_dispatch("b", at(5)).unwrap();
    let before: Vec<_> = d.evidence().collect();
    let bytes = d.checkpoint(at(6)).unwrap();

    let restart = Clock::new(1030, 0);
    let restored = device_for_restore(ControlPath::Gateway)
        .restore(&bytes, restart)
        .unwrap();
    assert_eq!(restored.evidence().collect::<Vec<_>>(), before);
    assert!(matches!(
        device_for_restore(ControlPath::ControlBox).restore(&bytes, restart),
        Err(EngineError::Checkpoint)
    ));

    // Received at 1001, dispatched at 1002, completed at 1003, last clock 1006.
    for (field, value) in [
        ("received_at", json!(-1)),
        ("received_at", json!(1003)),
        ("dispatched_at", json!(1000)),
        ("completed_at", json!(1001)),
        ("completed_at", json!(1007)),
        ("completed_at", Value::Null),
    ] {
        let mut journal: Value = serde_json::from_slice(&bytes).unwrap();
        journal["ledger"]["a"][field] = value.clone();
        let edited = serde_json::to_vec(&journal).unwrap();
        assert!(
            device_for_restore(ControlPath::Gateway)
                .restore(&edited, restart)
                .is_err(),
            "{field} = {value}"
        );
    }
}
fn device_for_restore(path: ControlPath) -> LocalDevice {
    LocalDevice::new(path, ROUTE, "edge", false, 2)
        .with_replay_window(100)
        .unwrap()
}
