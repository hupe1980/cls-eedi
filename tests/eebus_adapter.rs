#![cfg(feature = "eebus")]

use std::time::Duration;

use cls_eedi::{
    eebus::{AdapterError, PowerAdapter},
    engine::{Clock, ControlPath, EngineError, LocalDevice},
    wire::{Control, Limit, Message, Payload, Power, UseCase},
};
use eebus::{
    model::{
        self, Cmd, CmdClassifier, CmdData, Datagram, DeviceType, EntityType, ErrorNumber,
        FeatureAddress, FeatureType, Function, Header, LoadControlLimitId, MsgCounter, ResultData,
        Role,
    },
    spine::{Engine, LocalDevice as SpineDevice, LocalEntity, LocalFeature, Operations},
    usecases::limitation::{self, Direction},
};

fn clock(t: u64) -> Clock {
    Clock::new(1000 + t as i64, t)
}

// Populate the binding and both snapshots through real SPINE exchanges, including the
// peer-chosen identifier. Tests below vary only the inputs under examination.
fn fixture(desc: CmdData) -> (Engine, FeatureAddress, FeatureAddress) {
    fixture_with_current(desc, Some(vec![current_entry()]))
}

fn current_entry() -> model::LoadControlLimitData {
    model::LoadControlLimitData {
        limit_id: Some(LoadControlLimitId(91)),
        is_limit_changeable: Some(true),
        ..Default::default()
    }
}

fn fixture_with_current(
    desc: CmdData,
    current: Option<Vec<model::LoadControlLimitData>>,
) -> (Engine, FeatureAddress, FeatureAddress) {
    fixture_with_reply(desc, current, |_| {})
}

fn fixture_with_reply(
    desc: CmdData,
    current: Option<Vec<model::LoadControlLimitData>>,
    edit: impl FnMut(&mut Datagram),
) -> (Engine, FeatureAddress, FeatureAddress) {
    let current = current.map(|entries| {
        CmdData::LoadControlLimitListData(model::LoadControlLimitListData {
            load_control_limit_data: Some(entries),
        })
    });
    session(limitation::load_control_feature(2), desc, current, edit)
}

fn session(
    mut feature: LocalFeature,
    descriptions: CmdData,
    current: Option<CmdData>,
    mut edit: impl FnMut(&mut Datagram),
) -> (Engine, FeatureAddress, FeatureAddress) {
    let mut functions = vec![Function::from(descriptions.key())];
    feature.set_data(descriptions).unwrap();
    if let Some(current) = current {
        functions.push(Function::from(current.key()));
        feature.set_data(current).unwrap();
    }
    let mut remote = SpineDevice::new("i:200", "inverter", DeviceType::Inverter).unwrap();
    remote
        .add_entity(LocalEntity::new([1], EntityType::PVSystem).with_feature(feature))
        .unwrap();
    let server = remote.address_of(&[1], 2);
    let mut peer = Engine::new(remote);
    let mut local =
        SpineDevice::new("i:100", "guard", DeviceType::ElectricitySupplySystem).unwrap();
    local
        .add_entity(
            LocalEntity::new([1], EntityType::GridGuard).with_feature(LocalFeature::new(
                3,
                FeatureType::Generic,
                Role::Client,
            )),
        )
        .unwrap();
    let client = local.address_of(&[1], 3);
    let mut guard = Engine::new(local);
    let mut exchange = |guard: &mut Engine| {
        while let Some(frame) = guard.poll_transmit() {
            peer.handle_datagram(&frame, Duration::ZERO);
            while let Some(mut reply) = peer.poll_transmit() {
                if reply.header.as_ref().unwrap().cmd_classifier == Some(CmdClassifier::Reply) {
                    edit(&mut reply);
                }
                guard.handle_datagram(&reply, Duration::ZERO);
            }
        }
    };
    // Detailed discovery tells the guard which writes the peer takes.
    guard.discover(server.device.as_ref().unwrap(), Duration::ZERO);
    exchange(&mut guard);
    guard.request_binding(&client, &server, Duration::ZERO);
    exchange(&mut guard);
    while guard.poll_event().is_some() {}
    for function in functions {
        guard.read(&server, &client, function, Duration::ZERO);
    }
    exchange(&mut guard);
    (guard, client, server)
}

fn desc() -> CmdData {
    let config = limitation::CsConfig::new(0, Duration::from_secs(7200));
    let system = limitation::ControllableSystem::new(config, Duration::ZERO).unwrap();
    let systems = limitation::Systems::one(Direction::Production, system);
    let mut desc = limitation::limit_descriptions(&systems);
    let CmdData::LoadControlLimitDescriptionListData(list) = &mut desc else {
        unreachable!()
    };
    list.load_control_limit_description_data.as_mut().unwrap()[0].limit_id =
        Some(LoadControlLimitId(91));
    desc
}

fn failsafe_lists() -> (
    Vec<model::DeviceConfigurationKeyValueDescriptionData>,
    Vec<model::DeviceConfigurationKeyValueData>,
) {
    let watts = |id, direction: Direction| model::DeviceConfigurationKeyValueDescriptionData {
        key_id: Some(model::DeviceConfigurationKeyId(id)),
        key_name: Some(direction.failsafe_limit_key()),
        value_type: Some(model::DeviceConfigurationKeyValueType::ScaledNumber),
        unit: Some(model::UnitOfMeasurement::W),
        ..Default::default()
    };
    let held = |id, watts| model::DeviceConfigurationKeyValueData {
        key_id: Some(model::DeviceConfigurationKeyId(id)),
        value: Some(model::DeviceConfigurationKeyValueValue {
            scaled_number: Some(model::ScaledNumber::whole(watts)),
            ..Default::default()
        }),
        is_value_changeable: Some(true),
    };
    (
        vec![
            watts(7, Direction::Consumption),
            watts(8, Direction::Production),
        ],
        vec![held(7, 4200), held(8, 3000)],
    )
}

fn failsafe_session(
    descriptions: Vec<model::DeviceConfigurationKeyValueDescriptionData>,
    values: Vec<model::DeviceConfigurationKeyValueData>,
    operations: Operations,
) -> (Engine, FeatureAddress, FeatureAddress) {
    let feature = LocalFeature::new(2, FeatureType::DeviceConfiguration, Role::Server)
        .with_function(
            Function::DeviceConfigurationKeyValueDescriptionListData,
            Operations::read(),
        )
        .with_function(Function::DeviceConfigurationKeyValueListData, operations);
    let descriptions = CmdData::DeviceConfigurationKeyValueDescriptionListData(
        model::DeviceConfigurationKeyValueDescriptionListData {
            device_configuration_key_value_description_data: Some(descriptions),
        },
    );
    let values =
        CmdData::DeviceConfigurationKeyValueListData(model::DeviceConfigurationKeyValueListData {
            device_configuration_key_value_data: Some(values),
        });
    session(feature, descriptions, Some(values), |_| {})
}

fn failsafe_device(watts: i64) -> LocalDevice {
    let mut device = LocalDevice::new(ControlPath::ControlBox, "inverter", "controller");
    device
        .capabilities("caps", vec![UseCase::Lpp], clock(0))
        .unwrap();
    let control = Control::failsafes(Power::production(watts));
    let message = Message::new("cmd", "operator", control);
    device
        .receive("inverter", &message, "unused", clock(0))
        .unwrap();
    device
}

/// The one command of the adapter's write.
fn written(adapter: &mut PowerAdapter<'_>) -> Cmd {
    let frame = adapter.poll_transmit().unwrap();
    assert!(adapter.poll_transmit().is_none());
    frame.payload.unwrap().cmd.unwrap().remove(0)
}
#[test]
fn a_failsafe_changes_one_value_whether_or_not_the_peer_takes_partial_writes() {
    for partial in [true, false] {
        let operations = if partial {
            Operations::read_write()
        } else {
            Operations::read_write_full()
        };
        let (descriptions, values) = failsafe_lists();
        let (guard, client, server) = failsafe_session(descriptions, values.clone(), operations);
        let mut local = failsafe_device(1500);
        let mut adapter =
            PowerAdapter::new(&mut local, guard, client.clone(), server.clone()).unwrap();
        let counter = adapter.dispatch("cmd", clock(1)).unwrap();
        let cmd = written(&mut adapter);
        let Some(CmdData::DeviceConfigurationKeyValueListData(list)) = cmd.data else {
            panic!("expected a failsafe write")
        };
        let entries = list.device_configuration_key_value_data.unwrap();
        // Nonnegative, unlike the active production limit.
        let changed = entries.last().unwrap();
        assert_eq!(changed.key_id, values[1].key_id);
        assert_eq!(
            changed.value.as_ref().unwrap().scaled_number,
            Some(model::ScaledNumber::whole(1500))
        );
        assert_eq!(cmd.filter.is_some(), partial);
        if partial {
            assert_eq!(entries.len(), 1);
        } else {
            assert_eq!(entries[..1], values[..1], "a full write keeps the rest");
        }
        let answer = result(counter, &server, &client, Some(ErrorNumber::None));
        adapter.handle_datagram(&answer, clock(2)).unwrap().unwrap();
        drop(adapter);
        let failsafes = local.snapshot(clock(2)).unwrap().failsafes;
        assert_eq!(failsafes, Some(Power::production(1500)));
    }
}
#[test]
fn an_unusable_failsafe_key_consumes_nothing() {
    for case in 0..7 {
        let (mut descriptions, mut values) = failsafe_lists();
        match case {
            0 => drop(descriptions.pop()),
            1 => descriptions.push(descriptions[1].clone()),
            2 => descriptions[1].unit = Some(model::UnitOfMeasurement::A),
            3 => descriptions[0].key_id = descriptions[1].key_id,
            4 => values[1].is_value_changeable = Some(false),
            5 => drop(values.pop()),
            _ => {
                descriptions[1].value_type = Some(model::DeviceConfigurationKeyValueType::Duration)
            }
        }
        let (guard, client, server) =
            failsafe_session(descriptions, values, Operations::read_write());
        let mut local = failsafe_device(1500);
        let mut adapter = PowerAdapter::new(&mut local, guard, client, server).unwrap();
        assert!(
            matches!(
                adapter.dispatch("cmd", clock(1)),
                Err(AdapterError::Failsafe)
            ),
            "case {case}"
        );
        assert!(adapter.poll_transmit().is_none());
        drop(adapter);
        assert!(local
            .control_for_dispatch("cmd", clock(1))
            .unwrap()
            .is_some());
    }
}

#[test]
fn replies_for_the_other_kind_of_control_consume_nothing() {
    let (guard, client, server) = fixture(desc());
    let mut local = failsafe_device(1500);
    let mut adapter = PowerAdapter::new(&mut local, guard, client, server).unwrap();
    assert!(matches!(
        adapter.dispatch("cmd", clock(1)),
        Err(AdapterError::Snapshot)
    ));
    assert!(adapter.poll_transmit().is_none());
    drop(adapter);
    let (descriptions, values) = failsafe_lists();
    let (guard, client, server) = failsafe_session(descriptions, values, Operations::read_write());
    let mut local = device(true, 1500);
    let mut adapter = PowerAdapter::new(&mut local, guard, client, server).unwrap();
    assert!(matches!(
        adapter.dispatch("cmd", clock(1)),
        Err(AdapterError::Snapshot)
    ));
}

#[test]
fn a_limit_for_a_peer_without_partial_writes_repeats_the_other_limits() {
    let feature = LocalFeature::new(2, FeatureType::LoadControl, Role::Server)
        .with_function(
            Function::LoadControlLimitDescriptionListData,
            Operations::read(),
        )
        .with_function(
            Function::LoadControlLimitListData,
            Operations::read_write_full(),
        );
    let other = model::LoadControlLimitData {
        limit_id: Some(LoadControlLimitId(5)),
        is_limit_active: Some(true),
        value: Some(model::ScaledNumber::whole(16)),
        ..Default::default()
    };
    let current = CmdData::LoadControlLimitListData(model::LoadControlLimitListData {
        load_control_limit_data: Some(vec![other.clone(), current_entry()]),
    });
    let (guard, client, server) = session(feature, desc(), Some(current), |_| {});
    let mut local = device(true, 1500);
    let mut adapter = PowerAdapter::new(&mut local, guard, client, server).unwrap();
    adapter.dispatch("cmd", clock(10)).unwrap();
    let cmd = written(&mut adapter);
    assert!(cmd.filter.is_none());
    let Some(CmdData::LoadControlLimitListData(list)) = cmd.data else {
        panic!("expected a limit write")
    };
    let entries = list.load_control_limit_data.unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0], other);
    assert_eq!(entries[1].limit_id, Some(LoadControlLimitId(91)));
    assert_eq!(entries[1].value, Some(model::ScaledNumber::whole(-1500)));
    let end = entries[1].time_period.as_ref().unwrap().end_time.as_ref();
    assert_eq!(end.unwrap().as_duration(), Some(Duration::from_secs(20)));
}

fn device(active: bool, watts: i64) -> LocalDevice {
    let mut device =
        LocalDevice::new(ControlPath::ControlBox, "inverter", "controller").subsequent();
    device
        .capabilities("caps", vec![UseCase::Lpp], clock(0))
        .unwrap();
    let control = Control {
        limits: Some(Power {
            consumption: None,
            production: Some(Limit {
                value: watts,
                active,
                duration: Some(30),
            }),
        }),
        ..Default::default()
    };
    device
        .receive(
            "inverter",
            &Message::new("cmd", "operator", control),
            "unused",
            clock(0),
        )
        .unwrap();
    device
}

fn result(
    counter: MsgCounter,
    source: &FeatureAddress,
    destination: &FeatureAddress,
    error: Option<ErrorNumber>,
) -> Datagram {
    Datagram {
        header: Some(Header {
            cmd_classifier: Some(CmdClassifier::Result),
            msg_counter: Some(MsgCounter(123)),
            msg_counter_reference: Some(counter),
            address_source: Some(source.clone()),
            address_destination: Some(destination.clone()),
            ..Default::default()
        }),
        payload: Some(model::Payload {
            cmd: Some(vec![Cmd::with_data(CmdData::ResultData(ResultData {
                error_number: error,
                ..Default::default()
            }))]),
        }),
    }
}

#[test]
fn result_requires_transmission_exact_headers_and_explicit_code_before_engine_correlation() {
    let (guard, client, server) = fixture(desc());
    let mut device = device(true, 1500);
    let mut adapter =
        PowerAdapter::new(&mut device, guard, client.clone(), server.clone()).unwrap();
    let counter = adapter.dispatch("cmd", clock(2)).unwrap();
    let valid = result(counter, &server, &client, Some(ErrorNumber::None));
    assert!(adapter.handle_datagram(&valid, clock(2)).unwrap().is_none());
    let frame = adapter.poll_transmit().unwrap();
    let CmdData::LoadControlLimitListData(data) =
        frame.payload.unwrap().cmd.unwrap().remove(0).data.unwrap()
    else {
        unreachable!()
    };
    let limit = &data.load_control_limit_data.unwrap()[0];
    assert_eq!(limit.limit_id, Some(LoadControlLimitId(91)));
    assert_eq!(limit.value, Some(model::ScaledNumber::whole(-1500)));
    assert_eq!(adapter.deadline(), Some(Duration::from_secs(12)));
    let mut wrong_server = server.clone();
    wrong_server.feature = client.feature;
    let mut wrong_client = client.clone();
    wrong_client.entity = Some(vec![model::AddressEntity(9)]);
    let mut wrong_device = server.clone();
    wrong_device.device = client.device.clone();
    let mut wrong_classifier = valid.clone();
    wrong_classifier.header.as_mut().unwrap().cmd_classifier = Some(CmdClassifier::Reply);
    let mut forwarded = valid.clone();
    forwarded.header.as_mut().unwrap().address_originator = Some(wrong_device.clone());
    let mut extra = valid.clone();
    extra
        .payload
        .as_mut()
        .unwrap()
        .cmd
        .as_mut()
        .unwrap()
        .push(Cmd::default());
    for incorrect in [
        wrong_classifier,
        forwarded,
        extra,
        result(counter, &server, &client, None),
        result(counter, &wrong_server, &client, Some(ErrorNumber::None)),
        result(counter, &wrong_device, &client, Some(ErrorNumber::None)),
        result(counter, &server, &wrong_client, Some(ErrorNumber::None)),
        result(
            MsgCounter(counter.0 + 1),
            &server,
            &client,
            Some(ErrorNumber::None),
        ),
    ] {
        assert!(adapter
            .handle_datagram(&incorrect, clock(2))
            .unwrap()
            .is_none());
    }
    let mut simple = valid.clone();
    let header = simple.header.as_mut().unwrap();
    header.address_source.as_mut().unwrap().device = None;
    header.address_destination.as_mut().unwrap().device = None;
    assert!(matches!(
        adapter.handle_datagram(&simple, clock(1)),
        Err(AdapterError::Local(EngineError::Clock))
    ));
    let done = adapter.finish(clock(3)).unwrap().unwrap();
    assert_eq!(done.error, ErrorNumber::None);
    assert_eq!(done.request_id, "cmd");
    assert!(matches!(done.acknowledgement.unwrap().payload,Payload::Ack(a) if a.error_number==0));
    assert!(adapter.handle_datagram(&valid, clock(4)).unwrap().is_none());
    assert!(matches!(
        adapter.dispatch("another", clock(4)),
        Err(AdapterError::Completed)
    ));
    assert!(adapter.into_engine().unwrap().poll_timeout().is_none());
}

#[test]
fn uncertain_handoff_destroys_queued_or_transmitted_write_and_blocks_redispatch() {
    for drain in [false, true] {
        let (guard, client, server) = fixture(desc());
        let mut device = device(true, 1500);
        let mut adapter = PowerAdapter::new(&mut device, guard, client, server).unwrap();
        adapter.dispatch("cmd", clock(0)).unwrap();
        if drain {
            assert!(adapter.poll_transmit().is_some());
        }
        assert!(matches!(
            adapter.into_engine(),
            Err(AdapterError::Outstanding)
        ));
        assert_eq!(device.pending().count(), 1);
        assert!(matches!(
            device.control_for_dispatch("cmd", clock(100)),
            Err(EngineError::ReconciliationRequired)
        ));
        assert!(device.snapshot(clock(100)).unwrap().limits.is_none());
    }
}

#[test]
fn ambiguous_or_wrong_unit_descriptions_preserve_first_dispatch_and_emit_nothing() {
    for case in 0..3 {
        let mut desc = desc();
        let CmdData::LoadControlLimitDescriptionListData(list) = &mut desc else {
            unreachable!()
        };
        let entries = list.load_control_limit_description_data.as_mut().unwrap();
        match case {
            0 => {
                let mut second = entries[0].clone();
                second.limit_id = Some(LoadControlLimitId(92));
                entries.push(second);
            }
            1 => {
                let mut second = entries[0].clone();
                second.limit_direction = Some(model::EnergyDirection::Consume);
                entries.push(second);
            }
            _ => entries[0].unit = None,
        }
        let (guard, client, server) = fixture(desc);
        let mut local = device(true, 10);
        let mut adapter = PowerAdapter::new(&mut local, guard, client, server).unwrap();
        assert!(matches!(
            adapter.dispatch("cmd", clock(1)),
            Err(AdapterError::Limit(_))
        ));
        assert!(adapter.poll_transmit().is_none());
        drop(adapter);
        assert!(local
            .control_for_dispatch("cmd", clock(2))
            .unwrap()
            .is_some());
    }
}

#[test]
fn inactive_timed_write_and_state_share_deadline_across_restart() {
    let (guard, client, server) = fixture(desc());
    let mut local = device(false, i64::MAX);
    let mut adapter = PowerAdapter::new(&mut local, guard, client.clone(), server.clone()).unwrap();
    let counter = adapter.dispatch("cmd", clock(7)).unwrap();
    let frame = adapter.poll_transmit().unwrap();
    let frame = model::from_json_str(&model::to_json(&frame).unwrap()).unwrap();
    let cmd = frame.payload.unwrap().cmd.unwrap().remove(0);
    let CmdData::LoadControlLimitListData(list) = cmd.data.unwrap() else {
        unreachable!()
    };
    let limit = list.load_control_limit_data.unwrap().remove(0);
    assert_eq!(limit.limit_id, Some(LoadControlLimitId(91)));
    assert_eq!(limit.is_limit_active, Some(false));
    assert_eq!(limit.value, Some(model::ScaledNumber::whole(-i64::MAX)));
    assert_eq!(
        limit.time_period.unwrap().end_time.unwrap().as_duration(),
        Some(Duration::from_secs(23))
    );
    assert_eq!(cmd.filter.unwrap().len(), 1);
    adapter
        .handle_datagram(
            &result(counter, &server, &client, Some(ErrorNumber::None)),
            clock(7),
        )
        .unwrap()
        .unwrap();
    drop(adapter);
    let bytes = local.checkpoint(clock(8)).unwrap();
    let mut resumed = LocalDevice::new(ControlPath::ControlBox, "inverter", "controller")
        .subsequent()
        .restore(&bytes, Clock::new(1010, 0))
        .unwrap();
    for (utc, expected) in [(1010, Some(20)), (1030, None)] {
        let limit = resumed
            .snapshot(Clock::new(utc, (utc - 1010) as u64))
            .unwrap()
            .limits
            .unwrap()
            .production
            .unwrap();
        assert!(!limit.active);
        assert_eq!(limit.duration, expected);
    }
}

#[test]
fn queued_expired_activations_and_releases_never_emit_writes() {
    for active in [true, false] {
        let (guard, client, server) = fixture(desc());
        let mut local = device(active, 1500);
        let mut adapter = PowerAdapter::new(&mut local, guard, client, server).unwrap();
        assert!(matches!(
            adapter.dispatch("cmd", clock(30)),
            Err(AdapterError::Expired)
        ));
        assert!(adapter.poll_transmit().is_none());
    }
}

#[test]
fn extreme_spine_clock_preserves_dispatch_authorization() {
    let (guard, client, server) = fixture(desc());
    let mut local = device(true, 1500);
    let mut adapter = PowerAdapter::new(&mut local, guard, client, server).unwrap();
    assert!(matches!(
        adapter.dispatch("cmd", Clock::new(1_000, u64::MAX)),
        Err(AdapterError::Local(EngineError::Clock))
    ));
    assert!(adapter.poll_transmit().is_none());
    assert!(adapter.dispatch("cmd", clock(0)).is_ok());
}

#[test]
fn peer_errors_keep_the_original_code_and_preserve_observed_state() {
    for (error, expected) in [
        (ErrorNumber::CommandRejected, 3),
        (ErrorNumber::CommandNotSupported, 4),
        (ErrorNumber::Other(71), 3),
    ] {
        let (guard, client, server) = fixture(desc());
        let mut local = device(true, 1500);
        let mut adapter =
            PowerAdapter::new(&mut local, guard, client.clone(), server.clone()).unwrap();
        let counter = adapter.dispatch("cmd", clock(0)).unwrap();
        adapter.poll_transmit().unwrap();
        let completion = adapter
            .handle_datagram(&result(counter, &server, &client, Some(error)), clock(0))
            .unwrap()
            .unwrap();
        assert_eq!(completion.error, error);
        assert!(
            matches!(completion.acknowledgement.unwrap().payload,Payload::Ack(a) if a.error_number==expected)
        );
        drop(adapter);
        assert!(local.snapshot(clock(0)).unwrap().limits.is_none());
    }
}

#[test]
fn both_complete_lists_and_a_single_explicitly_writable_row_are_required() {
    let (guard, client, server) = fixture_with_current(desc(), None);
    let mut local = device(true, 10);
    assert!(matches!(
        PowerAdapter::new(&mut local, guard, client, server),
        Err(AdapterError::Snapshot)
    ));
    for entries in [
        vec![],
        vec![current_entry(), current_entry()],
        vec![model::LoadControlLimitData {
            is_limit_changeable: None,
            ..current_entry()
        }],
        vec![model::LoadControlLimitData {
            is_limit_changeable: Some(false),
            ..current_entry()
        }],
    ] {
        let (guard, client, server) = fixture_with_current(desc(), Some(entries));
        let mut adapter = PowerAdapter::new(&mut local, guard, client, server).unwrap();
        assert!(matches!(
            adapter.dispatch("cmd", clock(1)),
            Err(AdapterError::Limit(_))
        ));
        assert!(adapter.poll_transmit().is_none());
    }
    assert!(local
        .control_for_dispatch("cmd", clock(2))
        .unwrap()
        .is_some());
}

#[test]
fn an_initial_current_list_fragment_cannot_authorize_a_write() {
    let (guard, client, server) =
        fixture_with_reply(desc(), Some(vec![current_entry()]), |reply| {
            let cmd = &mut reply.payload.as_mut().unwrap().cmd.as_mut().unwrap()[0];
            if matches!(cmd.data, Some(CmdData::LoadControlLimitListData(_))) {
                cmd.filter = Some(vec![model::Filter::partial()]);
            }
        });
    let mut local = device(true, 10);
    assert!(matches!(
        PowerAdapter::new(&mut local, guard, client, server),
        Err(AdapterError::Snapshot)
    ));
    assert!(local
        .control_for_dispatch("cmd", clock(2))
        .unwrap()
        .is_some());
}

#[test]
fn discovery_replies_from_another_feature_cannot_authorize_a_write() {
    let (guard, client, mut server) = fixture(desc());
    server.feature = Some(model::AddressFeature(9));
    let mut local = device(true, 10);
    assert!(matches!(
        PowerAdapter::new(&mut local, guard, client, server),
        Err(AdapterError::Snapshot)
    ));
    assert!(local
        .control_for_dispatch("cmd", clock(2))
        .unwrap()
        .is_some());
}
