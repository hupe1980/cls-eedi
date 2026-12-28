//! Typed CLS.EEDI 1.x JSON messages. The default sender version is 1.2.0.
//!
//! Use [Message::decode] at the trust boundary. Its budgets include unknown extension
//! fields. Explicit nulls are rejected for typed fields and duplicate keys are rejected
//! throughout a message. Unknown properties, use cases and meter sources are dropped.
//! Deserializing a payload struct directly skips these checks, except the
//! power-property nesting check.

mod decimal;
mod json;
mod object;
mod trust_report;
mod types;
mod validation;

pub use trust_report::{TrustReport, TrustSummary};
use types::MISPLACED_DIRECTION;
pub use types::*;
use validation::{enforce_collection_budget, require, validate_payload};

use object::Node;
use semver::Version;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::fmt;

/// Maximum payload accepted by the default codec, in bytes.
pub const MAX_MESSAGE_BYTES: usize = 256 * 1024;

/// Wire resource budgets. The byte limit is checked before parsing.
#[derive(Clone, Copy, Debug)]
pub struct DecodeLimits {
    pub bytes: usize,
    pub depth: usize,
    pub entries_per_container: usize,
}
impl Default for DecodeLimits {
    fn default() -> Self {
        Self {
            bytes: MAX_MESSAGE_BYTES,
            depth: 32,
            entries_per_container: 256,
        }
    }
}

#[derive(thiserror::Error, PartialEq, Eq)]
pub enum WireError {
    #[error("message exceeds the configured byte limit")]
    TooLarge,
    #[error("invalid JSON, duplicate key, or container limit exceeded")]
    InvalidJson,
    #[error("invalid CLS.EEDI field: {0}")]
    Field(&'static str),
    #[error("CLS.EEDI protocol violation: {0}")]
    Protocol(&'static str),
    #[error("incompatible CLS.EEDI major version")]
    UnsupportedMajor { id: String, kind: Kind },
}
// No user-controlled value is interpolated into diagnostics.
impl fmt::Debug for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Correlation metadata for a protocol-defined error reply.
#[derive(Clone, PartialEq, Eq)]
pub struct ReplyHint {
    pub id: String,
    pub kind: Kind,
    pub error_number: u64,
}
impl fmt::Debug for ReplyHint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplyHint")
            .field("kind", &self.kind)
            .field("error_number", &self.error_number)
            .finish_non_exhaustive()
    }
}
#[derive(Debug, thiserror::Error)]
#[error("{error}")]
pub struct DecodeFailure {
    pub error: WireError,
    pub reply: Option<ReplyHint>,
}
impl From<WireError> for DecodeFailure {
    fn from(error: WireError) -> Self {
        Self { error, reply: None }
    }
}
impl WireError {
    fn ack_code(&self) -> u64 {
        match self {
            Self::UnsupportedMajor { .. } | Self::Protocol(_) => 2,
            _ => 1,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    pub source: String,
    pub relation: Option<String>,
    pub protocol: Version,
    pub payload: Payload,
}
impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Message")
            .field("kind", &self.payload.kind())
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: Kind,
    id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    relation: Option<String>,
}

impl Message {
    /// Builds an outbound 1.2.0 message. Validation occurs on encode.
    pub fn new(
        id: impl Into<String>,
        source: impl Into<String>,
        payload: impl Into<Payload>,
    ) -> Self {
        Self {
            id: id.into(),
            source: source.into(),
            protocol: Version::new(1, 2, 0),
            relation: None,
            payload: payload.into(),
        }
    }
    #[must_use]
    pub fn related_to(mut self, id: impl Into<String>) -> Self {
        self.relation = Some(id.into());
        self
    }
    /// Decodes with default resource budgets. An incompatible major returns the original
    /// ID and kind so the role can correlate a negative acknowledgement and suppress ack loops.
    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        Self::decode_with(bytes, DecodeLimits::default())
    }
    pub fn decode_with(bytes: &[u8], limits: DecodeLimits) -> Result<Self, WireError> {
        Self::decode_bounded(bytes, limits).map_err(|failure| failure.error)
    }
    /// Provides a possible negative acknowledgement only after resolving an unambiguous
    /// envelope. The caller must still authorize the route and check the message direction.
    /// Code 1 denotes invalid schema data and code 2 a protocol violation. Major-version
    /// incompatibility produces a hint for any recognized non-ack message (REQ-3/4).
    /// Within the supported major, reads and standalone controls are eligible (REQ-27/28).
    pub fn decode_for_reply(bytes: &[u8]) -> Result<Self, DecodeFailure> {
        Self::decode_bounded(bytes, DecodeLimits::default())
    }
    fn decode_bounded(bytes: &[u8], limits: DecodeLimits) -> Result<Self, DecodeFailure> {
        if bytes.len() > limits.bytes {
            return Err(WireError::TooLarge.into());
        }
        let root = json::read(bytes, limits).ok_or(WireError::InvalidJson)?;
        let Node::Object(mut fields) = root else {
            return Err(WireError::Field("envelope").into());
        };
        let data = fields.remove("data").unwrap_or(Node::Null);
        let source = fields.remove("source");
        let specversion = fields.remove("specversion");
        let mut envelope: Envelope = typed(Node::Object(fields), "envelope")?;
        Self::from_envelope(&mut envelope, source, specversion, data).map_err(|error| {
            let kind = envelope.kind;
            let eligible = match (&error, kind) {
                (_, Kind::Ack) => false,
                // REQ-3/4 decide compatibility failures before 1.x role semantics.
                (WireError::UnsupportedMajor { .. }, _) => true,
                (_, Kind::Read) => true,
                (_, Kind::Control) => envelope.relation.is_none(),
                _ => false,
            };
            let reply = eligible.then(|| ReplyHint {
                id: envelope.id,
                kind,
                error_number: error.ack_code(),
            });
            DecodeFailure { error, reply }
        })
    }
    fn from_envelope(
        envelope: &mut Envelope,
        source: Option<Node>,
        specversion: Option<Node>,
        data: Node,
    ) -> Result<Self, WireError> {
        let Some(Node::String(source)) = source else {
            return Err(WireError::Field("source"));
        };
        match specversion.as_ref().and_then(Node::as_str) {
            Some("1.0") => {}
            Some(_) => return Err(WireError::Protocol("specversion")),
            None => return Err(WireError::Field("specversion")),
        }
        let Node::Object(mut data) = data else {
            return Err(WireError::Field("data"));
        };
        let protocol = parse_version(data.remove("protocol"))?;
        if protocol.major != 1 {
            return Err(WireError::UnsupportedMajor {
                id: envelope.id.clone(),
                kind: envelope.kind,
            });
        }
        // An unfamiliar metering source has no defined meaning even if it has new fields
        // whose shapes differ from the current profile. Ignore the entire entry (REQ-43).
        if envelope.kind == Kind::State {
            if let Some(Node::Array(meters)) = data.get_mut("measurements") {
                meters.retain(|m| match m {
                    Node::Object(m) => m
                        .get("source")
                        .and_then(Node::as_str)
                        .is_none_or(|s| MeterSource::ALL.iter().any(|known| known.as_str() == s)),
                    _ => true,
                });
            }
        }
        let data = Node::Object(data);
        let payload = match envelope.kind {
            Kind::Control => Payload::Control(typed(data, "control")?),
            Kind::Ack => Payload::Ack(typed(data, "ack")?),
            Kind::State => Payload::State(typed(data, "state")?),
            Kind::Read => Payload::Read(typed(data, "read")?),
            Kind::LocalDeviceStatus => {
                Payload::LocalDeviceStatus(typed(data, "localDeviceStatus")?)
            }
        };
        validate_payload(&payload, envelope.relation.is_some())?;
        Ok(Self {
            id: std::mem::take(&mut envelope.id),
            source,
            relation: envelope.relation.take(),
            protocol,
            payload,
        })
    }

    /// Encodes a validated envelope under the default payload and collection budgets.
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        enforce_collection_budget(&self.payload, DecodeLimits::default().entries_per_container)?;
        self.validate()?;
        // An empty list would ask for everything on the wire.
        if let Payload::Read(Read::Only(names)) = &self.payload {
            require(!names.is_empty(), "read parameters")?;
        }
        #[derive(Serialize)]
        struct OutboundData<'a> {
            protocol: String,
            #[serde(flatten)]
            body: &'a Payload,
        }
        #[derive(Serialize)]
        struct Outbound<'a> {
            #[serde(rename = "type")]
            kind: Kind,
            id: &'a str,
            source: &'a str,
            specversion: &'static str,
            #[serde(skip_serializing_if = "Option::is_none")]
            relation: Option<&'a str>,
            data: OutboundData<'a>,
        }
        let envelope = Outbound {
            kind: self.payload.kind(),
            id: &self.id,
            source: &self.source,
            specversion: "1.0",
            relation: self.relation.as_deref(),
            data: OutboundData {
                protocol: self.protocol.to_string(),
                body: &self.payload,
            },
        };
        let mut output = BoundedOutput(Vec::new());
        serde_json::to_writer(&mut output, &envelope).map_err(|e| {
            if e.is_io() {
                WireError::TooLarge
            } else {
                WireError::Field("data")
            }
        })?;
        Ok(output.0)
    }
    pub fn validate(&self) -> Result<(), WireError> {
        if self.protocol.major != 1 {
            return Err(WireError::UnsupportedMajor {
                id: self.id.clone(),
                kind: self.payload.kind(),
            });
        }
        require(self.protocol.to_string().len() <= 256, "protocol")?;
        validate_payload(&self.payload, self.relation.is_some())
    }
}

struct BoundedOutput(Vec<u8>);
impl std::io::Write for BoundedOutput {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() > MAX_MESSAGE_BYTES - self.0.len() {
            return Err(std::io::Error::other("message limit"));
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn typed<T: DeserializeOwned>(node: Node, field: &'static str) -> Result<T, WireError> {
    T::deserialize(node).map_err(|e| {
        WireError::Field(if e.to_string() == MISPLACED_DIRECTION {
            MISPLACED_DIRECTION
        } else {
            field
        })
    })
}
fn parse_version(value: Option<Node>) -> Result<Version, WireError> {
    value
        .as_ref()
        .and_then(Node::as_str)
        .filter(|s| s.len() <= 256)
        .and_then(|s| Version::parse(s).ok())
        .ok_or(WireError::Field("protocol"))
}
