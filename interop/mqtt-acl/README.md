# Certificate-bound broker authorization

EMQX 5.8.6 verifies client certificates against your private CA and uses the common name as MQTT username and client ID. A client cannot claim another device's identity in CONNECT. Each common name has one active session, so concurrent backend sessions need their own names and ACL entries. [EMQX certificate mapping](https://docs.emqx.com/en/emqx/latest/guides/access-control/authn/x509.html)

| Certificate CN | Can subscribe | Can publish |
| --- | --- | --- |
| device-a | Exact filter `grid/down/A/#` | `grid/up/A` and descendants |
| device-b | Exact filter `grid/down/B/#` | `grid/up/B` and descendants |
| backend | Exact filters `grid/up/A/#` and `grid/up/B/#` | Both downstream device trees |

A final rule denies everything else. The rules cover topics only: your application decides who may send which command.

## Run the checks

```sh
scripts/check-mqtt.sh
```

It needs Cargo, Docker and OpenSSL. Device A presents its own certificate but claims B's client ID and the backend's username. EMQX must refuse its subscriptions to B's telemetry and to the whole fleet, and its control to B, with `NotAuthorized`. An authorized read of B and a message to A must still pass. The tests run with each TLS crypto provider.

## Configure an equivalent listener

Apply the settings in [emqx.conf](emqx.conf) to the broker's existing configuration and install [acl.conf](acl.conf) at the configured file-authorizer path. Point the listener's CA, certificate and key settings at provisioned files. The test paths under `/test-listener` are disposable mount points. Update the device CNs and topic trees together. The `eq` entries permit exactly the subscription filters used by the Rust session.

Keep `verify_peer`, `fail_if_no_peer_cert` and the certificate identity mappings enabled together. Disable other MQTT listeners on this broker or enforce equivalent authenticated identity mapping there. A plaintext listener accepting caller-supplied usernames would undermine the ACL. [EMQX file authorization](https://docs.emqx.com/en/emqx/latest/guides/access-control/authz/file.html)
