# cls-eedi

KEO CLS.EEDI 1.2.0 for Rust. A grid backend sends a power limit, such as one under § 14a EnWG, or a state read to a local device. The local device runs in a control box or in the smart-meter gateway, applies the limit to EEBUS or other equipment and reports the outcome. The library implements both roles and includes a CLI for inspecting captured messages.

[Documentation](https://hupe1980.github.io/cls-eedi/) · [API](https://docs.rs/cls-eedi) · [Status](https://hupe1980.github.io/cls-eedi/guide/status/)

## Install

Add the library with `cargo add cls-eedi`. It needs Rust 1.88, or 1.89 with `mqtt`. `mqtt` and `eebus-pairing` also need exactly one TLS crypto provider, `aws-lc-rs` or `ring`: `cargo add cls-eedi -F mqtt,ring`. Install the CLI with `cargo install --locked cls-eedi` or `brew install hupe1980/tap/cls-eedi`.

## Run a local exchange

From the repository root:

```sh
cargo run --locked --example roundtrip
cargo run --quiet --locked -- check < examples/read.json
cargo run --quiet --locked -- meters < examples/meters.json
```

The first command applies a 4,200 W consumption ceiling for one minute. It prints the evidence record. A duplicate delivery reuses the acknowledgement. Ten seconds later, the backend reads 50 seconds remaining. The other commands validate a selective read and display the sample’s signed meter readings. [Getting started](https://hupe1980.github.io/cls-eedi/guide/getting-started/)

## Send a limit

```rust
use cls_eedi::wire::{Control, Limit, Message, Power};

let control = Control::limits(Power::consumption(Limit::active(4200).lasting(60)));
let bytes = Message::new("limit-1", "operator", control).encode()?;
```

On the wire, the limit nests as `limits.power.active.consumption`. Decoding rejects a direction at any other level instead of reading it as no limit.

## Prove that it arrived

```rust
let route = "site-7/heat-pump";
let device = LocalDevice::new(ControlPath::Gateway, route, "gateway", true, 64);
// After the exchange:
let evidence = device.evidence_for("limit-1");
```

The record holds the limit, its arrival, dispatch and completion times and the equipment's answer. Consecutive numbers show which limit held and whether a record is missing. The shape is the same for a control box and a gateway, and records survive a restart. [Delivery evidence](https://hupe1980.github.io/cls-eedi/guide/evidence/)

## Choose an integration

| Need | Use |
| --- | --- |
| Decode messages or implement a backend or local device | The default build provides typed envelopes, per-target state machines and exact fleet power aggregation. |
| Exchange messages through a broker | Enable `mqtt` for MQTT 5. Provision device identities and directional topic permissions. |
| Connect EEBUS equipment | Enable `eebus` for power limits and meter snapshots. The host supplies the authenticated SHIP connection and checks measurement freshness. |
| Confirm a SHIP pairing | Enable `eebus-pairing` and pass the open equipment connection to `confirm_pairing` after the peer advertises its SHIP ID. |
| Resume after a restart | Persist checkpoints before equipment dispatch and acknowledgement. Reconcile an uncertain operation against equipment before retrying. |

The MQTT transport and EEBUS adapter can be enabled independently. Choose the provider the rest of your build already uses; both transports share it, and `cls_eedi::CRYPTO_PROVIDER` names it at runtime. Equipment acceptance, MQTT delivery and observed state are distinct events. [Routing](https://hupe1980.github.io/cls-eedi/guide/mqtt/) · [Equipment](https://hupe1980.github.io/cls-eedi/guide/equipment/) · [Metering](https://hupe1980.github.io/cls-eedi/guide/metering/) · [Recovery](https://hupe1980.github.io/cls-eedi/guide/recovery/)

## Status

Proven with software peers: the KEO reference messages, EEBUS limits through both control paths, MQTT over mutual TLS through a simulated gateway, and recovery after a killed process. Not proven: real gateways, control boxes and equipment, and any certification. [What is proven, and how](https://hupe1980.github.io/cls-eedi/guide/status/)

Report vulnerabilities through the [security policy](SECURITY.md).

## Development

Run `just check` for lint, tests and the dependency policy, `just broker` for Docker-backed gateway tests, or `just serve` to preview the guides and Rust API reference. [Verification guide](https://hupe1980.github.io/cls-eedi/guide/verification/)

Licensed under MIT or Apache-2.0 at your option.
