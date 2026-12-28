//! Backend recovery stores confirmed settings and outstanding control requests.
//! Observations and read requests belong to the prior connection and must be refreshed.
use super::*;

const VERSION: u8 = 2;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    version: u8,
    route: String,
    source: String,
    tick: u64,
    utc: i64,
    confirmed: Vec<Submitted>,
    outstanding: Vec<(String, Submitted)>,
}

impl Backend {
    /// Checkpoint before publishing a newly registered control and again after its ACK.
    /// Store these potentially credential-bearing bytes atomically under exclusive route ownership.
    pub fn checkpoint(&mut self, now: Clock) -> Result<Vec<u8>, EngineError> {
        let tick = self.timeline.advance(now)?;
        let outstanding = self
            .pending
            .iter()
            .filter_map(|(id, pending)| match pending {
                Pending::Control(submitted) => Some((id.clone(), submitted.clone())),
                Pending::Read { .. } => None,
            })
            .collect();
        let journal = Journal {
            version: VERSION,
            route: self.route.clone(),
            source: self.source.clone(),
            tick,
            utc: now.unix_seconds,
            confirmed: self.confirmed.values().cloned().collect(),
            outstanding,
        };
        serde_json::to_vec(&journal).map_err(|_| EngineError::Checkpoint)
    }

    /// Recover using the externally provisioned route and source. Restored commands
    /// await the original ACK. A state read can reconcile uncertain equipment while conflicting
    /// writes and desired-control replies stay blocked. Explicit cancellation abandons correlation.
    pub fn restore(mut self, bytes: &[u8], now: Clock) -> Result<Self, EngineError> {
        let journal: Journal =
            serde_json::from_slice(bytes).map_err(|_| EngineError::Checkpoint)?;
        if journal.version != VERSION
            || journal.route != self.route
            || journal.source != self.source
        {
            return Err(EngineError::Checkpoint);
        }
        let (timeline, _) = Timeline::resume(journal.tick, journal.utc, now)?;
        let validate = |id: &str, item: &Submitted| -> Result<(), EngineError> {
            if item.at > journal.tick {
                return Err(EngineError::Checkpoint);
            }
            Message::new(id, &self.source, item.control.clone())
                .encode()
                .map_err(|_| EngineError::Checkpoint)?;
            Deadlines::default()
                .update(&item.control, item.at)
                .map_err(|_| EngineError::Checkpoint)
        };
        let mut confirmed = BTreeMap::new();
        for item in journal.confirmed {
            validate("", &item)?;
            let setting = Setting::of(&item.control).map_err(|_| EngineError::Checkpoint)?;
            if confirmed.insert(setting, item).is_some() {
                return Err(EngineError::Checkpoint);
            }
        }
        let mut pending = BTreeMap::new();
        let mut occupied = [false; 4];
        for (id, item) in journal.outstanding {
            validate(&id, &item)?;
            // Same-family controls are serialized. An older unresolved record could
            // otherwise replace a newer confirmed setting when its delayed ACK arrives.
            if confirmed
                .values()
                .any(|prior| prior.at > item.at && conflicts(&prior.control, &item.control))
            {
                return Err(EngineError::Checkpoint);
            }
            for (busy, requested) in occupied.iter_mut().zip(families(&item.control)) {
                if *busy && requested {
                    return Err(EngineError::Checkpoint);
                }
                *busy |= requested;
            }
            if pending.insert(id, Pending::Control(item)).is_some() {
                return Err(EngineError::Checkpoint);
            }
        }
        self.timeline = timeline;
        self.pending = pending;
        self.confirmed = confirmed;
        self.observations = Default::default();
        Ok(self)
    }
}
