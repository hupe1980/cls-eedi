use cls_eedi::engine::{
    Clock, ControlPath, DeviceEvent, EngineError, Evidence, LocalDevice, Outcome, Stamp,
};
use cls_eedi::wire::{Control, Limit, Message, Notify, Pairing, Power, TrustEntry, UseCase};
use serde_json::{json, Value};

const ROUTE: &str = "pump";

fn at(second: u64) -> Clock {
    Clock::new(1000 + second as i64, second)
}
fn device(path: ControlPath) -> LocalDevice {
    let mut device = LocalDevice::new(path, ROUTE, "edge")
        .with_capacity(4)
        .with_replay_window(100);
    device
        .capabilities("caps", vec![UseCase::Lpc], at(0))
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
        "path": "gateway", "route": ROUTE, "sequence": 1, "requestId": "a",
        "received": {"at": 1001, "run": 1, "tick": 1},
        "limits": {"consumption": {"value": 4200, "active": true, "duration": 60}},
    });
    assert_eq!(record(&d, "a"), expected);

    d.control_for_dispatch("a", at(2)).unwrap().unwrap();
    expected["dispatched"] = json!({"at": 1002, "run": 1, "tick": 2});
    assert_eq!(record(&d, "a"), expected);
    d.complete("a", Outcome::Unknown, at(3)).unwrap();
    assert_eq!(record(&d, "a"), expected);

    d.complete("a", Outcome::Rejected, at(4)).unwrap();
    expected["completed"] = json!({"at": 1004, "run": 1, "tick": 4});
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
    assert_eq!(evidence.dispatched, None);
    assert_eq!(evidence.error_number, Some(3));
}

#[test]
fn refusals_leave_one_record_and_the_window_ends_it() {
    let mut d = device(ControlPath::ControlBox);
    let unsupported = Control::limits(Power::production(Limit::active(100)));
    let unsupported = Message::new("a", "operator", unsupported);
    receive(&mut d, &unsupported, 0);
    receive(&mut d, &unsupported, 9);
    let evidence: Vec<_> = d.evidence().collect();
    assert_eq!(evidence.len(), 1);
    assert_eq!(evidence[0].error_number, Some(4));
    assert_eq!(evidence[0].dispatched, None);
    assert_eq!(evidence[0].completed, Some(evidence[0].received));

    receive(&mut d, &limit("b", 60), 10);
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

    for (field, value) in [
        ("received/at", json!(-1)),
        ("dispatched/at", json!(-1)),
        ("dispatched/run", json!(0)),
        ("dispatched/tick", json!(0)),
        ("dispatched/tick", json!(4)),
        ("execution/Done/completed/at", json!(-1)),
        ("execution/Done/completed", Value::Null),
    ] {
        let mut journal: Value = serde_json::from_slice(&bytes).unwrap();
        let pointer = format!("/ledger/a/{field}");
        *journal.pointer_mut(&pointer).unwrap() = value.clone();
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
        let mut d = LocalDevice::new(ControlPath::Gateway, ROUTE, "edge");
        d.capabilities("caps", vec![UseCase::Lpc, UseCase::Lpp], at(0))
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
        assert_eq!(evidence["dispatched"]["at"], 1000 + second);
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
    LocalDevice::new(path, ROUTE, "edge")
        .with_capacity(4)
        .with_replay_window(100)
}

/// The wall clock is `ahead` of the true time, which starts at 1000 with the monotonic clock.
fn skewed(second: u64, ahead: i64) -> Clock {
    Clock::new(1000 + second as i64 + ahead, second)
}
fn accept(d: &mut LocalDevice, id: &str, seconds: u32, now: Clock) -> Stamp {
    d.receive(ROUTE, &limit(id, seconds), "reply", now).unwrap();
    d.complete(id, Outcome::Accepted, now).unwrap();
    d.evidence_for(id).unwrap().received
}

#[test]
fn a_clock_step_follows_from_the_records() {
    // Seconds that the clock jumps between two limits 100 seconds apart, and after the last.
    for step in [-3600, -100, -5, 0, 5, 3600] {
        let mut d = device(ControlPath::Gateway);
        let first = accept(&mut d, "a", 60, skewed(0, 9000));
        let second = accept(&mut d, "b", 60, skewed(100, 9000 + step));
        assert_eq!(first.on_clock_of(second).unwrap() - first.at, step);
        let now = d.stamp(skewed(150, 9000 + 2 * step)).unwrap();
        assert_eq!(second.on_clock_of(now).unwrap() - second.at, step);
        // The reference may also be the earlier one.
        assert_eq!(second.on_clock_of(first).unwrap() - second.at, -step);
    }
}

#[test]
fn arrival_plus_duration_is_the_end_of_the_limit_for_any_clock() {
    let mut seed = 1_u64;
    let mut below = |n: u64| {
        // SplitMix64.
        seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % n
    };
    for case in 0..2000 {
        let mut d = device(ControlPath::Gateway);
        let start = below(50);
        let duration = 1 + below(40);
        let mut ahead = 10_000;
        let received = accept(&mut d, "a", duration as u32, skewed(start, ahead));
        let mut ended = None;
        for second in start..=start + duration + 5 {
            if below(4) == 0 {
                ahead = below(20_000) as i64;
            }
            let state = d.snapshot(skewed(second, ahead)).unwrap();
            let active = state.limits.unwrap().consumption.unwrap().active;
            if !active && ended.is_none() {
                ended = Some(second);
            }
        }
        // The export happens on a right clock.
        let now = d.stamp(skewed(start + 60, 0)).unwrap();
        let arrival = received.on_clock_of(now).unwrap();
        assert_eq!(arrival, 1000 + start as i64, "case {case}");
        let end = arrival + duration as i64;
        assert_eq!(ended, Some(end as u64 - 1000), "case {case}");
    }
}

// Switched off for an hour, started with the old time and corrected later.
#[test]
fn a_right_time_is_not_corrected_across_a_restart() {
    let mut d = device(ControlPath::Gateway);
    let before = accept(&mut d, "a", 60, at(0));
    let bytes = d.checkpoint(at(10)).unwrap();
    let mut d = device_for_restore(ControlPath::Gateway)
        .restore(&bytes, Clock::new(1010, 0))
        .unwrap();
    let after = accept(&mut d, "b", 60, Clock::new(1011, 1));
    let now = d.stamp(Clock::new(4620, 10)).unwrap();
    assert_eq!((before.run, after.run, now.run), (1, 2, 2));
    assert_eq!(before.on_clock_of(now), None);
    assert_eq!(now.on_clock_of(before), None);
    assert_eq!(after.on_clock_of(now), Some(4611));
    assert!(before.tick < after.tick);
}

#[test]
fn extreme_stamps_convert_to_nothing() {
    let stamp = |at, tick| Stamp { at, run: 1, tick };
    assert_eq!(stamp(0, u64::MAX).on_clock_of(stamp(0, 0)), None);
    assert_eq!(stamp(0, 0).on_clock_of(stamp(i64::MIN, 1)), None);
    assert_eq!(stamp(0, 1).on_clock_of(stamp(i64::MAX, 0)), None);
    assert_eq!(
        stamp(0, 0).on_clock_of(stamp(i64::MAX, u64::MAX >> 1)),
        Some(0)
    );
}

#[test]
fn records_stay_identical_through_restarts_on_a_stepping_clock() {
    let mut d = device(ControlPath::Gateway);
    accept(&mut d, "a", 60, at(1));
    accept(&mut d, "b", 60, skewed(4, -900));
    let before: Vec<_> = d.evidence().collect();
    assert!(before[1].received.at < before[0].received.at);
    let mut utc = 104;
    let mut bytes = d.checkpoint(Clock::new(utc, 4)).unwrap();
    for off in [600, 0, -50, 1_000_000] {
        utc += off;
        let now = Clock::new(utc, 7);
        d = device_for_restore(ControlPath::Gateway)
            .restore(&bytes, now)
            .unwrap();
        assert_eq!(d.evidence().collect::<Vec<_>>(), before);
        bytes = d.checkpoint(now).unwrap();
    }
    // 3 and 0 of 100 seconds of memory were used before the first restart.
    d.stamp(Clock::new(utc, 7 + 96)).unwrap();
    assert_eq!(d.evidence().count(), 2);
    d.stamp(Clock::new(utc, 7 + 97)).unwrap();
    assert_eq!(d.evidence().count(), 1);
    d.stamp(Clock::new(utc, 7 + 100)).unwrap();
    assert_eq!(d.evidence().count(), 0);
}
