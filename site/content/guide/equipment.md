+++
title = "Equipment and commissioning"
description = "Control EEBUS heat pumps, wallboxes and inverters from Rust: write LPC and LPP limits and failsafe values, and confirm SHIP pairings."
weight = 4

[extra]
seo_title = "EEBUS LPC and LPP power limits in Rust"
+++

## Connect the local device to EEBUS equipment

SHIP provides the authenticated connection to the appliance. SPINE carries the EEBUS commands and measurements over that connection. A Subject Key Identifier (SKI) identifies a peer when provisioning trust.

Enable the `eebus` Cargo feature on `cls-eedi`. Enable `mqtt` separately when this process also serves CLS.EEDI over a broker. The adapter operates on a provisioned SPINE session. The host application owns authenticated SHIP transport, feature discovery, binding, heartbeat delivery and persistence.

`PowerAdapter` writes one limit or failsafe value and records the equipment's answer:

1. Establish the binding, and process and drain earlier session events.
2. Read two lists in full from the server feature and leave both reply events in the engine. For a limit these are the `LoadControl` descriptions and values. For a failsafe value they are the `DeviceConfiguration` descriptions and values.
3. Store a checkpoint. Then build the adapter with `PowerAdapter::new` and call `dispatch(request_id, clock)` with a fresh clock sample. The remaining duration goes to the equipment.
4. Send what `poll_transmit()` returns at once. The equipment counts the duration from receipt.
5. Pass the session's answers to `handle_datagram`. A `Completion` holds the equipment's result and the CLS.EEDI acknowledgement. Take the engine back with `into_engine()`, store a checkpoint and publish the acknowledgement.

If the connection fails or `deadline()` passes before the answer, drop the adapter. The operation stays pending, because a missing answer does not say whether the device applied the write. [Settle it](../recovery/) before you send another.

The adapter needs one writable target in watts for the direction. If it finds none or several, it returns an error and the dispatch stays available. Equipment that takes no partial writes gets its full list back with one entry changed.

### Signs

KEO sends every value as a nonnegative number of watts. EEBUS LPP 1.0.0 §2.8.1 counts production negative, so a 1,500 W production limit is −1,500 W in the write. The production failsafe stays positive. The adapter does this for you. [EEBUS specifications](https://www.eebus.org/specifications/)

### Failsafe values

Equipment falls back to its failsafe value when the EEBUS heartbeat stops. It accepts a new value only after a heartbeat and a limit write in the same session (EEBUS implementation guide §2.11). Otherwise it refuses, and the backend gets error 3. Write a limit first. CLS.EEDI cannot set the failsafe duration, and the adapter leaves it unchanged.

Run the exchange against software peers:

```sh
cargo test --locked --manifest-path interop/eebus/Cargo.toml --test limitation
```

## Check commissioning status

A trust readback can contain the SHIP pairing secret. The summary mode prints only a timestamp and three counts. For a saved capture, use `cls-eedi trust-summary`.

```sh
cargo run --quiet --locked --features mqtt,aws-lc-rs --example mqtt_read -- \
  1883 clseedi/to-localdevice/demo clseedi/from-localdevice/demo --trust-summary
```

| Field | What one entry means |
| --- | --- |
| `directSki` | The device reports a directly trusted SKI, including an SKI derived from an installed certificate. |
| `pairingPending` | The device retains the original pairing information and has yet to report the peer SKI. |
| `pairingEstablished` | The pairing-service entry includes the peer SKI after establishment. |

With `trust: null` the state had no trust field. Three zeros mean an empty list. Counts are entries, and one peer can have several. The summary works for the local device only and cannot be combined with `--ship` or `--field`. [KEO 1.2.0 trust readback](https://github.com/KEO-cls-eedi/specification/blob/1.2.0/doc/clseedi.md#trust-statetrust)

## Replace the trust list

A request replaces the whole list. A rejected one keeps the old list.

- **With certificates:** install each one in the equipment's trust store, then complete with `Outcome::Trusted` and one `InstalledCertificate` per certificate, with the submitted DER hex and the observed SKI.
- **Only SKIs and pairing entries:** complete with `Outcome::Accepted` when the equipment accepted them.

Call `initialize_trust` once to fill a new local inventory from verified equipment state.

## Confirm a SHIP pairing

1. Enable `eebus-pairing` with `aws-lc-rs` or `ring`.
2. Keep `LocalDevice::trust_revision()` when you start pairing.
3. After the SHIP handshake and access-methods exchange, call `eebus::confirm_pairing(&mut device, revision, &connection)`. It compares the peer's SHIP ID and TLS certificate fingerprint with the accepted entry and records the SKI of that connection.
4. On `true`, store a checkpoint before you publish the trust readback. `false` means it was confirmed before.

A signed discovery announcement alone is not enough, and a peer without a SHIP ID stays pending. A superseded revision changes nothing. With your own SHIP stack, pass the verified identity to `LocalDevice::pairing_established`.

```sh
cargo test --locked --manifest-path interop/eebus/Cargo.toml --test pairing
```
