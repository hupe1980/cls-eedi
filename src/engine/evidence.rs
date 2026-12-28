use super::*;
use crate::wire::{Control, Limit};

/// Where the local-device role runs. The wire protocol does not carry it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControlPath {
    /// A control box between the gateway and the equipment.
    ControlBox,
    /// The smart-meter gateway itself, without a control box.
    Gateway,
}

/// One moment on the clocks of a local device.
///
/// The wall clock can be corrected, so [`at`](Self::at) can go back between two stamps.
/// [`tick`](Self::tick) never does, and it alone decides when a limit ends: `duration`
/// seconds after [`Evidence::received`]. Compare stamps with [`on_clock_of`](Self::on_clock_of).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Stamp {
    /// Unix seconds that the wall clock showed.
    pub at: i64,
    /// Counts the starts of the device from 1. Each restore begins a new run.
    pub run: u64,
    /// Seconds from an arbitrary origin. Time off between two runs counts as far as the
    /// wall clock could measure it.
    pub tick: u64,
}

impl Stamp {
    /// A device before its first clock sample.
    pub(super) const ORIGIN: Self = Self {
        at: 0,
        run: 1,
        tick: 0,
    };

    /// Whether an engine can have taken this stamp after `earlier`. The wall clock may
    /// have gone back.
    pub(super) const fn follows(self, earlier: Self) -> bool {
        self.run >= earlier.run && self.tick >= earlier.tick
    }

    /// The Unix time of this moment on the wall clock as it was set at `reference`.
    ///
    /// If it differs from [`at`](Self::at), the clock was corrected in between, by that much
    /// in total. One second is rounding.
    /// `None` if the stamps are from different runs, because no steady clock measured
    /// the time between them, or if the result is out of range.
    ///
    /// ```
    /// use cls_eedi::engine::Stamp;
    /// let received = Stamp { at: 1_800_003_600, run: 1, tick: 20 };
    /// // Ten minutes later, after the clock was set back by an hour.
    /// let now = Stamp { at: 1_800_000_600, run: 1, tick: 620 };
    /// assert_eq!(received.on_clock_of(now), Some(1_800_000_000));
    /// ```
    pub fn on_clock_of(self, reference: Self) -> Option<i64> {
        let ticks = i128::from(self.tick) - i128::from(reference.tick);
        (self.run == reference.run)
            .then(|| i64::try_from(i128::from(reference.at) + ticks).ok())
            .flatten()
    }
}

/// What a local device knows about one admitted power limit or failsafe setting.
///
/// It states arrival and the equipment's answer, not physical power, and is unsigned.
/// A failsafe record states the setting, not when the equipment fell back to it.
/// The JSON form omits absent values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Evidence {
    pub path: ControlPath,
    pub route: String,
    /// Position among the device's records, from 1 without gaps. Of the accepted limits
    /// for one direction, the one with the highest number took effect last.
    pub sequence: u64,
    pub request_id: String,
    /// The limits as received, with their original duration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<Power<Limit>>,
    /// The failsafe setting as received, in watts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failsafes: Option<Power<i64>>,
    /// Arrival. A duration counts from here.
    pub received: Stamp,
    /// Release to the equipment adapter. Absent if nothing was released, or if a
    /// restart came before the next checkpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatched: Option<Stamp>,
    /// The outcome became known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<Stamp>,
    /// The acknowledgement's error number: 0 means the equipment accepted the control.
    /// Absent while the outcome is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_number: Option<u64>,
}

/// The part of a control that evidence keeps. The rest can hold pairing secrets.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PowerSettings {
    pub(super) limits: Option<Power<Limit>>,
    pub(super) failsafes: Option<Power<i64>>,
}

impl PowerSettings {
    pub(super) fn of(control: &Control) -> Option<Self> {
        (control.limits.is_some() || control.failsafes.is_some()).then(|| Self {
            limits: control.limits.clone(),
            failsafes: control.failsafes.clone(),
        })
    }
}
