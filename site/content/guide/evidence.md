+++
title = "Delivery evidence"
description = "Show that a § 14a power limit reached an EEBUS device through a control box or a smart-meter gateway, with one record format for both."
weight = 5
+++

A local device keeps one evidence record for every power limit it admits. The record says which limit arrived, when it arrived, when it went to the equipment and what the equipment answered.

## Which control path applies?

| `ControlPath` | Where the local-device role runs | Equipment |
| --- | --- | --- |
| `ControlBox` | In a control box behind the smart-meter gateway | EEBUS, or relay contacts through your own adapter |
| `Gateway` | In the smart-meter gateway itself | EEBUS |

Name the path when you create the device. The wire protocol does not carry it, so there is no default. Everything after that is the same code.

```rust
use cls_eedi::engine::{ControlPath, LocalDevice};

let route = "site-7/heat-pump";
let device = LocalDevice::new(ControlPath::Gateway, route, "gateway", true, 64);
```

A gateway that controls EEBUS devices without a control box was first certified by the BSI on 18 December 2026. [ZfK report (German)](https://www.zfk.de/digitalisierung/it/digitalisierungs-ticker-update-zur-smarten-energiewelt)

## How do I read the evidence?

Call `evidence_for(request_id)` for one limit or `evidence()` for all of them. Both return `Evidence`, which serializes to JSON:

```json
{
  "path": "gateway",
  "route": "site-7/heat-pump",
  "requestId": "limit-1",
  "limits": { "consumption": { "value": 4200, "active": true, "duration": 60 } },
  "receivedAt": 1800000000,
  "dispatchedAt": 1800000001,
  "completedAt": 1800000002,
  "errorNumber": 0
}
```

| Field | Meaning |
| --- | --- |
| `receivedAt` | The device admitted the limit. Times are Unix seconds. |
| `dispatchedAt` | The limit was released to the equipment adapter. Absent if nothing was released, or if a restart came before the next checkpoint. |
| `completedAt` | The outcome became known. |
| `errorNumber` | `0` accepted, `3` rejected, `4` unsupported. Absent while the outcome is unknown. |

The same limit through either path gives records that differ only in `path`.

## How long is evidence kept?

Records are part of the device checkpoint and survive a restart. They leave with the replay window, 24 hours unless you set `with_replay_window`. Export completed records before that. A repeated delivery adds no record.

## What does it not prove?

- **Physical power.** The equipment accepted a ceiling. Use [meter readings](../metering/) for the measured effect.
- **Origin.** Records are not signed. Protect the store you export them to.
- **Messages that were never admitted.** A malformed message, a wrong route or an exhausted capacity returns an error and leaves no record.
