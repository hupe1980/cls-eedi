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
- record false evidence
- trust the wrong peer
- reveal a pairing secret

The application provides broker permissions, clock synchronization, and the integrity and secrecy of stored checkpoints. See [Recovery and deployment](https://hupe1980.github.io/cls-eedi/guide/recovery/).
