//! Integrate CLS.EEDI controls and metering with an authenticated EEBUS peer.
//!
//! [`PowerAdapter`] writes LPC and LPP limits and failsafe values. [`meter_snapshot`]
//! projects complete MGCP or MPC reads. [`crate::metering::controllable_total_power`]
//! sums the signed watt readings of a fleet.
//!
//! For each write:
//!
//! 1. Establish the binding and process earlier session events.
//! 2. Read two lists from the peer in full. For a limit these are
//!    `loadControlLimitDescriptionListData` and `loadControlLimitListData`. For a failsafe
//!    value they are `deviceConfigurationKeyValueDescriptionListData` and
//!    `deviceConfigurationKeyValueListData`. Match the replies to your reads and leave both
//!    reply events in the engine.
//! 3. Build the adapter, dispatch and send the datagram at once, because the duration
//!    starts when the equipment receives it.
//! 4. Hand only this session's answers to the adapter and keep other traffic.
//! 5. After completion take the engine back with `into_engine` and process the kept traffic,
//!    such as discovery and binding changes, before the next write.
//!
//! ```
//! use cls_eedi::eebus::{AdapterError, PowerAdapter};
//! use cls_eedi::engine::Clock;
//! use eebus::model::Datagram;
//!
//! fn exchange(adapter: &mut PowerAdapter<'_>, id: &str, now: Clock,
//!             transport: impl FnOnce(Datagram) -> Datagram) -> Result<(), AdapterError> {
//!     adapter.dispatch(id, now)?;
//!     let packet = adapter.poll_transmit().expect("dispatched write");
//!     let response = transport(packet);
//!     let completion = adapter.handle_datagram(&response, now)?;
//!     // Persist completed state before publishing completion.acknowledgement.
//!     assert!(completion.is_some());
//!     Ok(())
//! }
//! ```

use std::time::Duration;

use ::eebus::model::*;
use ::eebus::spine::{Engine, SpineEvent, DEFAULT_MAX_RESPONSE_DELAY};
use ::eebus::usecases::limitation::{
    limit_withdrawals, limit_write_data, resolve_writable_limit, Direction, LimitResolutionError,
    LimitWrite,
};
use ::eebus::usecases::{write_entries, WriteError};

use crate::engine::{Clock, EngineError, LocalDevice, Outcome};
use crate::wire::{Control, Limit, Message, Power};

/// Reason a write or a session handoff could not proceed.
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    #[error("fully qualified, distinct peer endpoints and a local client feature are required")]
    Endpoint,
    #[error("drain outstanding operations, datagrams and unrelated events before handing over the SPINE engine")]
    SessionBusy,
    #[error("the local client does not hold the required remote binding")]
    Binding,
    #[error(
        "two fresh full replies from the selected feature, matching the control, are required"
    )]
    Snapshot,
    /// The peer has no single changeable failsafe value in watts for this direction.
    #[error("no unique writable failsafe value for this direction")]
    Failsafe,
    #[error(transparent)]
    Limit(#[from] LimitResolutionError),
    /// The SPINE engine sent nothing.
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error("one limit or failsafe value in one direction is required")]
    UnsupportedControl,
    #[error("a SPINE write is outstanding; reconcile the local operation if the session closes")]
    Outstanding,
    #[error("this exchange completed; return the engine and process session updates")]
    Completed,
    #[error("the limit ran out before dispatch; complete it as rejected")]
    Expired,
    #[error(transparent)]
    Local(#[from] EngineError),
}

/// A verified result and the corresponding local protocol transition.
#[derive(Debug)]
pub struct Completion {
    pub request_id: String,
    /// Absent for related controls.
    pub acknowledgement: Option<Message>,
    /// Original SPINE result for diagnostics.
    pub error: ErrorNumber,
}

struct Pending {
    id: String,
    counter: MsgCounter,
    sent: bool,
    result: Option<ErrorNumber>,
}

/// What the peer reported before the write.
enum Snapshot {
    Limits(
        LoadControlLimitDescriptionListData,
        LoadControlLimitListData,
    ),
    Failsafes(
        DeviceConfigurationKeyValueDescriptionListData,
        DeviceConfigurationKeyValueListData,
    ),
}

/// The one entry of the peer that a control addresses.
enum Entry {
    Limit(LoadControlLimitId),
    Failsafe(DeviceConfigurationKeyId),
}

/// A power setting in one direction.
enum Setting<'a> {
    Limit(&'a Limit),
    /// Watts.
    Failsafe(i64),
}

/// Writes one limit or failsafe value and records the answer of the equipment.
///
/// It exclusively owns the guard engine while a write may be retried by that engine.
/// Drop on timeout or disconnect. This discards queued frames and retransmission
/// timers. The local journal retains the consumed dispatch for reconciliation.
pub struct PowerAdapter<'a> {
    local: &'a mut LocalDevice,
    engine: Engine,
    client: FeatureAddress,
    server: FeatureAddress,
    snapshot: Snapshot,
    pending: Option<Pending>,
    completed: bool,
}

impl<'a> PowerAdapter<'a> {
    /// Bind a SPINE engine that holds exactly the two complete replies (descriptions and
    /// values, both for limits or both for failsafes) to one authenticated session and
    /// route. On construction failure the supplied SPINE engine is discarded.
    pub fn new(
        local: &'a mut LocalDevice,
        mut engine: Engine,
        client: FeatureAddress,
        server: FeatureAddress,
    ) -> Result<Self, AdapterError> {
        if client.device.as_ref() != Some(engine.device().address())
            || server.device.is_none()
            || server.device == client.device
            || client.entity.as_ref().is_none_or(Vec::is_empty)
            || server.entity.as_ref().is_none_or(Vec::is_empty)
            || server.feature.is_none()
            || !engine
                .device()
                .resolve(&client)
                .is_some_and(|f| f.role() == Role::Client)
        {
            return Err(AdapterError::Endpoint);
        }
        if engine.poll_timeout().is_some() || engine.poll_transmit().is_some() {
            return Err(AdapterError::SessionBusy);
        }
        let mut replies = Vec::with_capacity(2);
        while let Some(event) = engine.poll_event() {
            let SpineEvent::ReplyReceived {
                feature,
                data,
                is_partial,
                ..
            } = event
            else {
                return Err(AdapterError::SessionBusy);
            };
            if feature != server || is_partial || replies.len() == 2 {
                return Err(AdapterError::Snapshot);
            }
            replies.push(data);
        }
        // The replies may arrive in either order.
        replies.sort_by_key(|data| {
            matches!(
                data,
                CmdData::LoadControlLimitListData(_)
                    | CmdData::DeviceConfigurationKeyValueListData(_)
            )
        });
        let mut replies = replies.into_iter();
        let snapshot = match (replies.next(), replies.next()) {
            (
                Some(CmdData::LoadControlLimitDescriptionListData(descriptions)),
                Some(CmdData::LoadControlLimitListData(values)),
            ) => Snapshot::Limits(descriptions, values),
            (
                Some(CmdData::DeviceConfigurationKeyValueDescriptionListData(descriptions)),
                Some(CmdData::DeviceConfigurationKeyValueListData(values)),
            ) => Snapshot::Failsafes(descriptions, values),
            _ => return Err(AdapterError::Snapshot),
        };
        Ok(Self {
            local,
            engine,
            client,
            server,
            snapshot,
            pending: None,
            completed: false,
        })
    }

    /// Queue one authorized write, a limit with its remaining duration. Errors about the
    /// peer or the binding leave the one-shot dispatch authorization available.
    pub fn dispatch(&mut self, request_id: &str, now: Clock) -> Result<MsgCounter, AdapterError> {
        if self.completed {
            return Err(AdapterError::Completed);
        }
        if self.pending.is_some() {
            return Err(AdapterError::Outstanding);
        }
        if !self
            .engine
            .relations()
            .holds_binding(&self.client, &self.server)
        {
            return Err(AdapterError::Binding);
        }
        let (_, control) = self
            .local
            .pending()
            .find(|(id, _)| *id == request_id)
            .ok_or(EngineError::Unexpected)?;
        let (direction, setting) = directional(control)?;
        let entry = match (&self.snapshot, setting) {
            (Snapshot::Limits(descriptions, values), Setting::Limit(_)) => {
                Entry::Limit(resolve_writable_limit(descriptions, values, direction)?)
            }
            (Snapshot::Failsafes(descriptions, values), Setting::Failsafe(_)) => {
                Entry::Failsafe(writable_failsafe(descriptions, values, direction)?)
            }
            _ => return Err(AdapterError::Snapshot),
        };
        let elapsed = Duration::from_secs(now.elapsed_seconds);
        let delay = self
            .server
            .device
            .as_ref()
            .and_then(|d| self.engine.peer(d))
            .and_then(|p| p.feature_at(&self.server))
            .and_then(|f| f.max_response_delay)
            .unwrap_or(DEFAULT_MAX_RESPONSE_DELAY);
        elapsed.checked_add(delay).ok_or(EngineError::Clock)?;
        let control = self
            .local
            .control_for_dispatch(request_id, now)?
            .ok_or(AdapterError::Expired)?;
        let (data, withdraw) = match (entry, directional(&control)?.1) {
            (Entry::Limit(id), Setting::Limit(limit)) => {
                let write = LimitWrite {
                    is_active: limit.active,
                    value: ScaledNumber::whole(limit.value),
                    duration: limit.duration.map(|s| Duration::from_secs(s.into())),
                };
                (
                    limit_write_data(&write, id, direction),
                    limit_withdrawals(&write, id),
                )
            }
            (Entry::Failsafe(id), Setting::Failsafe(watts)) => {
                (failsafe_data(id, watts), Vec::new())
            }
            _ => unreachable!("dispatch returns the inspected control"),
        };
        let counter = write_entries(
            &mut self.engine,
            &self.client,
            &self.server,
            data,
            withdraw,
            elapsed,
        )
        .inspect_err(|_| {
            // Nothing was sent, so the control may be dispatched again.
            let _ = self.local.retry(request_id);
        })?;
        self.pending = Some(Pending {
            id: request_id.into(),
            counter,
            sent: false,
            result: None,
        });
        Ok(counter)
    }

    /// Take the write for immediate delivery on this authenticated session.
    pub fn poll_transmit(&mut self) -> Option<Datagram> {
        let frame = self.engine.poll_transmit()?;
        self.pending.as_mut()?.sent = true;
        Some(frame)
    }

    /// First SPINE response deadline in the elapsed clock domain. On timeout,
    /// discard this adapter, then reconcile the outstanding CLS.EEDI operation.
    pub fn deadline(&self) -> Option<Duration> {
        self.engine.poll_timeout()
    }

    /// Accept a single result delivered by the authenticated, directly connected
    /// peer. Unrelated frames return `None`. A device component omitted in simple
    /// addressing resolves to its authenticated endpoint (SPINE §5.2.2.1).
    pub fn handle_datagram(
        &mut self,
        packet: &Datagram,
        now: Clock,
    ) -> Result<Option<Completion>, AdapterError> {
        let Some(pending) = &mut self.pending else {
            return Ok(None);
        };
        if !pending.sent || pending.result.is_some() {
            return Ok(None);
        }
        let Some(header) = &packet.header else {
            return Ok(None);
        };
        let Some(error) = result_code(packet) else {
            return Ok(None);
        };
        if header.cmd_classifier != Some(CmdClassifier::Result)
            || header.msg_counter.is_none()
            || header
                .address_originator
                .as_ref()
                .is_some_and(|origin| !matches_endpoint(Some(origin), &self.server))
            || header.msg_counter_reference != Some(pending.counter)
            || !matches_endpoint(header.address_source.as_ref(), &self.server)
            || !matches_endpoint(header.address_destination.as_ref(), &self.client)
        {
            return Ok(None);
        }
        let mut normalized;
        let frame = if header.address_source.as_ref() == Some(&self.server)
            && header.address_destination.as_ref() == Some(&self.client)
        {
            packet
        } else {
            normalized = packet.clone();
            let header = normalized.header.as_mut().expect("validated header");
            header.address_source = Some(self.server.clone());
            header.address_destination = Some(self.client.clone());
            &normalized
        };
        self.engine
            .handle_datagram(frame, Duration::from_secs(now.elapsed_seconds));
        if !matches!(self.engine.poll_event(), Some(SpineEvent::ResultReceived {request, error: observed}) if request == pending.counter && observed == error)
        {
            return Ok(None);
        }
        pending.result = Some(error);
        self.finish(now)
    }

    /// Retry the local journal transition if, for example, recording a definitive
    /// equipment result failed due to an invalid local clock.
    pub fn finish(&mut self, now: Clock) -> Result<Option<Completion>, AdapterError> {
        let Some((pending, error)) = self
            .pending
            .as_ref()
            .and_then(|p| p.result.map(|error| (p, error)))
        else {
            return Ok(None);
        };
        let outcome = match error {
            ErrorNumber::None => Outcome::Accepted,
            ErrorNumber::DestinationUnknown
            | ErrorNumber::DestinationUnreachable
            | ErrorNumber::CommandNotSupported => Outcome::Unsupported,
            _ => Outcome::Rejected,
        };
        let acknowledgement = self.local.complete(&pending.id, outcome, now)?;
        let request_id = self.pending.take().expect("verified pending result").id;
        self.completed = true;
        Ok(Some(Completion {
            request_id,
            acknowledgement,
            error,
        }))
    }

    /// Recover a clean engine. An unresolved write destroys the engine, including
    /// its SPINE retry buffer, and remains pending on the local device.
    pub fn into_engine(self) -> Result<Engine, AdapterError> {
        if self.pending.is_some() {
            return Err(AdapterError::Outstanding);
        }
        Ok(self.engine)
    }
}

/// Failsafe values are nonnegative in both directions (LPC-021, LPP-021), unlike the
/// active production limit.
fn failsafe_data(id: DeviceConfigurationKeyId, watts: i64) -> CmdData {
    let entry = DeviceConfigurationKeyValueData {
        key_id: Some(id),
        value: Some(DeviceConfigurationKeyValueValue {
            scaled_number: Some(ScaledNumber::whole(watts)),
            ..Default::default()
        }),
        ..Default::default()
    };
    CmdData::DeviceConfigurationKeyValueListData(DeviceConfigurationKeyValueListData {
        device_configuration_key_value_data: Some(vec![entry]),
    })
}

fn directional(control: &Control) -> Result<(Direction, Setting<'_>), AdapterError> {
    fn one<T>(power: &Power<T>) -> Option<(Direction, &T)> {
        match (&power.consumption, &power.production) {
            (Some(value), None) => Some((Direction::Consumption, value)),
            (None, Some(value)) => Some((Direction::Production, value)),
            _ => None,
        }
    }
    let setting = match control {
        Control {
            limits: Some(limits),
            failsafes: None,
            trust: None,
            notify: None,
        } => one(limits).map(|(direction, limit)| (direction, Setting::Limit(limit))),
        Control {
            limits: None,
            failsafes: Some(failsafes),
            trust: None,
            notify: None,
        } => one(failsafes).map(|(direction, watts)| (direction, Setting::Failsafe(*watts))),
        _ => None,
    };
    setting.ok_or(AdapterError::UnsupportedControl)
}

/// Find the one changeable failsafe value of a direction (LPC and LPP, tables 24 and 25).
fn writable_failsafe(
    descriptions: &DeviceConfigurationKeyValueDescriptionListData,
    values: &DeviceConfigurationKeyValueListData,
    direction: Direction,
) -> Result<DeviceConfigurationKeyId, AdapterError> {
    let name = direction.failsafe_limit_key();
    let descriptions = descriptions
        .device_configuration_key_value_description_data
        .as_deref()
        .unwrap_or_default();
    let mut named = descriptions
        .iter()
        .filter(|d| d.key_name.as_ref() == Some(&name));
    let (Some(key), None) = (named.next(), named.next()) else {
        return Err(AdapterError::Failsafe);
    };
    let id = key.key_id.ok_or(AdapterError::Failsafe)?;
    let same_id = descriptions.iter().filter(|d| d.key_id == Some(id)).count();
    let mut current = values
        .device_configuration_key_value_data
        .iter()
        .flatten()
        .filter(|v| v.key_id == Some(id));
    let (Some(value), None) = (current.next(), current.next()) else {
        return Err(AdapterError::Failsafe);
    };
    let writable = same_id == 1
        && key.value_type == Some(DeviceConfigurationKeyValueType::ScaledNumber)
        && key.unit == Some(UnitOfMeasurement::W)
        && value.is_value_changeable == Some(true);
    writable.then_some(id).ok_or(AdapterError::Failsafe)
}

fn matches_endpoint(actual: Option<&FeatureAddress>, expected: &FeatureAddress) -> bool {
    actual.is_some_and(|a| {
        a.entity == expected.entity
            && a.feature == expected.feature
            && (a.device.is_none() || a.device == expected.device)
    })
}

fn result_code(packet: &Datagram) -> Option<ErrorNumber> {
    let [cmd] = packet.payload.as_ref()?.cmd.as_deref()? else {
        return None;
    };
    if cmd
        .function
        .as_ref()
        .is_some_and(|f| f != &Function::ResultData)
        || cmd.filter.is_some()
    {
        return None;
    }
    let CmdData::ResultData(result) = cmd.data.as_ref()? else {
        return None;
    };
    result.error_number
}

mod metering;
pub use metering::{meter_snapshot, MeterError, MeterProfile, MAX_METER_LIST_ROWS};

#[cfg(feature = "eebus-pairing")]
mod pairing;
#[cfg(feature = "eebus-pairing")]
pub use pairing::confirm_pairing;
