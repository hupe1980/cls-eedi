# Security policy

## Report a vulnerability

Use GitHub's [private report form](https://github.com/hupe1980/cls-eedi/security/advisories/new), not a public issue. If the form is unavailable, open an issue that asks for a private contact and gives no details. Name the version, the enabled features and what an attacker can do.

You get an answer within five working days. A confirmed vulnerability is fixed in a new release and published as a GitHub security advisory and in the RustSec database.

## Supported versions

The latest minor release.

## Scope

In scope is anything a message, a broker, an EEBUS peer or a damaged checkpoint can make this crate do:

- crash or grow without bound
- apply a limit nobody sent, or apply one twice
- apply a command later than the bounds below
- record false evidence
- trust the wrong peer
- reveal a pairing secret

## Late commands

A CLS.EEDI control carries no send time, so a device cannot tell a fresh command from one that was held back. [arXiv 2608.03751](https://arxiv.org/abs/2608.03751) shows such delays on the smart-meter gateway channel. The `mqtt` session bounds the delay:

| Where the command waits | Bound |
| --- | --- |
| On the network path to the device | The session ends within 30 seconds when ping answers stay away. If the process stalled, the session drops a command once the last answered ping is more than 30 seconds old, and ends. |
| In the broker | Commands from this crate's backend expire after 60 seconds. |

A broker that switches the keep-alive off or sets it above 15 seconds is refused.

Not covered:

- a broker or backend that itself holds a command back
- a command from another backend that sets no expiry, while the device is offline and the broker keeps a session for it
- delay on the path between a backend and its broker beyond that session's own 30 seconds
- a transport other than the `mqtt` session

Give every limit a `duration`. A late limit then ends by itself, although the duration counts from its arrival.

## What the application provides

The application provides broker permissions, clock synchronization, and the integrity and secrecy of stored checkpoints. See [Recovery and deployment](https://hupe1980.github.io/cls-eedi/guide/recovery/).
