+++
title = "MQTT and routing"
description = "Run the asynchronous MQTT 5 session, bound how late a power limit can arrive, provision topics per device and enforce broker permissions."
weight = 2

[extra]
seo_title = "CLS.EEDI over MQTT 5: routing and late commands"
+++

## Configure MQTT

Provision a pair of directional base topics for each local device. Bind identities to those topics in the broker ACLs and give the client the broker's trust anchors. Subsequent devices use an escaped SHIP ID as the final topic level.

Enable `mqtt` with one TLS crypto provider, `aws-lc-rs` or `ring`. Pick the one the rest of the binary uses. The client leaves the rustls process default untouched. rustls deprecates its `ring` provider because it lacks post-quantum key exchange, so prefer `aws-lc-rs` unless your build needs `ring`.

## Run the session

`Session::next` waits for the next event in a tokio runtime. Call it in a loop, for example as a branch of `tokio::select!`. Dropping the wait loses nothing, not even a connection attempt. This matters on a gateway channel that accepts only one TCP connection.

```rust
loop {
    match session.next().await {
        Ok(SessionEvent::Ready) => session.publish(&Target::Local, &read)?,
        Ok(SessionEvent::Message { target, message }) => handle(target, *message),
        Ok(SessionEvent::Undelivered { message_id, reason, .. }) => retry(message_id, reason),
        Ok(other) => log(other),
        Err(error) => {
            log(error);
            tokio::time::sleep(BACKOFF).await;
            session.reconnect()?;
        }
    }
}
```

| Result | Meaning |
| --- | --- |
| `Message` | A valid message on a provisioned route. |
| `Invalid` | The payload was invalid. The session has answered, if the protocol asks for it. |
| `Rejected` | A foreign topic, a retained command or a wrong message kind. It was dropped. |
| `Undelivered` | The broker did not pass this message on, for example because nobody is subscribed. |
| `Err` | The connection is gone. Outcomes of commands in flight are unknown: read the device. |

Broker delivery is not acceptance. The equipment's answer is a CLS.EEDI acknowledgement, which the backend engine reports as `Accepted` or `Refused`.

Presence is retained and carries the connection time. The offline presence omits it, because the broker cannot know when the device failed.

## Late commands

A CLS.EEDI control carries no send time. A device cannot tell a fresh limit from one that somebody held back for hours. [Delay attacks on the CLS channel](https://arxiv.org/abs/2608.03751)

The session bounds the delay. It pings the broker every 15 seconds and ends if the answer is missing when the next ping is due, so within 30 seconds. If your process stalls, the session drops a command whose last answered ping is more than 30 seconds old, and ends. It refuses a broker that weakens the keep-alive. Commands from this crate's backend expire in the broker after 60 seconds.

The broker itself is trusted. So:

- Give every limit a `duration`. A late limit then ends by itself.
- Keep no broker session for a device, and let the broker cap the message expiry if other backends publish too.
- After a reconnect, read the device before you send a limit again.

## Enforce device permissions at the broker

Let the broker take the client's identity from its certificate, not from its client ID. Device A may then read its own inbound route and publish its own upstream traffic, whatever it claims to be. A ready EMQX profile is in [`interop/mqtt-acl`](https://github.com/hupe1980/cls-eedi/tree/main/interop/mqtt-acl). `scripts/check-mqtt.sh` checks that the broker denies foreign topics and wildcards.

## Query a local device

With a subscriber on the provisioned device route, run the read-only example from a checkout.

```sh
cargo run --locked --features mqtt,aws-lc-rs --example mqtt_read -- \
  1883 clseedi/to-localdevice/demo clseedi/from-localdevice/demo --field limits
```

The example connects to loopback and prints the correlated JSON state to standard output. Repeat `--field` to request more properties. Use `--ship ID` to address a provisioned subsequent device, and `--timeout SECONDS` to set the deadline.
