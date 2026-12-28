//! Application-owned crash recovery records and invariants.
use super::*;

pub(super) const VERSION: u8 = 8;

// A repeated ledger key would silently replace the earlier equipment outcome in a
// plain BTreeMap deserialization. Treat an ambiguous journal as damaged.
pub(super) fn read_ledger<'de, D>(input: D) -> Result<BTreeMap<String, Entry>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::{Error, MapAccess, Visitor};
    struct Entries;
    impl<'de> Visitor<'de> for Entries {
        type Value = BTreeMap<String, Entry>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a journal with unique IDs")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut entries = BTreeMap::new();
            while let Some((id, entry)) = map.next_entry()? {
                if entries.insert(id, entry).is_some() {
                    return Err(A::Error::custom("duplicate journal ID"));
                }
            }
            Ok(entries)
        }
    }
    input.deserialize_map(Entries)
}

impl Checkpoint {
    fn validate(&self, expected: &Provisioning) -> Result<(), EngineError> {
        if self.version != VERSION
            || &self.provisioning != expected
            || (expected.subsequent && self.state.trust.is_some())
            || (self.trust_revision != 0) != self.state.trust.is_some()
            || self.time_off > self.saved.tick
        {
            return Err(EngineError::Checkpoint);
        }
        let validate = |message: Message| {
            message
                .encode()
                .map(|_| ())
                .map_err(|_| EngineError::Checkpoint)
        };
        validate(Message::new(
            "validate",
            &expected.source,
            Payload::State(self.state.clone()),
        ))?;
        for (end, limit) in self.deadlines.0.into_iter().zip([
            self.state
                .limits
                .as_ref()
                .and_then(|p| p.consumption.as_ref()),
            self.state
                .limits
                .as_ref()
                .and_then(|p| p.production.as_ref()),
        ]) {
            let duration = limit.and_then(|l| l.duration);
            let consistent = match (end, duration) {
                (None, None) => true,
                (Some(end), Some(duration)) => end
                    .checked_sub(u64::from(duration))
                    .is_some_and(|start| start <= self.saved.tick),
                _ => false,
            };
            if !consistent {
                return Err(EngineError::Checkpoint);
            }
        }
        if let Some(next) = self.next_notification {
            let interval = self
                .state
                .notify
                .as_ref()
                .and_then(|n| n.interval)
                .ok_or(EngineError::Checkpoint)?;
            if next.saturating_sub(self.saved.tick) > u64::from(interval) {
                return Err(EngineError::Checkpoint);
            }
        }

        let mut occupied = [false; 4];
        let mut admissions = Vec::new();
        for (id, entry) in &self.ledger {
            let recorded = match &entry.execution {
                Execution::Pending { command, .. } => PowerSettings::of(command).is_some(),
                Execution::Done { settings, .. } => settings
                    .as_ref()
                    .is_some_and(|s| s.limits.is_some() || s.failsafes.is_some()),
            };
            if recorded != entry.sequence.is_some() {
                return Err(EngineError::Checkpoint);
            }
            admissions.extend(entry.sequence.map(|n| (n, entry.received)));
            let completed = match &entry.execution {
                Execution::Pending { .. } => None,
                Execution::Done { completed, .. } => Some(*completed),
            };
            // The wall clock may go back between two stamps. Ticks and runs never do.
            let mut last = Stamp::ORIGIN;
            for stamp in [
                Some(entry.received),
                entry.dispatched,
                completed,
                Some(self.saved),
            ]
            .into_iter()
            .flatten()
            {
                if stamp.at < 0 || !stamp.follows(last) {
                    return Err(EngineError::Checkpoint);
                }
                last = stamp;
            }
            match &entry.execution {
                Execution::Done {
                    code,
                    settings,
                    completed,
                    uptime,
                } if matches!(code, 0 | 2 | 3 | 4)
                    && *uptime <= completed.tick
                    && *uptime <= self.saved.tick - self.time_off =>
                {
                    if let Some(PowerSettings { limits, failsafes }) = settings.clone() {
                        let mut message = Message::new(
                            id,
                            "",
                            Control {
                                limits,
                                failsafes,
                                ..Control::default()
                            },
                        );
                        if entry.related {
                            message = message.related_to("");
                        }
                        validate(message)?;
                    }
                    if !entry.related {
                        ack(&expected.source, id, 0).map_err(|_| EngineError::Checkpoint)?;
                    }
                }
                Execution::Pending { command, .. } => {
                    if expected.subsequent && command.trust.is_some() {
                        return Err(EngineError::Checkpoint);
                    }
                    let requested = families(command);
                    if !requested.contains(&true) {
                        return Err(EngineError::Checkpoint);
                    }
                    for (busy, family) in occupied.iter_mut().zip(requested) {
                        if *busy && family {
                            return Err(EngineError::Checkpoint);
                        }
                        *busy |= family;
                    }
                    let mut message = Message::new(id, "", command.clone());
                    if entry.related {
                        message = message.related_to("");
                    }
                    validate(message)?;
                    Deadlines::default()
                        .update(command, entry.received.tick)
                        .map_err(|_| EngineError::Checkpoint)?;
                }
                _ => return Err(EngineError::Checkpoint),
            }
        }
        admissions.sort_unstable_by_key(|(n, _)| *n);
        let numbers = 1..=self.last_sequence;
        if !admissions.iter().all(|(n, ..)| numbers.contains(n))
            || !admissions
                .windows(2)
                .all(|w| w[0].0 < w[1].0 && w[1].1.follows(w[0].1))
        {
            return Err(EngineError::Checkpoint);
        }
        Ok(())
    }
}

impl LocalDevice {
    /// Create a point-in-time checkpoint. It can contain pairing secrets. Store atomically
    /// under application access controls, before actuation and before sending its acknowledgement.
    pub fn checkpoint(&mut self, now: Clock) -> Result<Vec<u8>, EngineError> {
        self.journal.saved = self.stamp(now)?;
        serde_json::to_vec(&self.journal).map_err(|_| EngineError::Checkpoint)
    }

    /// Resume from a stored checkpoint. `self` supplies the identity, which must match, and
    /// the capacity and replay window, which may differ from the run before.
    ///
    /// Commit checkpoints atomically with one writer per route and protect them against
    /// rollback. A wall clock behind the stored one counts as no time off, so a limit may
    /// hold longer but never shorter. Pending controls stay blocked until you call
    /// [`complete`](Self::complete) or [`retry`](Self::retry).
    pub fn restore(mut self, bytes: &[u8], now: Clock) -> Result<Self, EngineError> {
        let mut journal: Checkpoint =
            serde_json::from_slice(bytes).map_err(|_| EngineError::Checkpoint)?;
        journal.validate(&self.journal.provisioning)?;
        let (timeline, downtime) = Timeline::resume(journal.saved, now)?;
        for entry in journal.ledger.values_mut() {
            if let Execution::Pending { reconcile, .. } = &mut entry.execution {
                *reconcile = true;
            }
        }
        // Time off ages limits, not the memory of answered controls.
        journal.time_off += downtime;
        self.journal = journal;
        self.timeline = timeline;
        self.awaiting_control = None;
        self.stamp(now)?;
        Ok(self)
    }
}
