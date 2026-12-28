//! Deterministic, per-route CLS.EEDI roles. Callers own clocks, MQTT and equipment.
//!
//! Keep one engine per authorized target. Checkpoint a local device before issuing
//! its requested equipment operation and again before publishing its completion.
//! On restart, reconcile pending IDs with equipment. A lost acknowledgement can
//! then be replayed without executing the operation again.

mod backend;
mod device;
mod evidence;
mod observations;
mod timeline;

pub use backend::{Backend, BackendEvent};
pub use device::{DeviceEvent, InstalledCertificate, LocalDevice, Outcome};
pub use evidence::{ControlPath, Evidence, Stamp};
use serde::{Deserialize, Serialize};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::wire::{Control, Message, Payload, Power, Property, State, WireError};
use timeline::Timeline;

/// UTC and monotonic seconds sampled together by the application.
///
/// The monotonic part decides order and expiry. UTC labels records and measures the time
/// between a checkpoint and its restore. It may step in either direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    /// Seconds since the Unix epoch.
    pub unix_seconds: i64,
    /// Seconds from an arbitrary process-local monotonic origin.
    pub elapsed_seconds: u64,
}

impl Clock {
    /// Sample the system clock now, with the time since `origin` as the monotonic part.
    /// Take `origin` once when the process starts.
    ///
    /// On Linux, `Instant` stands still while the host is suspended. Limits then last longer.
    ///
    /// ```
    /// use cls_eedi::engine::Clock;
    /// let origin = std::time::Instant::now();
    /// assert!(Clock::since(origin).unix_seconds > 1_700_000_000);
    /// ```
    pub fn since(origin: Instant) -> Self {
        // Before 1970 the engines refuse the sample, like any negative time.
        let unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(-1, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        Self::new(unix, origin.elapsed().as_secs())
    }

    /// Construct a clock sample. The engines reject negative UTC and regressing elapsed time.
    pub const fn new(unix_seconds: i64, elapsed_seconds: u64) -> Self {
        Self {
            unix_seconds,
            elapsed_seconds,
        }
    }
}

/// Application or protocol interaction errors. Display never contains payload data.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// The supplied route differs from the provisioned target.
    #[error("publication does not match the engine route")]
    Route,
    /// The peer sent an unexpected message or correlated it to a different exchange.
    #[error("unexpected message type or relation")]
    Unexpected,
    /// Another operation for this property, or another read, is in flight.
    #[error("a conflicting request is already in flight")]
    Busy,
    /// More meters than one state message can carry, or a counter reached its end.
    #[error("engine capacity exhausted")]
    Capacity,
    /// Repeated IDs with different content cannot share a completion.
    #[error("request ID reused with different content")]
    IdConflict,
    /// Equipment may already have acted. Reconcile its observed outcome before completion.
    #[error("equipment outcome requires reconciliation")]
    ReconciliationRequired,
    /// The monotonic clock went back, UTC is negative or a deadline is out of range.
    #[error("monotonic clock regressed or deadline cannot be represented")]
    Clock,
    /// Stored state is damaged, from an unsupported revision or for a different route.
    #[error("invalid checkpoint")]
    Checkpoint,
    /// Trust readback must contain the certificate's SKI supplied by the equipment.
    #[error("a verified trust readback is required")]
    TrustReadback,
    /// A pairing observation is stale, ambiguous or inconsistent with the active credential.
    #[error("pairing result does not match the active trust replacement")]
    PairingMismatch,
    /// A multi-direction desired state has no unambiguous 1.2.0 control encoding.
    #[error("accumulated settings cannot be expressed in one legal control reply")]
    DesiredState,
    /// The message violates the wire contract.
    #[error(transparent)]
    Wire(#[from] WireError),
}

fn checked(message: Message) -> Result<Message, EngineError> {
    message.encode()?;
    Ok(message)
}

fn families(c: &Control) -> [bool; 4] {
    [
        c.limits.is_some(),
        c.failsafes.is_some(),
        c.trust.is_some(),
        c.notify.is_some(),
    ]
}

fn conflicts(a: &Control, b: &Control) -> bool {
    families(a)
        .into_iter()
        .zip(families(b))
        .any(|(a, b)| a && b)
}

fn merge_power<T: Clone>(current: &mut Option<Power<T>>, patch: &Option<Power<T>>) {
    if let Some(patch) = patch {
        let slot = current.get_or_insert_with(|| Power {
            consumption: None,
            production: None,
        });
        if patch.consumption.is_some() {
            slot.consumption.clone_from(&patch.consumption);
        }
        if patch.production.is_some() {
            slot.production.clone_from(&patch.production);
        }
    }
}

/// Absolute deadlines in engine elapsed seconds, one per power direction.
#[derive(Default, Serialize, Deserialize)]
struct Deadlines([Option<u64>; 2]);

impl Deadlines {
    fn update(&mut self, c: &Control, received_at: u64) -> Result<(), EngineError> {
        if let Some(power) = &c.limits {
            for (slot, limit) in self
                .0
                .iter_mut()
                .zip([&power.consumption, &power.production])
            {
                if let Some(limit) = limit {
                    *slot = limit
                        .duration
                        .map(|d| {
                            received_at
                                .checked_add(u64::from(d))
                                .ok_or(EngineError::Clock)
                        })
                        .transpose()?;
                }
            }
        }
        Ok(())
    }

    fn apply(&self, power: &mut Option<Power<crate::wire::Limit>>, now: u64) {
        if let Some(power) = power {
            for (slot, limit) in self
                .0
                .iter()
                .zip([&mut power.consumption, &mut power.production])
            {
                if let (Some(expires), Some(limit)) = (slot, limit) {
                    let left = expires.saturating_sub(now);
                    if left == 0 {
                        limit.active = false;
                        limit.duration = None;
                    } else {
                        limit.duration = Some(u32::try_from(left).unwrap_or(u32::MAX));
                    }
                }
            }
        }
    }
}

/// Meters one state message can carry.
const MAX_METERS: usize = 256;

fn has(state: &State, property: Property) -> bool {
    match property {
        Property::Limits => state.limits.is_some(),
        Property::Failsafes => state.failsafes.is_some(),
        Property::Trust => state.trust.is_some(),
        Property::Notify => state.notify.is_some(),
        Property::Measurements => state.measurements.is_some(),
        Property::SupportedEebusUseCases => state.supported_eebus_use_cases.is_some(),
    }
}

/// Take over one property, including its absence.
fn replace(state: &mut State, input: &State, property: Property) {
    match property {
        Property::Limits => state.limits.clone_from(&input.limits),
        Property::Failsafes => state.failsafes.clone_from(&input.failsafes),
        Property::Trust => state.trust.clone_from(&input.trust),
        Property::Notify => state.notify.clone_from(&input.notify),
        Property::Measurements => state.measurements.clone_from(&input.measurements),
        Property::SupportedEebusUseCases => state
            .supported_eebus_use_cases
            .clone_from(&input.supported_eebus_use_cases),
    }
}

fn ack(source: &str, relation: &str, error_number: u64) -> Result<Message, EngineError> {
    checked(
        Message::new(
            relation,
            source,
            Payload::Ack(crate::wire::Ack { error_number }),
        )
        .related_to(relation),
    )
}
