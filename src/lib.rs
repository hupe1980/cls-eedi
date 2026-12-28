//! Backend and local-device components for KEO CLS.EEDI 1.2.0.
//!
//! Decode envelopes with [`wire::Message`], apply protocol transitions in
//! [`engine`] and bind provisioned topic routes with [`transport`]. Enable
//! `mqtt` for broker I/O and `eebus` for equipment limits, failsafe values and meter snapshots.
//! Use [`metering`] to sum signed active power across provisioned devices.
//! Enable `eebus-pairing` to confirm commissioning from an authenticated SHIP session.
//!
//! A local device runs in a control box or in the smart-meter gateway. Either way,
//! [`engine::LocalDevice::evidence`] shows which power limits and failsafe settings
//! arrived, in which order, and how the equipment answered.
//!
//! `mqtt` and `eebus-pairing` need exactly one TLS crypto provider: `aws-lc-rs`
//! or `ring`. Both transports use it, and neither installs or reads the rustls
//! process default.
//!
//! ```
//! use cls_eedi::wire::{Control, Limit, Message, Power};
//!
//! // A 4,200 W consumption ceiling for one minute.
//! let control = Control::limits(Power::consumption(Limit::active(4200).lasting(60)));
//! let message = Message::new("limit-1", "operator", control);
//! assert_eq!(Message::decode(&message.encode()?)?, message);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![forbid(unsafe_code)]

#[cfg(all(
    any(feature = "mqtt", feature = "eebus-pairing"),
    not(any(feature = "aws-lc-rs", feature = "ring"))
))]
compile_error!("cls-eedi: `mqtt` and `eebus-pairing` need a TLS crypto provider: enable `aws-lc-rs` or `ring`.");
#[cfg(all(feature = "aws-lc-rs", feature = "ring"))]
compile_error!(
    "cls-eedi: `aws-lc-rs` and `ring` are both enabled. Enable exactly one TLS crypto provider."
);

/// TLS crypto provider compiled into `mqtt` and `eebus-pairing`.
///
/// ```
/// assert!(["aws-lc-rs", "ring"].contains(&cls_eedi::CRYPTO_PROVIDER));
/// ```
#[cfg(any(feature = "aws-lc-rs", feature = "ring"))]
pub const CRYPTO_PROVIDER: &str = if cfg!(feature = "aws-lc-rs") {
    "aws-lc-rs"
} else {
    "ring"
};

#[cfg(feature = "eebus")]
pub mod eebus;
pub mod engine;
pub mod metering;
pub mod transport;
pub mod wire;
