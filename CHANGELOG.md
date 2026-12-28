# Changelog

## 0.7.0

Breaking: evidence shows a corrected clock.

- `Evidence::received`, `dispatched` and `completed` replace `received_at`, `dispatched_at` and `completed_at`. Each is a `Stamp` with the wall time, a steady tick and the number of the run. JSON records of 0.6 are refused.
- `LocalDevice::stamp` returns the present moment to export with the records. `Stamp::on_clock_of` converts an earlier time to that clock, which reveals a step and gives the true time.
- `Clock::since` samples both clocks in one call.
- Device and backend checkpoints use new formats. Settle pending operations before you upgrade; 0.6 checkpoints are refused.

## 0.6.0

Breaking: a device never jams, the MQTT session is asynchronous and late commands are dropped.

Upgrade for security: `eebus` before 0.20 accepts a peer that claims another peer's SKI. Uses `eebus` 0.22.

- **Device.** A full memory drops the oldest answered control instead of refusing new ones. Steps of the wall clock no longer stop a device or backend, or prevent a restore.
- `LocalDevice::retry` releases one more dispatch after you found that the equipment did not apply a control.
- `LocalDevice::new` takes `(path, route, source)`. Set the rest with `subsequent`, `with_capacity` and `with_replay_window`. `Backend::new` takes `(route, source)`.
- `BackendEvent::Acknowledged` is now `Accepted` or `Refused`.
- **MQTT.** `Session::next` is `async` and cancel-safe and replaces `poll`. `disconnect` is `async`.
- The session ends within 30 seconds when packets are held back, drops commands that may be older, and refuses a broker that weakens the keep-alive. Backend messages expire after 60 seconds.
- Refused publications are `SessionEvent::Rejected`. Every `Error` from the session means that the connection is gone; `publish` has its own `PublishError`.
- `SessionEvent::Undelivered` names the message and target that the broker did not deliver.
- **EEBUS.** `PowerAdapter` replaces `LimitAdapter`. It also writes failsafe values, and serves equipment that takes no partial writes.
- **Types.** `Property`, `UseCase` and `MeterSource` replace strings. `Read` is `All` or `Only`. A read of unknown properties returns nothing.
- Decoding takes about a third of the time.
- All features need Rust 1.88.
- Checkpoints use a new format. Settle pending operations before you upgrade; 0.5 checkpoints are refused.

## 0.5.0

Breaking: evidence is numbered and covers failsafe settings.

- `Evidence::sequence` numbers the records of a device from 1 without gaps. It orders limits accepted within one second and shows a missing record. `LocalDevice::evidence` returns records in this order.
- Controls with a failsafe setting leave a record in `Evidence::failsafes`. `Evidence::limits` is now optional.
- `Evidence` is `#[non_exhaustive]`. JSON records without `sequence` are refused.
- Device checkpoints use a new format. Settle pending operations before you upgrade; 0.4 checkpoints are refused.

## 0.4.0

Breaking: name the control path, get delivery evidence.

- `LocalDevice::new` takes a `ControlPath` first: `ControlBox` or `Gateway`.
- `LocalDevice::evidence` and `evidence_for` return one `Evidence` record per admitted power limit, with the same shape on both paths.
- Device checkpoints use a new format. Settle pending operations before you upgrade; 0.3 checkpoints are refused.
- Requires `serde_json` 1.0.157, which fixes RUSTSEC-2026-0649, RUSTSEC-2026-0650 and RUSTSEC-2026-0659. Uses `eebus` 0.19 and `rumqttc-v5-next` 0.35.
- Releases carry a CycloneDX bill of materials.

## 0.3.0

Breaking: choose the TLS crypto provider.

- New features `aws-lc-rs` and `ring`. `mqtt` and `eebus-pairing` need exactly one and no longer enable AWS-LC themselves. The build fails with no provider or with both.
- Both transports use the selected provider and never install or read the rustls process default.
- `CRYPTO_PROVIDER` names the compiled provider.
- `--all-features` no longer builds. Name the features, for example `--features mqtt,eebus-pairing,ring`.

## 0.2.0

Breaking changes for consumers embedding the crate.

- cls-eedi no longer enables `serde_json/arbitrary_precision`, so other crates in your build keep their own JSON number handling. Exact integer decoding is unchanged.
- Decoding rejects `consumption` or `production` outside `power.active` in `limits` and `failsafes` with schema code 1. Previously such a direction was read as no limit.
- `Message::new` accepts any payload type directly. New constructors: `Control::limits`, `Control::failsafes`, `Power::consumption`, `Power::production`, `Limit::active`, `Limit::inactive` and `Limit::lasting`.
- Requires Rust 1.88, or 1.89 with `mqtt`. Uses `sha2` 0.11 and `eebus` 0.16.

## 0.1.0

First implementation release for KEO CLS.EEDI 1.2.0.

- Encode and validate protocol messages, track per-device controls and recover pending operations after a restart.
- Read signed meter values and aggregate active power across a provisioned group.
- Connect MQTT 5 brokers and EEBUS equipment through optional features, including SHIP pairing confirmation.
- Inspect captured messages, meter readings and commissioning status with the `cls-eedi` CLI.

## 0.0.1

Reserved the crate name.
