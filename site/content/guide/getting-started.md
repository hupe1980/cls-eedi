+++
title = "Getting started"
description = "Install the CLS.EEDI library for Rust, validate a JSON message and follow a timed § 14a power limit from the grid backend to simulated equipment."
weight = 1

[extra]
seo_title = "Get started with CLS.EEDI in Rust"
+++

CLS.EEDI carries JSON messages between a grid backend and a local device at the grid connection point. The backend sends a control. The local device asks the equipment to apply it and acknowledges the outcome. A state read reports what the device observes. A live deployment uses MQTT and synchronized clocks; the examples here run in memory. [KEO protocol overview](https://github.com/KEO-cls-eedi/specification/blob/1.2.0/doc/clseedi.md)

Add the library to a Rust project with `cargo add cls-eedi`. To run the examples below, clone the repository:

```sh
git clone https://github.com/hupe1980/cls-eedi.git
cd cls-eedi
```

## Validate a message

The CLI reads one JSON message from standard input. It exits with status 1 for an invalid message and 2 for wrong usage.

```sh
cargo run --quiet --bin cls-eedi -- check < examples/read.json
```

It prints `valid read (CLS.EEDI 1.2.0)`.

## Build a control

```rust
use cls_eedi::wire::{Control, Limit, Message, Power};

let control = Control::limits(Power::consumption(Limit::active(4200).lasting(60)));
let bytes = Message::new("limit-1", "operator", control).encode()?;
```

The library flattens `limits.power.active.consumption` to `limits.consumption`. Hand-written JSON must keep the full nesting: decoding rejects a direction at any other level. A standalone control carries one property with one direction.

Give every limit a duration with `lasting`. The device removes it when the time is up, even if the connection is gone or the next command never arrives. The duration counts from the arrival of the command.

## Follow a power limit

```sh
cargo run --example roundtrip
```

The simulated device accepts 4,200 W for 60 seconds, and the example prints the [evidence record](../evidence/). At second 10, a duplicate delivery gets the same acknowledgement and a read reports 50 seconds left.

In a real integration, authorize the target before you pass a control to the engine, and report the outcome only when the equipment answered. Next, [connect a broker](../mqtt/) or [EEBUS equipment](../equipment/).
