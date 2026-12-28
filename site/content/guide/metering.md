+++
title = "State and metering"
description = "Read CLS.EEDI state in Rust: interpret selective replies, inspect signed smart-meter readings and sum the controllable power of a fleet."
weight = 3

[extra]
seo_title = "Read smart meters over CLS.EEDI"
+++

## How is state updated?

- A full reply replaces everything known about the target.
- A selective reply clears only the requested fields that the peer left out. Keep the target and field selection of the read until its response arrives.
- An unsolicited measurement update replaces the readings of each reported source.

Timestamps are compared per property and meter, so a delayed reading of one meter can still update it after another meter reported. A full inventory keeps a delayed report from bringing back a removed meter.

`Backend::meter_observed_at(id)` and `Backend::property_observed_at(property)` return the device time to show next to a value. If a read collides with an observation from the same second and returns a stale result, read again.

## Inspect a meter read

Try the bundled capture from a checkout:

```sh
cargo run --quiet --locked -- meters < examples/meters.json
```

For a running local device, pipe the correlated state into the CLI:

```sh
cargo build --locked --bin cls-eedi
cargo run --quiet --locked --features mqtt,aws-lc-rs --example mqtt_read -- \
  1883 clseedi/to-localdevice/demo clseedi/from-localdevice/demo --field measurements \
  | target/debug/cls-eedi meters
```

The JSON output holds the state timestamp in Unix seconds, the meter count and one row per reading with meter, source, property path and unit. Values are signed decimal strings that keep every digit. Do not convert them to floating point.

| `meterCount` | Meaning |
| --- | --- |
| `null` | The state had no measurements field. |
| `0` | The device reported an empty inventory. |
| More than 0, but no rows | The meters are known, their readings are unavailable. |

For an unsolicited update, the count covers that message only. The backend engine keeps the whole inventory. [KEO measurement semantics](https://github.com/KEO-cls-eedi/specification/blob/1.2.0/doc/clseedi.md#measurements-statemeasurements)

## Read an EEBUS meter

MGCP (Monitoring of Grid Connection Point) measures the site boundary. MPC (Monitoring of Power Consumption) measures one appliance or branch behind it. Never add the two: the same load would count twice.

`eebus::meter_snapshot` needs four complete replies from one authenticated session: measurement descriptions, electrical connection descriptions, connection parameter descriptions and measurement values. Match each reply to the peer, feature and request counter. Read all four again after a catalogue change or a partial notification.

The adapter accepts one electrical connection and at most 1,024 rows per list. Exported power and produced energy are negative. [EEBUS specifications](https://www.eebus.org/specifications/)

## Sum the controllable power of a fleet

Pass the configured member IDs and each member's current active power to `metering::controllable_total_power`. It takes up to 256 members, which must not share a branch. If one reading is stale or missing, there is no total until every member reports again. You choose how old a reading may be.

Keep the grid connection point as a meter of its own. SPINE measurement IDs are unique only within one peer.

```sh
cargo run --quiet --locked --example fleet_power | cargo run --quiet --locked -- meters
cargo run --quiet --locked --example fleet_power -- --missing | cargo run --quiet --locked -- meters
cargo test --locked --manifest-path interop/eebus/Cargo.toml --test metering
```

The example reports 1,425.25 W with both loads and no reading when one is missing. The test does the same with an EEBUS grid meter and two heat pumps.
