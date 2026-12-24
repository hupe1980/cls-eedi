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

/// What a local device knows about one admitted power limit or failsafe setting.
///
/// It states arrival and the equipment's answer, not physical power, and is unsigned.
/// A failsafe record states the setting, not when the equipment fell back to it.
/// Times are Unix seconds. The JSON form omits absent values.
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
    pub received_at: i64,
    /// Release to the equipment adapter. Absent if nothing was released, or if a
    /// restart came before the next checkpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatched_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<i64>,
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
