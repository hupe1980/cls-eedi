+++
title = "Interoperability and verification"
description = "Reproduce the CLS.EEDI, EEBUS, MQTT and smart-meter gateway interoperability checks, validate the KEO examples and measure the codec."
weight = 7

[extra]
seo_title = "CLS.EEDI interoperability tests"
+++

Run every command from a checkout.

| Command | What it checks | Needs |
| --- | --- | --- |
| `just check` | Lint, tests and dependency policy | Cargo, cargo-deny |
| `just broker` | MQTT over mutual TLS, broker permissions and the gateway channel | Docker, OpenSSL |
| `just peers` | Exchanges with independent Python peers | Docker, Git, uv |
| `just recovery` | Restart after a killed process | Python 3 |

[Status](../status/) lists which claim each check proves.

## Test your own equipment

Record the device firmware, route, MQTT settings, command and reply IDs and the elapsed time at readback. Remove meter identities and pairing secrets before you share a trace. The wire format is KEO 1.2.0. Experimental tariffs and schedules are not included. [KEO release](https://github.com/KEO-cls-eedi/specification/tree/1.2.0)

## Python peers

`just peers` starts a disposable broker and pinned versions of OpenEnergyTwin's backend (uMSB) and virtual device.

- uMSB sends 4,200 W and, while that write is pending, 3,100 W. The device refuses the second with error 3, and a later read returns 4,200 W.
- uMSB reports no final result for the first command over HTTP, although the device acknowledged it. Read the device before you retry. [uMSB scheduler](https://github.com/OpenEnergyTwin/simulation-umsb/blob/6de729c3e1b7a1407892d3f0de9eac4ea449730a/src/scheduler.rs)
- The virtual device applies a timed limit from the Rust backend and clears it at expiry.
- A probe asks the Rust backend for desired settings. One direction gets a reply. Both directions report `EngineError::DesiredState` and send none.

## EEBUS and gateway

```sh
cargo test --locked --manifest-path interop/eebus/Cargo.toml
scripts/check-mqtt.sh --with-smgw
```

The first command writes limits and failsafe values to EEBUS software peers and compares the [evidence](../evidence/) of both control paths. The second creates its own CA, checks that a broker from a foreign CA and a client without a certificate are refused, and carries MQTT through a simulated smart-meter gateway.

The MQTT session starts clean and uses QoS 1 and Retain As Published, so a device recognizes a retained command. [MQTT 5 standard](https://docs.oasis-open.org/mqtt/mqtt/v5.0/os/mqtt-v5.0-os.html)

## Measure the codec

`cargo bench --bench codec` decodes a state with 1, 32 and 128 meters and prints the median and 99th percentile of 2,000 calls each. The decoder admits 256 KiB, 32 levels of nesting and 256 entries per container. `Message::decode_with` sets lower limits.

## Check the KEO examples

The script validates the published examples against the JSON Schema and the Rust codec. It needs Git and uv.

```sh
git clone --depth 1 --branch 1.2.0 https://github.com/KEO-cls-eedi/specification.git /tmp/keo-cls-eedi-1.2.0
uv run --script scripts/check-reference.py /tmp/keo-cls-eedi-1.2.0
```
