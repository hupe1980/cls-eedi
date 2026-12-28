+++
title = "Recovery and deployment"
description = "Resume CLS.EEDI power limits after a crash: store checkpoints, settle or retry uncertain equipment writes and choose per-target policies."
weight = 6

[extra]
seo_title = "Recover interrupted power limits"
+++

## Recover an uncertain write

Store a checkpoint at two points: after `DeviceEvent::Apply` and before the equipment write, and after `complete` and before you publish the acknowledgement. Write it atomically, with one writer per route. It can contain pairing secrets, so restrict access to the service identity.

`control_for_dispatch` releases a control once and returns the remaining duration, or `None` if it ran out. `PowerAdapter::dispatch` calls it for you.

On restart, create the device with the same control path, route, source and kind, and call `restore`. Capacity and replay window may change. Every pending control is then blocked, because the equipment may already have acted. Check the equipment for each one in `pending()`:

| What you find | Call |
| --- | --- |
| The equipment applied it | `complete(id, Outcome::Accepted, now)` |
| The equipment refused it, or it is no longer wanted | `complete(id, Outcome::Rejected, now)` |
| The equipment did not apply it | `retry(id)`, then dispatch again with the time left |
| You cannot tell | Nothing yet. It stays pending. |

## What if the wall clock is corrected?

Pass `Clock::since(start)`, with `start` an `Instant` from the start of the process. It samples UTC and a monotonic clock. The monotonic part ends limits, so a UTC correction never moves the end of a running limit, and the [evidence](../evidence/#what-if-the-device-s-clock-was-wrong) shows it. Between checkpoint and restore only UTC is available. If it went back, the time off counts as zero and the limit holds longer, never shorter. If it jumped ahead, a limit ends early.

## Memory

A device remembers 256 controls for 24 hours. A repeated delivery gets the same answer without a second write. When the memory is full, the oldest answered control goes. Pending ones never do. A forgotten control that arrives again counts as new, so keep the memory longer than your broker can redeliver.

## Recover a backend with an outstanding control

Use one durable writer per route. Commit the encoded message and the backend checkpoint together before you publish. Protect the store against disclosure, tampering and rollback.

After a restart, restore under the same identity:

1. `Backend::pending_controls` lists the requests without an answer. Read the device before you repeat one.
2. A late acknowledgement still completes the original request. Commit again when it arrives.
3. `Backend::confirmed_settings` returns the accepted limits of both directions. Read the device for observed values.

While a write is outstanding, a device that asks for its desired settings gets no control.

`python3 interop/restart/check.py` kills the process twice and checks that the equipment was written once and the limit still ends on time.

## Choose a deployment policy

Use one engine per authorized target.

| Situation | What the engine does |
| --- | --- |
| The controllable device is disconnected or unsupported | Answers with error 4 |
| A second control for the same property arrives while one is pending | Answers with error 3 |
| A device asks for all settings, and both directions have a limit | Reports `EngineError::DesiredState`, because one reply must not combine both directions |

KEO leaves room in the first two cases, so agree on them with your counterpart. State readback can show both directions.

For pairing:

- Authorize trust changes separately from power controls. A request replaces the whole trust list.
- Return the SKIs that the equipment reports after certificate installation.
- Never log raw requests, checkpoints or pairing readbacks.

Send changes in supported use cases promptly, and call `LocalDevice::notification` on your application's clock.
