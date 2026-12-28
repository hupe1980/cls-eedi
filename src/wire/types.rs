//! Typed envelope discriminants, commands and state.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    #[serde(rename = "de.keo-connectivity.clseedi.control")]
    Control,
    #[serde(rename = "de.keo-connectivity.clseedi.state")]
    State,
    #[serde(rename = "de.keo-connectivity.clseedi.read")]
    Read,
    #[serde(rename = "de.keo-connectivity.clseedi.ack")]
    Ack,
    #[serde(rename = "de.keo-connectivity.clseedi.localDeviceStatus")]
    LocalDeviceStatus,
}

macro_rules! names {
    ($(#[$doc:meta])* $name:ident { $($(#[$item:meta])* $variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub enum $name {
            $($(#[$item])* #[serde(rename = $text)] $variant,)+
        }
        impl $name {
            /// Every value, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];
            /// The name on the wire.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.pad(self.as_str())
            }
        }
    };
}
names! {
    /// A property of the device state that a read can select.
    Property {
        Limits = "limits",
        Failsafes = "failsafes",
        Trust = "trust",
        Notify = "notify",
        Measurements = "measurements",
        SupportedEebusUseCases = "supportedEebusUseCases",
    }
}
names! {
    /// An EEBUS use case that the local device can serve.
    UseCase {
        /// Limitation of power consumption: consumption limits and failsafes.
        Lpc = "lpc",
        /// Limitation of power production: production limits and failsafes.
        Lpp = "lpp",
        /// Monitoring of the grid connection point.
        Mgcp = "mgcp",
        /// Monitoring of power consumption.
        Mpc = "mpc",
    }
}
names! {
    /// Where a meter reading was taken.
    MeterSource {
        /// The grid connection point.
        Gcp = "gcp",
        /// All controllable devices together.
        Controllable = "controllable",
    }
}

/// Read a list of names and drop those this version does not know.
fn known<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<Vec<T>>, D::Error> {
    use serde::de::{value::Error, IntoDeserializer};
    let names = Vec::<String>::deserialize(deserializer)?;
    Ok(Some(
        names
            .into_iter()
            .filter_map(|name| {
                T::deserialize(IntoDeserializer::<Error>::into_deserializer(name)).ok()
            })
            .collect(),
    ))
}

pub(super) fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// Active power in watts and optional lifetime from receipt in seconds.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Limit {
    pub value: i64,
    pub active: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub duration: Option<u32>,
}
impl Limit {
    /// An applied ceiling in watts, without an expiry.
    #[must_use]
    pub const fn active(watts: i64) -> Self {
        Self {
            value: watts,
            active: true,
            duration: None,
        }
    }
    /// A released ceiling. Some peers expect zero watts here.
    #[must_use]
    pub const fn inactive(watts: i64) -> Self {
        Self {
            value: watts,
            active: false,
            duration: None,
        }
    }
    /// Expires `seconds` after receipt. Controls reject zero.
    #[must_use]
    pub const fn lasting(mut self, seconds: u32) -> Self {
        self.duration = Some(seconds);
        self
    }
}

/// Directions within an active-power property.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase", bound(deserialize = "T: Deserialize<'de>"))]
pub struct Power<T> {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub consumption: Option<T>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub production: Option<T>,
}
impl<T> Power<T> {
    #[must_use]
    pub const fn consumption(value: T) -> Self {
        Self {
            consumption: Some(value),
            production: None,
        }
    }
    #[must_use]
    pub const fn production(value: T) -> Self {
        Self {
            consumption: None,
            production: Some(value),
        }
    }
}

/// SHIP pairing material. Debug output is redacted.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Pairing {
    pub for_id: String,
    pub for_par: String,
    pub secret: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub ski: Option<String>,
}
impl fmt::Debug for Pairing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Pairing { [redacted] }")
    }
}

/// One trust credential or pairing operation.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TrustEntry {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub ski: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub certificate: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub ship_pairing_service: Option<Pairing>,
}
impl fmt::Debug for TrustEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TrustEntry { [redacted] }")
    }
}

/// An empty object cancels notifications. A configuration supplies all three fields.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Notify {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub interval: Option<u32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub end_time: Option<i64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "known"
    )]
    pub source: Option<Vec<MeterSource>>,
}

impl Notify {
    /// Send the readings of `sources` every `interval` seconds until `end_time`, in Unix
    /// seconds. Controls reject an interval of zero.
    #[must_use]
    pub fn every(interval: u32, end_time: i64, sources: Vec<MeterSource>) -> Self {
        Self {
            interval: Some(interval),
            end_time: Some(end_time),
            source: Some(sources),
        }
    }
    /// Stop notifications.
    #[must_use]
    pub fn off() -> Self {
        Self::default()
    }
}

/// Exact meter value equal to `number × 10^scale`. The wire property supplies its unit.
///
/// Display uses fixed-point decimal when the signed result fits 32 ASCII characters,
/// preserving fractional trailing zeros. Larger results use the original integer
/// coefficient followed by `e` and the original scale. Zero displays as `0`.
/// Formatting never rounds the measurement. [KEO scaled-number definition](https://github.com/KEO-cls-eedi/specification/blob/1.2.0/schemas/definitions.schema.json)
///
/// ```
/// use cls_eedi::wire::ScaledNumber;
///
/// assert_eq!(ScaledNumber { number: 23050, scale: -2 }.to_string(), "230.50");
/// assert_eq!(ScaledNumber { number: -1, scale: i16::MIN }.to_string(), "-1e-32768");
/// ```
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScaledNumber {
    pub number: i64,
    pub scale: i16,
}

impl fmt::Display for ScaledNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const MAX_DECIMAL_LEN: usize = 32;
        if self.number == 0 || self.scale == 0 {
            return fmt::Display::fmt(&self.number, f);
        }

        let mut digits = self.number.unsigned_abs().to_string();
        let places = usize::from(self.scale.unsigned_abs());
        // A fractional value needs a decimal point and at least one integer digit.
        let magnitude_len = if self.scale < 0 {
            digits.len().max(places + 1) + 1
        } else {
            digits.len() + places
        };
        let sign_len = usize::from(self.number < 0 || f.sign_plus());
        if magnitude_len + sign_len > MAX_DECIMAL_LEN {
            use fmt::Write as _;
            write!(digits, "e{}", self.scale)?;
        } else if self.scale >= 0 {
            digits.extend(std::iter::repeat_n('0', places));
        } else if digits.len() > places {
            digits.insert(digits.len() - places, '.');
        } else {
            digits = format!("0.{digits:0>places$}");
        }
        f.pad_integral(self.number >= 0, "", &digits)
    }
}

/// A meter reading in the unit defined by its wire property.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Measurement {
    pub value: ScaledNumber,
}

/// Per-phase readings.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Phases {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub a: Option<Measurement>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub b: Option<Measurement>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub c: Option<Measurement>,
}

/// Phase-to-neutral voltages.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Voltages {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    #[serde(rename = "a-n")]
    pub a_n: Option<Measurement>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    #[serde(rename = "b-n")]
    pub b_n: Option<Measurement>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    #[serde(rename = "c-n")]
    pub c_n: Option<Measurement>,
}

/// Consumed and produced energy readings.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Energy {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub consumed: Option<Measurement>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub produced: Option<Measurement>,
}

/// Total or per-phase power.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct MeterPower {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub total: Option<Measurement>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub phases: Option<Phases>,
}

/// Latest measurements for one source.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Meter {
    pub id: String,
    pub source: MeterSource,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub id_type: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub frequency: Option<Measurement>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub energy: Option<Energy>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub current: Option<Phases>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub voltage: Option<Voltages>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub power: Option<MeterPower>,
}

impl Meter {
    /// A meter without readings.
    #[must_use]
    pub fn new(id: impl Into<String>, source: MeterSource) -> Self {
        Self {
            id: id.into(),
            source,
            id_type: None,
            frequency: None,
            energy: None,
            current: None,
            voltage: None,
            power: None,
        }
    }
}

/// Backend desired settings. A standalone control carries exactly one property and,
/// for `limits` and `failsafes`, exactly one direction.
///
/// On the wire both power properties nest as `power.active.{consumption,production}`.
/// The library flattens that to [`Power`]. KEO 1.2.0 would ignore a direction at any other
/// level, so a limit would read as no limit. The library rejects it.
///
/// ```
/// use cls_eedi::wire::{Control, Limit, Message, Payload, Power, WireError};
///
/// let control = Control::limits(Power::consumption(Limit::active(4200).lasting(60)));
/// let json = r#"{"type":"de.keo-connectivity.clseedi.control","id":"limit-1",
///   "source":"operator","specversion":"1.0","data":{"protocol":"1.2.0",
///   "limits":{"power":{"active":{"consumption":{"value":4200,"active":true,"duration":60}}}}}}"#;
/// assert_eq!(Message::decode(json.as_bytes())?.payload, Payload::Control(control));
///
/// let misplaced = json.replace(r#"{"power":{"active":{"consumption""#, r#"{"consumption""#)
///     .replace("}}}}}}", "}}}}");
/// assert_eq!(
///     Message::decode(misplaced.as_bytes()),
///     Err(WireError::Field("direction outside power.active"))
/// );
/// # Ok::<(), cls_eedi::wire::WireError>(())
/// ```
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Control {
    #[serde(
        default,
        with = "power_property",
        skip_serializing_if = "Option::is_none"
    )]
    pub limits: Option<Power<Limit>>,
    #[serde(
        default,
        with = "power_property",
        skip_serializing_if = "Option::is_none"
    )]
    pub failsafes: Option<Power<i64>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub trust: Option<Vec<TrustEntry>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub notify: Option<Notify>,
}
impl Control {
    /// A standalone limit control. Pass a single direction.
    #[must_use]
    pub fn limits(limits: Power<Limit>) -> Self {
        Self {
            limits: Some(limits),
            ..Self::default()
        }
    }
    /// A standalone failsafe control in watts. Pass a single direction.
    #[must_use]
    pub fn failsafes(failsafes: Power<i64>) -> Self {
        Self {
            failsafes: Some(failsafes),
            ..Self::default()
        }
    }
    /// A standalone replacement of the whole trust list.
    #[must_use]
    pub fn trust(trust: Vec<TrustEntry>) -> Self {
        Self {
            trust: Some(trust),
            ..Self::default()
        }
    }
    /// A standalone change of the notification schedule.
    #[must_use]
    pub fn notify(notify: Notify) -> Self {
        Self {
            notify: Some(notify),
            ..Self::default()
        }
    }
}

/// Local device snapshot, selective reply or unsolicited update. `limits` and `failsafes`
/// use the same `power.active` nesting as [`Control`].
///
/// ```
/// use cls_eedi::wire::{Message, Payload};
///
/// let json = r#"{"type":"de.keo-connectivity.clseedi.state","id":"state-1",
///   "source":"meter-room","specversion":"1.0","data":{"protocol":"1.2.0",
///   "timestamp":1800000000,"failsafes":{"power":{"active":{"production":1500}}}}}"#;
/// let Payload::State(state) = Message::decode(json.as_bytes())?.payload else {
///     unreachable!()
/// };
/// assert_eq!(state.failsafes.and_then(|f| f.production), Some(1500));
/// # Ok::<(), cls_eedi::wire::WireError>(())
/// ```
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub timestamp: i64,
    #[serde(
        default,
        with = "power_property",
        skip_serializing_if = "Option::is_none"
    )]
    pub limits: Option<Power<Limit>>,
    #[serde(
        default,
        with = "power_property",
        skip_serializing_if = "Option::is_none"
    )]
    pub failsafes: Option<Power<i64>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub trust: Option<Vec<TrustEntry>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub notify: Option<Notify>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub measurements: Option<Vec<Meter>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "known"
    )]
    pub supported_eebus_use_cases: Option<Vec<UseCase>>,
}

/// The state properties a read asks for.
///
/// ```
/// use cls_eedi::wire::{Message, Payload, Property, Read};
///
/// let read = Message::new("read-1", "operator", Read::only([Property::Limits]));
/// assert_eq!(Message::decode(&read.encode()?)?, read);
/// // Encoding refuses an empty selection, because it would ask for everything on the wire.
/// assert!(Message::new("read-2", "operator", Read::only([])).encode().is_err());
/// # Ok::<(), cls_eedi::wire::WireError>(())
/// ```
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum Read {
    /// Every property.
    #[default]
    All,
    /// These properties. Empty after decoding a read that names only unknown ones.
    Only(Vec<Property>),
}
impl Read {
    /// Ask for the given properties.
    pub fn only(properties: impl IntoIterator<Item = Property>) -> Self {
        Self::Only(properties.into_iter().collect())
    }
    /// Whether the read covers `property`.
    pub fn selects(&self, property: Property) -> bool {
        match self {
            Self::All => true,
            Self::Only(selected) => selected.contains(&property),
        }
    }
}
#[derive(Serialize, Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
struct ReadData<T> {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    parameters: Option<T>,
}
impl Serialize for Read {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let parameters = match self {
            Self::All => None,
            Self::Only(selected) => Some(selected),
        };
        ReadData { parameters }.serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for Read {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let data = ReadData::<Vec<String>>::deserialize(deserializer)?;
        Ok(match data.parameters {
            Some(names) if !names.is_empty() => Self::only(
                Property::ALL
                    .iter()
                    .copied()
                    .filter(|p| names.iter().any(|name| name == p.as_str())),
            ),
            _ => Self::All,
        })
    }
}

/// Application outcome. Code zero indicates success.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Ack {
    pub error_number: u64,
}

/// Online publication or offline last will.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub connected: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub timestamp: Option<i64>,
}

pub(super) const MISPLACED_DIRECTION: &str = "direction outside power.active";

mod power_property {
    use super::*;
    use serde::de::{Error as _, IgnoredAny};

    // `consumption`/`production` outside `power.active` would otherwise be ignored as
    // unknown members and read as no direction. Both levels record them to refuse them.
    #[derive(Serialize, Deserialize)]
    #[serde(bound(deserialize = "T: Deserialize<'de>"))]
    struct Property<T> {
        #[serde(default, deserialize_with = "present")]
        power: Option<Active<T>>,
        #[serde(default, skip_serializing, deserialize_with = "present")]
        consumption: Option<IgnoredAny>,
        #[serde(default, skip_serializing, deserialize_with = "present")]
        production: Option<IgnoredAny>,
    }
    #[derive(Serialize, Deserialize)]
    #[serde(bound(deserialize = "T: Deserialize<'de>"))]
    struct Active<T> {
        #[serde(default, deserialize_with = "present")]
        active: Option<T>,
        #[serde(default, skip_serializing, deserialize_with = "present")]
        consumption: Option<IgnoredAny>,
        #[serde(default, skip_serializing, deserialize_with = "present")]
        production: Option<IgnoredAny>,
    }

    pub fn serialize<T: Serialize, S: Serializer>(
        directions: &Option<Power<T>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        directions
            .as_ref()
            .map(|active| Property {
                power: Some(Active {
                    active: Some(active),
                    consumption: None,
                    production: None,
                }),
                consumption: None,
                production: None,
            })
            .serialize(serializer)
    }
    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Power<T>>, D::Error> {
        let property = Property::<Power<T>>::deserialize(deserializer)?;
        let misplaced = |c: &Option<IgnoredAny>, p: &Option<IgnoredAny>| c.is_some() || p.is_some();
        if misplaced(&property.consumption, &property.production)
            || property
                .power
                .as_ref()
                .is_some_and(|p| misplaced(&p.consumption, &p.production))
        {
            return Err(D::Error::custom(MISPLACED_DIRECTION));
        }
        Ok(Some(
            property
                .power
                .and_then(|power| power.active)
                .unwrap_or(Power {
                    consumption: None,
                    production: None,
                }),
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Payload {
    Control(Control),
    State(State),
    Read(Read),
    Ack(Ack),
    LocalDeviceStatus(Status),
}
impl Payload {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Control(_) => Kind::Control,
            Self::State(_) => Kind::State,
            Self::Read(_) => Kind::Read,
            Self::Ack(_) => Kind::Ack,
            Self::LocalDeviceStatus(_) => Kind::LocalDeviceStatus,
        }
    }
}
macro_rules! payload_from {
    ($($ty:ident => $variant:ident),*) => {$(
        impl From<$ty> for Payload {
            fn from(value: $ty) -> Self {
                Self::$variant(value)
            }
        }
    )*};
}
payload_from!(Control => Control, State => State, Read => Read, Ack => Ack, Status => LocalDeviceStatus);
