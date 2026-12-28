+++
title = "Status"
description = "What cls-eedi has proven with software peers, which check proves it, and what still needs a real installation."
weight = 8

[extra]
seo_title = "What cls-eedi has proven"
+++

cls-eedi implements KEO CLS.EEDI 1.2.0. Before 1.0, a minor release can break the Rust API and the checkpoint format.

## What is proven?

| Claim | Check |
| --- | --- |
| The codec accepts the published KEO examples | `scripts/check-reference.py` against KEO 1.2.0 |
| A limit reaches an EEBUS peer through either control path with the same evidence | `interop/eebus`, test `limitation` |
| Failsafe values reach an EEBUS peer in both directions | `interop/eebus`, test `limitation` |
| A device keeps answering with a full memory and after clock steps | `cargo test --test dependable` |
| When every packet to the device is held back, the session ends within 30 seconds and the held command never applies | `cargo test --features mqtt,ring --test mqtt_session` |
| Evidence names the limit the device holds, even for several limits in one second | `cargo test --test evidence` |
| Evidence shows a corrected clock and the true period of a limit, in 2,000 generated histories | `cargo test --test evidence` |
| EEBUS peers accept, refuse and expire consumption and production limits | `interop/eebus`, test `limitation` |
| Independent Python peers exchange limits and state with both roles | `just peers`, OpenEnergyTwin at pinned revisions |
| The exchange works through a simulated smart-meter gateway with mutual TLS | `just broker` |
| A process that is killed resumes without repeating a write | `just recovery` |
| Lock files hold no known advisory, yanked crate or unlisted licence | `just deny` |

CI runs every check on each push.

## What is not proven?

- **A real gateway or control box.** All peers are software. No test has run against a gateway that controls EEBUS devices itself, and its operator-side interface is not public.
- **A trusted broker.** The bound on late commands does not cover a broker that holds messages back itself. See [Late commands](../mqtt/#late-commands).
- **Physical effect.** No test measures the power of real equipment.
- **Certification.** cls-eedi carries no BSI, FNN or EEBUS certificate.
- **Conflicting limits at other backends.** KEO leaves room in how peers treat overlapping commands. See [Recovery and deployment](../recovery/#choose-a-deployment-policy).

Report a vulnerability through the [security policy](https://github.com/hupe1980/cls-eedi/security/policy). Each GitHub release carries a CycloneDX bill of materials.
