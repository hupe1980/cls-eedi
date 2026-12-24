use cls_eedi::engine::{
    Clock, ControlPath, DeviceEvent, EngineError, Evidence, LocalDevice, Outcome,
};
use cls_eedi::wire::{Control, Limit, Message, Notify, Pairing, Power, TrustEntry};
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
        "path": "gateway", "route": ROUTE, "sequence": 1, "requestId": "a", "receivedAt": 1001,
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
    control.failsafes = Some(Power::consumption(3000));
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
    let evidence = record(&d, "a");
    assert!(!evidence.to_string().contains(&secret));
    assert_eq!(evidence["limits"]["consumption"]["value"], 4200);
    assert_eq!(evidence["failsafes"]["consumption"], 3000);
    assert_eq!(d.evidence().count(), 1);
    let journal: Value = serde_json::from_slice(&d.checkpoint(at(1)).unwrap()).unwrap();
    assert!(!journal["ledger"].to_string().contains(&secret));
    let restored = device_for_restore(ControlPath::ControlBox)
        .restore(&d.checkpoint(at(1)).unwrap(), at(1))
        .unwrap();
    assert_eq!(record(&restored, "a"), evidence);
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

#[test]
fn the_last_accepted_record_is_the_held_limit_within_one_second() {
    // Four controls, each consumption or production, accepted or rejected.
    for case in 0..4_u32.pow(4) {
        let mut d = LocalDevice::new(ControlPath::Gateway, ROUTE, "edge", false, 8);
        d.capabilities("caps", vec!["lpc".into(), "lpp".into()], at(0))
            .unwrap();
        for step in 0..4 {
            let bits = case >> (2 * step);
            let limit = Limit::active(1000 + i64::from(step));
            let limits = if bits & 1 == 0 {
                Power::consumption(limit)
            } else {
                Power::production(limit)
            };
            // IDs sort against arrival.
            let id = format!("r{}", 9 - step);
            let message = Message::new(&id, "operator", Control::limits(limits));
            receive(&mut d, &message, 0);
            assert_eq!(record(&d, &id)["sequence"], step + 1, "while pending");
            let outcome = if bits & 2 == 0 {
                Outcome::Accepted
            } else {
                Outcome::Rejected
            };
            d.complete(&id, outcome, at(0)).unwrap();
        }
        let mut last = [None, None];
        for (i, e) in d.evidence().enumerate() {
            assert_eq!(e.sequence, i as u64 + 1);
            let limits = e.limits.filter(|_| e.error_number == Some(0));
            if let Some(Power {
                consumption,
                production,
            }) = limits
            {
                last = [
                    consumption.or(last[0].take()),
                    production.or(last[1].take()),
                ];
            }
        }
        let held = d.snapshot(at(0)).unwrap().limits;
        let held = held.map_or([None, None], |p| [p.consumption, p.production]);
        assert_eq!(last, held, "case {case}");
    }
}

#[test]
fn only_records_use_up_a_number() {
    let mut d = device(ControlPath::ControlBox);
    let notify = |id: &str| {
        let control = Control {
            notify: Some(Notify::default()),
            ..Control::default()
        };
        Message::new(id, "operator", control)
    };
    let failsafe = |id: &str| {
        let control = Control::failsafes(Power::consumption(3000));
        Message::new(id, "operator", control)
    };
    receive(&mut d, &notify("n1"), 0);
    d.complete("n1", Outcome::Accepted, at(0)).unwrap();
    receive(&mut d, &limit("z", 60), 0);
    receive(&mut d, &limit("z", 60), 0);
    for _ in 0..2 {
        assert!(matches!(
            d.receive(ROUTE, &failsafe("full"), "reply", at(0)),
            Err(EngineError::Capacity)
        ));
    }
    d.complete("z", Outcome::Accepted, at(1)).unwrap();
    assert_eq!(record(&d, "z")["sequence"], 1);
    // Both entries leave with the replay window. The count goes on.
    receive(&mut d, &failsafe("f"), 101);
    let numbers: Vec<_> = d
        .evidence()
        .map(|e| (e.sequence, e.request_id, e.failsafes))
        .collect();
    assert_eq!(numbers, [(2, "f".into(), Some(Power::consumption(3000)))]);
}

#[test]
fn failsafe_settings_leave_a_record() {
    let mut d = device(ControlPath::ControlBox);
    for (second, id, outcome, error_number) in [
        (1, "a", Outcome::Accepted, 0),
        (2, "b", Outcome::Rejected, 3),
    ] {
        let control = Control::failsafes(Power::consumption(3000));
        receive(&mut d, &Message::new(id, "operator", control), second);
        d.control_for_dispatch(id, at(second)).unwrap().unwrap();
        d.complete(id, outcome, at(second)).unwrap();
        let evidence = record(&d, id);
        assert_eq!(evidence["failsafes"], json!({"consumption": 3000}));
        assert_eq!(evidence["dispatchedAt"], 1000 + second);
        assert_eq!(evidence["errorNumber"], error_number);
        assert!(evidence.get("limits").is_none());
    }
}

#[test]
fn restore_continues_the_count_and_refuses_contradicting_numbers() {
    let mut d = device(ControlPath::Gateway);
    receive(&mut d, &limit("b", 60), 1);
    d.complete("b", Outcome::Accepted, at(1)).unwrap();
    receive(&mut d, &limit("a", 60), 2);
    d.complete("a", Outcome::Accepted, at(2)).unwrap();
    let bytes = d.checkpoint(at(3)).unwrap();
    let restore = |bytes: &[u8], now| device_for_restore(ControlPath::Gateway).restore(bytes, now);

    // Every record has left with the replay window.
    let (restart, now) = (Clock::new(1003, 0), Clock::new(1103, 100));
    let mut restored = restore(&bytes, restart).unwrap();
    restored.snapshot(now).unwrap();
    assert_eq!(restored.evidence().count(), 0);
    restored
        .receive(ROUTE, &limit("c", 60), "reply", now)
        .unwrap();
    assert_eq!(record(&restored, "c")["sequence"], 3);

    let edited = |edits: &[(&str, Value)]| {
        let mut journal: Value = serde_json::from_slice(&bytes).unwrap();
        for (pointer, value) in edits {
            *journal.pointer_mut(pointer).unwrap() = value.clone();
        }
        serde_json::to_vec(&journal).unwrap()
    };
    let (a, b) = ("/ledger/a/sequence", "/ledger/b/sequence");
    for edits in [
        vec![(a, json!(1))],
        vec![(a, Value::Null)],
        vec![(a, json!(3))],
        vec![(b, json!(0))],
        vec![(a, json!(1)), (b, json!(2))],
        vec![("/last_sequence", json!(1))],
        vec![("/ledger/a/execution/Done/settings", Value::Null)],
        vec![("/ledger/a/execution/Done/settings/limits", Value::Null)],
    ] {
        assert!(
            matches!(
                restore(&edited(&edits), restart),
                Err(EngineError::Checkpoint)
            ),
            "{edits:?}"
        );
    }

    let exhausted = edited(&[("/last_sequence", json!(u64::MAX))]);
    let mut d = restore(&exhausted, restart).unwrap();
    assert!(matches!(
        d.receive(ROUTE, &limit("c", 60), "reply", now),
        Err(EngineError::Capacity)
    ));
    assert_eq!(d.evidence().count(), 0);
}

fn device_for_restore(path: ControlPath) -> LocalDevice {
    LocalDevice::new(path, ROUTE, "edge", false, 2)
        .with_replay_window(100)
        .unwrap()
}
