+++
title = "CLS.EEDI for Rust"
description = "Rust library for KEO CLS.EEDI 1.2.0: send § 14a power limits through a control box or smart-meter gateway to EEBUS devices, prove delivery and read meters."

[[extra.faq]]
q = "What is CLS.EEDI?"
a = "CLS.EEDI is an open JSON-over-MQTT protocol published by KEO. A grid backend uses it to send power limits to local energy devices and to read their state and meters."

[[extra.faq]]
q = "Does it work without a control box?"
a = "Yes. The local-device role runs in a control box or in the smart-meter gateway itself. Both use the same API and give the same evidence record. It is tested with software peers, not with a certified gateway."

[[extra.faq]]
q = "How do I show that a § 14a power limit arrived?"
a = "The local device keeps one numbered record per limit with its arrival, dispatch and completion times and the equipment's answer. The records survive a restart and export as JSON."

[[extra.faq]]
q = "What if somebody holds a limit back?"
a = "The protocol carries no send time, so the device cannot see the delay. The MQTT session ends within 30 seconds when packets are held back and drops the late command. The broker itself is trusted. Give every limit a duration, so that it ends by itself."

[[extra.faq]]
q = "Which limit applied at a given time?"
a = "Of the limits accepted for that direction up to then, the one with the highest record number, until its duration ends. The numbers order limits that arrive within the same second, and a gap in them shows a missing record. Failsafe periods are known only to the equipment."

[[extra.faq]]
q = "Is the evidence still valid if the device's clock was wrong?"
a = "Yes, if you export it with a right clock. Every record also counts the seconds of a steady clock, so a correction shows, and earlier times of the same run convert to the corrected clock. A limit always ends after its ordered duration, whatever the wall clock does."

[[extra.faq]]
q = "Which devices can it control?"
a = "EEBUS devices that support LPC or LPP, such as heat pumps, wallboxes and inverters, through the eebus feature. For relay contacts or other interfaces you supply the equipment adapter."
+++
