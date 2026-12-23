use super::*;
use crate::wire::Limit;

/// Where the local-device role runs. The wire protocol does not carry it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControlPath {
    /// A control box between the gateway and the equipment.
    ControlBox,
    /// The smart-meter gateway itself, without a control box.
    Gateway,
}

/// What a local device knows about one admitted power limit.
///
/// It states arrival and the equipment's answer, not physical power, and is unsigned.
/// Times are Unix seconds. The JSON form omits absent values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Evidence {
    pub path: ControlPath,
    pub route: String,
    pub request_id: String,
    /// The limits as received, with their original duration.
    pub limits: Power<Limit>,
    pub received_at: i64,
    /// Release to the equipment adapter. Absent if nothing was released, or if a
    /// restart came before the next checkpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatched_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<i64>,
    /// The acknowledgement's error number: 0 means the equipment accepted the limit.
    /// Absent while the outcome is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_number: Option<u64>,
}
