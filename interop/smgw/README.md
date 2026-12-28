# CLS.EEDI over an authenticated SMGW channel

This standalone test runs the CLS.EEDI backend and local-device roles against an MQTT 5 broker across the SMGW simulator's TLS proxy. The backend reads the device's state, verifies the related reply and then observes its offline last will after the gateway channel is cut while the application remains alive.

| Path | What the test exercises |
| --- | --- |
| Local MQTT client → loopback bridge → HAN TLS endpoint | Reads, state replies and presence use the same client connection. |
| CLS → simulated SMGW → simulated active external market participant | Separate ephemeral test authorities issue each leg's client and server chains. Both legs verify the chain and provisioned leaf pin. The gateway checks the HAN SNI before opening the WAN connection. |
| WAN endpoint → loopback broker ← backend MQTT client | EMQX processes subscriptions, QoS 1 messages and the retained last will. The application-level read ID must match the returned state. |

The WAN bridge delays its first forward by 75 milliseconds, and the proxy accepts one session, so a restarted connection would fail the test.

A separate test attempts a non-provisioned SNI and verifies that the gateway refuses the route before making any WAN connection.

## Reproduce

A Rust toolchain and the OpenSSL development libraries are required. Cargo fetches the SMGW simulator from crates.io. Each test generates its own HAN and WAN certificate chains in a temporary directory. The SNI rejection test runs without Docker.

```sh
cargo test --locked --manifest-path interop/smgw/Cargo.toml
```

For the full test, use an existing disposable broker on IPv4 loopback.

```sh
CLS_EEDI_BROKER_PORT=1883 cargo test --locked \
  --manifest-path interop/smgw/Cargo.toml -- --include-ignored
```

The shared CI fixture runs this exchange with `scripts/check-mqtt.sh --with-smgw`. For a dedicated broker with Docker, run this block from the repository root.

```sh
(
  set -eu
  broker=$(docker run --detach --publish 127.0.0.1::1883 \
    emqx/emqx@sha256:a1e3d10fa1dcc8c94325b815a93b5b5974253a97cb36470b44e47d5d3ef9cd13)
  trap 'docker rm -f "$broker" >/dev/null' EXIT
  for i in $(seq 1 60); do
    if docker exec "$broker" emqx ctl listeners 2>/dev/null | grep -q 'tcp:default'; then break; fi
    sleep 1
  done
  port=$(docker port "$broker" 1883/tcp)
  CLS_EEDI_BROKER_PORT="${port##*:}" cargo test --locked \
    --manifest-path interop/smgw/Cargo.toml -- --include-ignored
)
```

The test uses `smgw-cls` 0.11, EMQX 5.8.6 and the `ring` provider. The simulator speaks TLS 1.2 with Brainpool P256r1 and ECDHE-ECDSA-AES128-GCM-SHA256. It does not cover gateway administration, the field PKI or real gateways. [Simulator transport](https://docs.rs/smgw-cls/0.11/smgw_cls/transport/)
