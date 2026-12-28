+++
title = "Delivery evidence"
description = "Show that a § 14a power limit reached an EEBUS device, from when to when it held, whether a record is missing and whether the device's clock was corrected."
weight = 5

[extra]
seo_title = "Prove delivery of a § 14a power limit"
+++

A local device keeps one evidence record for every power limit and failsafe setting it admits. The record says what arrived, when it arrived, when it went to the equipment and what the equipment answered.

## Which control path applies?

| `ControlPath` | Where the local-device role runs | Equipment |
| --- | --- | --- |
| `ControlBox` | In a control box behind the smart-meter gateway | EEBUS, or relay contacts through your own adapter |
| `Gateway` | In the smart-meter gateway itself | EEBUS |

Name the path when you create the device. The wire protocol does not carry it, so there is no default. Everything after that is the same code.

```rust
use cls_eedi::engine::{ControlPath, LocalDevice};

let route = "site-7/heat-pump";
let device = LocalDevice::new(ControlPath::Gateway, route, "gateway");
```

A gateway that controls EEBUS devices without a control box was first certified by the BSI on 18 December 2026. [ZfK report (German)](https://www.zfk.de/digitalisierung/it/digitalisierungs-ticker-update-zur-smarten-energiewelt)

## How do I read the evidence?

Call `evidence_for(request_id)` for one control or `evidence()` for all of them, in order. Both return `Evidence`, which serializes to JSON:

```json
{
  "path": "gateway",
  "route": "site-7/heat-pump",
  "sequence": 1,
  "requestId": "limit-1",
  "limits": { "consumption": { "value": 4200, "active": true, "duration": 60 } },
  "received": { "at": 1800000000, "run": 1, "tick": 0 },
  "dispatched": { "at": 1800000001, "run": 1, "tick": 1 },
  "completed": { "at": 1800000002, "run": 1, "tick": 2 },
  "errorNumber": 0
}
```

| Field | Meaning |
| --- | --- |
| `sequence` | The position among the device's records. It is assigned on arrival and never changes. |
| `limits` | The limits as received. Absent in a record for a failsafe setting only. |
| `failsafes` | The failsafe setting as received, in watts, such as `{ "consumption": 4200 }`. Absent otherwise. |
| `received` | The device admitted the control. |
| `dispatched` | The control was released to the equipment adapter. Absent if nothing was released, or if a restart came before the next checkpoint. |
| `completed` | The outcome became known. |
| `errorNumber` | `0` accepted, `3` rejected, `4` unsupported. Absent while the outcome is unknown. |

Each time is a `Stamp`:

| Field | Meaning |
| --- | --- |
| `at` | Unix seconds that the device's wall clock showed. It can go back when the clock is corrected. |
| `tick` | Seconds of a steady clock with an arbitrary start. It never goes back and decides when a limit ends. |
| `run` | Counts the starts of the device from 1. |

The same limit through either path gives records that differ only in `path`.

## Which limit held?

Of the limits accepted for one direction up to that time, the one with the highest `sequence`. It holds from `completed` and ends `duration` seconds after `received`, measured in ticks. If it is inactive, no limit held. Do not order by time: two limits can arrive and be accepted within one second. The numbers are reliable because a device refuses a limit while another one is pending.

## What if the device's clock was wrong?

Export the present stamp with the records, at a moment when the clock is synchronized. Then convert each time to that clock:

```rust
let reference = device.stamp(Clock::since(start))?;
for record in device.evidence() {
    // Unix seconds on the clock of `reference`.
    let arrival = record.received.on_clock_of(reference);
}
```

- **The result equals `at`:** `at` agrees with the reference clock. A difference of one second is rounding.
- **It differs:** the clock was corrected in between, by that much in total. If the reference is right, so is the result.
- **`None`:** the device restarted in between. No steady clock measured the time off, so use `at` and convert only within one `run`.

A host that was suspended looks like one whose clock was set forward. VDE FNN recommends a time stamp on every item of the proof and synchronized time. [Proof of § 14a control (German)](https://www.vde.com/resource/blob/2292790/5856e2b0c539201c03492d61d4340f83/impuls--nachweiserbringung-data.pdf)

## How do I notice a missing record?

Numbers start at 1 for each device and have no gap. If 7 and 9 are in your export and 8 is not, a record is missing. Records missing after the highest number you hold do not show.

## How long is evidence kept?

Records are part of the device checkpoint and survive a restart. The device keeps them for 24 hours and holds at most 256 controls. When a new control needs room, the oldest answered one leaves early. Change this with `with_replay_window` and `with_capacity`.

A German grid operator has to keep the proof for at least two years ([BNetzA BK6-22-300](https://www.bundesnetzagentur.de/DE/Beschlusskammern/1_GZ/BK6-GZ/2022/BK6-22-300/Beschluss/BK6-22-300_Beschluss_20231127.pdf), Annex 1, no. 7.3). The device does not do this for you: export each completed record to your own store, after you stored a checkpoint. A restart without that checkpoint assigns the same record and run numbers again. A repeated delivery adds no record.

## What does it not prove?

- **Physical power.** The equipment accepted a ceiling. Use [meter readings](../metering/) for the measured effect.
- **Failsafe periods.** Equipment that loses the heartbeat falls back to its failsafe value on its own, and the last accepted limit no longer describes what it holds. The local device does not see this start or end. The record shows the accepted setting; take the period from the equipment or your heartbeat log.
- **Origin.** Records are not signed. Protect the store you export them to.
- **Messages that were never admitted.** A malformed message, a wrong route or a control that overlaps a pending one leaves no record.
