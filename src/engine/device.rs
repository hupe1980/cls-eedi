mod commissioning;
mod recovery;

pub use commissioning::InstalledCertificate;

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use super::{evidence::PowerSettings, *};
use crate::wire::{Meter, Read, TrustEntry, UseCase};

/// Effects produced by the local role.
#[derive(Debug)]
pub enum DeviceEvent {
    /// Checkpoint this pending ID and obtain the command exactly once with
    /// [LocalDevice::control_for_dispatch] immediately before the equipment write.
    Apply { request_id: String },
    /// Publish this protocol response.
    Reply(Box<Message>),
    /// Pending duplicate, related control completion or duplicate without a wire response.
    Silent,
}

/// Definitive or uncertain outcome returned by the equipment adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// All requested changes were accepted. Certificate trust needs [Self::Trusted].
    Accepted,
    /// Equipment accepted the entire list and identified every installed DER certificate.
    Trusted(Vec<InstalledCertificate>),
    /// The requested operation failed.
    Rejected,
    /// The target is disconnected or lacks the requested functionality.
    Unsupported,
    /// Keep the operation pending until the caller reconciles the equipment state.
    Unknown,
}

#[derive(Serialize, Deserialize)]
enum Execution {
    Pending {
        command: Control,
        // Blocks dispatch. Restore always sets it, whatever the file says.
        #[serde(skip)]
        reconcile: bool,
    },
    Done {
        code: u64,
        settings: Option<PowerSettings>,
        completed: Stamp,
        // Tick without time off. It ages the entry.
        uptime: u64,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    // Present if and only if the control yields evidence.
    sequence: Option<u64>,
    fingerprint: [u8; 32],
    related: bool,
    received: Stamp,
    dispatched: Option<Stamp>,
    execution: Execution,
}

impl Entry {
    /// Uptime at completion.
    fn settled(&self) -> Option<u64> {
        match self.execution {
            Execution::Pending { .. } => None,
            Execution::Done { uptime, .. } => Some(uptime),
        }
    }
}

/// Whom the device answers to. A checkpoint for another identity is refused.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Provisioning {
    path: ControlPath,
    route: String,
    source: String,
    subsequent: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    version: u8,
    provisioning: Provisioning,
    #[serde(deserialize_with = "recovery::read_ledger")]
    ledger: BTreeMap<String, Entry>,
    last_sequence: u64,
    state: State,
    trust_revision: u64,
    deadlines: Deadlines,
    next_notification: Option<u64>,
    saved: Stamp,
    /// Seconds switched off that the tick contains.
    time_off: u64,
}

/// Pending controls hold disjoint properties, so four slots always suffice for them.
const MIN_CAPACITY: usize = 4;

/// Device state for one authorized route.
///
/// The device remembers answered controls to repeat their answer without a second
/// equipment write. It drops the oldest when a new control needs the room or when the
/// replay window ends. A dropped control that arrives again counts as new.
/// Controls without an outcome are never dropped.
///
/// ```
/// use cls_eedi::engine::{Clock, ControlPath, DeviceEvent, LocalDevice, Outcome};
/// use cls_eedi::wire::{Control, Limit, Message, Power, UseCase};
///
/// let mut device = LocalDevice::new(ControlPath::ControlBox, "site-1", "box-1");
/// let now = Clock::new(1_800_000_000, 0);
/// device.capabilities("caps-1", vec![UseCase::Lpc], now)?;
///
/// let control = Control::limits(Power::consumption(Limit::active(4200).lasting(900)));
/// let message = Message::new("limit-1", "operator", control);
/// let DeviceEvent::Apply { request_id } = device.receive("site-1", &message, "reply-1", now)?
/// else { unreachable!() };
/// let write = device.control_for_dispatch(&request_id, now)?.expect("still valid");
/// // Write `write` to the equipment, then record its answer.
/// let ack = device.complete(&request_id, Outcome::Accepted, now)?;
/// assert!(ack.is_some());
/// # Ok::<(), cls_eedi::engine::EngineError>(())
/// ```
pub struct LocalDevice {
    journal: Checkpoint,
    timeline: Timeline,
    capacity: usize,
    window: u64,
    awaiting_control: Option<String>,
}

impl LocalDevice {
    /// The first local device behind a gateway. It remembers up to 256 answered controls
    /// for 24 hours.
    pub fn new(path: ControlPath, route: impl Into<String>, source: impl Into<String>) -> Self {
        let timeline = Timeline::new();
        Self {
            journal: Checkpoint {
                version: recovery::VERSION,
                provisioning: Provisioning {
                    path,
                    route: route.into(),
                    source: source.into(),
                    subsequent: false,
                },
                ledger: BTreeMap::new(),
                last_sequence: 0,
                state: State::default(),
                trust_revision: 0,
                deadlines: Deadlines::default(),
                next_notification: None,
                saved: timeline.now(),
                time_off: 0,
            },
            timeline,
            capacity: 256,
            window: 86_400,
            awaiting_control: None,
        }
    }

    /// Mark a device on a `ship/<id>` topic. It refuses the trust property.
    #[must_use]
    pub fn subsequent(mut self) -> Self {
        self.journal.provisioning.subsequent = true;
        self
    }

    /// Remember up to `controls` controls, at least four.
    #[must_use]
    pub fn with_capacity(mut self, controls: usize) -> Self {
        self.capacity = controls.max(MIN_CAPACITY);
        self
    }

    /// Forget answered controls after `seconds`, at least one. Export evidence sooner.
    #[must_use]
    pub fn with_replay_window(mut self, seconds: u64) -> Self {
        self.window = seconds.max(1);
        self
    }

    /// Seconds the device ran, without time off.
    const fn uptime(&self, now: Stamp) -> u64 {
        now.tick - self.journal.time_off
    }

    /// The present moment on the clocks of this device.
    ///
    /// Export it with [`evidence`](Self::evidence) as the reference for
    /// [`Stamp::on_clock_of`], taken while the wall clock is known to be right.
    pub fn stamp(&mut self, now: Clock) -> Result<Stamp, EngineError> {
        let now = self.timeline.advance(now)?;
        let (uptime, window) = (self.uptime(now), self.window);
        self.journal.ledger.retain(|_, e| {
            !e.settled()
                .is_some_and(|settled| uptime.saturating_sub(settled) >= window)
        });
        Ok(now)
    }

    /// Drop the oldest answered controls until fewer than `capacity` controls remain or
    /// all of them await an outcome.
    fn make_room(&mut self) {
        while self.journal.ledger.len() >= self.capacity {
            let Some(id) = self
                .journal
                .ledger
                .iter()
                .filter_map(|(id, e)| Some(((e.settled()?, e.received.tick, e.sequence), id)))
                .min()
                .map(|(_, id)| id.clone())
            else {
                return;
            };
            self.journal.ledger.remove(&id);
        }
    }

    /// Inspect operations requiring equipment reconciliation, including after restart.
    pub fn pending(&self) -> impl Iterator<Item = (&str, &Control)> {
        self.journal
            .ledger
            .iter()
            .filter_map(|(id, e)| match &e.execution {
                Execution::Pending { command, .. } => Some((id.as_str(), command)),
                Execution::Done { .. } => None,
            })
    }

    /// Evidence for every remembered power limit and failsafe setting,
    /// ordered by [`Evidence::sequence`]. Export completed records after a checkpoint and
    /// before the device drops them. A gap in the numbers shows a dropped record.
    /// Duplicates add no record.
    pub fn evidence(&self) -> impl Iterator<Item = Evidence> + '_ {
        let mut entries: Vec<_> = self
            .journal
            .ledger
            .iter()
            .filter(|(_, entry)| entry.sequence.is_some())
            .collect();
        entries.sort_unstable_by_key(|(_, entry)| entry.sequence);
        entries
            .into_iter()
            .filter_map(|(id, entry)| self.record(id, entry))
    }

    /// Evidence for one admitted power limit or failsafe setting.
    pub fn evidence_for(&self, request_id: &str) -> Option<Evidence> {
        self.record(request_id, self.journal.ledger.get(request_id)?)
    }

    fn record(&self, id: &str, entry: &Entry) -> Option<Evidence> {
        let (settings, completed, error_number) = match &entry.execution {
            Execution::Pending { command, .. } => (PowerSettings::of(command), None, None),
            Execution::Done {
                code,
                settings,
                completed,
                ..
            } => (settings.clone(), Some(*completed), Some(*code)),
        };
        let PowerSettings { limits, failsafes } = settings?;
        Some(Evidence {
            path: self.journal.provisioning.path,
            route: self.journal.provisioning.route.clone(),
            sequence: entry.sequence?,
            request_id: id.to_owned(),
            limits,
            failsafes,
            received: entry.received,
            dispatched: entry.dispatched,
            completed,
            error_number,
        })
    }

    /// Recalculate a queued operation immediately before its **first** equipment write.
    /// A timed activation or deactivation which expired in the queue returns `None`;
    /// complete it as rejected.
    /// A second call fails, also after a restart: check the equipment, then call
    /// [`complete`](Self::complete) or [`retry`](Self::retry).
    pub fn control_for_dispatch(
        &mut self,
        id: &str,
        now: Clock,
    ) -> Result<Option<Control>, EngineError> {
        let stamp = self.stamp(now)?;
        let entry = self
            .journal
            .ledger
            .get_mut(id)
            .ok_or(EngineError::Unexpected)?;
        let Execution::Pending { command, reconcile } = &mut entry.execution else {
            return Err(EngineError::Unexpected);
        };
        if *reconcile {
            return Err(EngineError::ReconciliationRequired);
        }
        let mut deadlines = Deadlines::default();
        deadlines.update(command, entry.received.tick)?;
        if deadlines
            .0
            .into_iter()
            .flatten()
            .any(|end| end <= stamp.tick)
        {
            return Ok(None);
        }
        let mut command = command.clone();
        deadlines.apply(&mut command.limits, stamp.tick);
        *reconcile = true;
        entry.dispatched = Some(stamp);
        Ok(Some(command))
    }

    /// Permit one more dispatch of a control whose outcome is unknown.
    ///
    /// Call it only after checking that the equipment did not apply the control. The next
    /// [`control_for_dispatch`](Self::control_for_dispatch) returns the remaining duration,
    /// or `None` once it ran out. The permission does not survive a restart.
    ///
    /// ```
    /// use cls_eedi::engine::{Clock, ControlPath, LocalDevice};
    /// # use cls_eedi::wire::{Control, Limit, Message, Power, UseCase};
    /// # let new = || LocalDevice::new(ControlPath::ControlBox, "site-1", "box-1");
    /// # let mut before = new();
    /// # before.capabilities("caps", vec![UseCase::Lpc], Clock::new(1000, 0))?;
    /// # let limit = Control::limits(Power::consumption(Limit::active(4200).lasting(900)));
    /// # before.receive("site-1", &Message::new("a", "b", limit), "c", Clock::new(1000, 0))?;
    /// # let stored = before.checkpoint(Clock::new(1000, 0))?;
    /// # let applied_by_equipment = |_: &str| false;
    /// // Two minutes after the checkpoint, in a new process.
    /// let now = Clock::new(1120, 0);
    /// let mut device = new().restore(&stored, now)?;
    /// let ids: Vec<_> = device.pending().map(|(id, _)| id.to_owned()).collect();
    /// for id in ids {
    ///     if !applied_by_equipment(&id) {
    ///         device.retry(&id)?;
    ///         let control = device.control_for_dispatch(&id, now)?.expect("still valid");
    ///         let limit = control.limits.unwrap().consumption.unwrap();
    ///         assert_eq!(limit.duration, Some(780));
    ///     }
    /// }
    /// # Ok::<(), cls_eedi::engine::EngineError>(())
    /// ```
    pub fn retry(&mut self, request_id: &str) -> Result<(), EngineError> {
        let entry = self
            .journal
            .ledger
            .get_mut(request_id)
            .ok_or(EngineError::Unexpected)?;
        let Execution::Pending { reconcile, .. } = &mut entry.execution else {
            return Err(EngineError::Unexpected);
        };
        *reconcile = false;
        entry.dispatched = None;
        Ok(())
    }

    /// Request the backend's accumulated control. Only one read can be outstanding.
    pub fn read_control(&mut self, id: &str) -> Result<Message, EngineError> {
        if self.awaiting_control.is_some() {
            return Err(EngineError::Busy);
        }
        let message = checked(Message::new(
            id,
            &self.journal.provisioning.source,
            Read::All,
        ))?;
        self.awaiting_control = Some(id.to_owned());
        Ok(message)
    }

    /// Cancel the outstanding local read on timeout.
    pub fn cancel_read(&mut self) {
        self.awaiting_control = None;
    }

    /// Update locally discovered capabilities and return an immediate state advertisement.
    pub fn capabilities(
        &mut self,
        id: &str,
        values: Vec<UseCase>,
        now: Clock,
    ) -> Result<Message, EngineError> {
        self.stamp(now)?;
        let update = State {
            timestamp: now.unix_seconds,
            supported_eebus_use_cases: Some(values.clone()),
            ..State::default()
        };
        let message = checked(Message::new(
            id,
            &self.journal.provisioning.source,
            Payload::State(update),
        ))?;
        self.update_observations(|s| s.supported_eebus_use_cases = Some(values))?;
        Ok(message)
    }

    /// Replace observations with the adapter's complete source inventory. Omit lost sources
    /// and invalid readings. Readback then reflects the current inventory immediately.
    pub fn observe_meters(&mut self, meters: Vec<Meter>) -> Result<(), EngineError> {
        if meters.len() > MAX_METERS {
            return Err(EngineError::Capacity);
        }
        let mut ids = std::collections::BTreeSet::new();
        if !meters.iter().all(|m| ids.insert(&m.id)) {
            return Err(EngineError::Unexpected);
        }
        self.update_observations(|s| s.measurements = Some(meters))
    }

    // A full snapshot must still fit when independently admitted observations are combined.
    fn update_observations(&mut self, update: impl FnOnce(&mut State)) -> Result<(), EngineError> {
        let mut state = self.journal.state.clone();
        update(&mut state);
        let message = checked(Message::new(
            "validate",
            &self.journal.provisioning.source,
            Payload::State(state),
        ))?;
        if let Payload::State(state) = message.payload {
            self.journal.state = state;
        }
        Ok(())
    }

    /// Build current state at the supplied time without emitting a notification.
    pub fn snapshot(&mut self, now: Clock) -> Result<State, EngineError> {
        let stamp = self.stamp(now)?;
        let mut state = self.journal.state.clone();
        self.journal.deadlines.apply(&mut state.limits, stamp.tick);
        state.timestamp = now.unix_seconds;
        Ok(state)
    }

    /// Poll an active notification schedule. A late poll coalesces missed intervals.
    pub fn notification(&mut self, id: &str, now: Clock) -> Result<Option<Message>, EngineError> {
        let stamp = self.stamp(now)?;
        let Some(notify) = &self.journal.state.notify else {
            return Ok(None);
        };
        let (Some(interval), Some(end), Some(sources)) =
            (notify.interval, notify.end_time, &notify.source)
        else {
            return Ok(None);
        };
        if now.unix_seconds >= end || sources.is_empty() {
            return Ok(None);
        }
        if !self
            .journal
            .next_notification
            .is_some_and(|t| t <= stamp.tick)
        {
            return Ok(None);
        }
        let meters = self
            .journal
            .state
            .measurements
            .iter()
            .flatten()
            .filter(|m| sources.contains(&m.source))
            .cloned()
            .collect();
        let message = checked(Message::new(
            id,
            &self.journal.provisioning.source,
            Payload::State(State {
                measurements: Some(meters),
                timestamp: now.unix_seconds,
                ..State::default()
            }),
        ))?;
        self.journal.next_notification = stamp.tick.checked_add(u64::from(interval));
        Ok(Some(message))
    }

    /// Process a validated publication for this route. Equipment must only act on [DeviceEvent::Apply].
    pub fn receive(
        &mut self,
        route: &str,
        message: &Message,
        reply_id: &str,
        now: Clock,
    ) -> Result<DeviceEvent, EngineError> {
        if route != self.journal.provisioning.route {
            return Err(EngineError::Route);
        }
        message.validate()?;
        match &message.payload {
            Payload::Control(control) => self.receive_control(message, control, now),
            Payload::Read(read) if message.relation.is_none() => {
                if self.journal.provisioning.subsequent
                    && matches!(read, Read::Only(selected) if selected.contains(&Property::Trust))
                {
                    return Ok(DeviceEvent::Reply(Box::new(ack(
                        &self.journal.provisioning.source,
                        &message.id,
                        2,
                    )?)));
                }
                let snapshot = self.snapshot(now)?;
                let mut state = State {
                    timestamp: snapshot.timestamp,
                    ..State::default()
                };
                for property in Property::ALL.iter().filter(|p| read.selects(**p)) {
                    replace(&mut state, &snapshot, *property);
                }
                let response = Message::new(
                    reply_id,
                    &self.journal.provisioning.source,
                    Payload::State(state),
                )
                .related_to(&message.id);
                Ok(DeviceEvent::Reply(Box::new(checked(response)?)))
            }
            Payload::Ack(result)
                if self.awaiting_control.as_deref()
                    == Some(message.relation.as_deref().unwrap_or(&message.id))
                    && result.error_number > 0 =>
            {
                self.awaiting_control = None;
                Ok(DeviceEvent::Silent)
            }
            _ => Err(EngineError::Unexpected),
        }
    }

    fn supports(&self, c: &Control) -> bool {
        let has = |use_case| {
            self.journal
                .state
                .supported_eebus_use_cases
                .iter()
                .flatten()
                .any(|s| *s == use_case)
        };
        let consumption = c.limits.as_ref().is_some_and(|p| p.consumption.is_some())
            || c.failsafes
                .as_ref()
                .is_some_and(|p| p.consumption.is_some());
        let production = c.limits.as_ref().is_some_and(|p| p.production.is_some())
            || c.failsafes.as_ref().is_some_and(|p| p.production.is_some());
        (!consumption || has(UseCase::Lpc)) && (!production || has(UseCase::Lpp))
    }

    fn receive_control(
        &mut self,
        message: &Message,
        control: &Control,
        now: Clock,
    ) -> Result<DeviceEvent, EngineError> {
        let stamp = self.stamp(now)?;
        let uptime = self.uptime(stamp);
        let fingerprint: [u8; 32] = Sha256::digest(message.encode()?).into();
        let related = message.relation.is_some();
        if let Some(prior) = self.journal.ledger.get(&message.id) {
            if fingerprint != prior.fingerprint {
                return Err(EngineError::IdConflict);
            }
            return match prior.execution {
                Execution::Done { code, .. } if !related => Ok(DeviceEvent::Reply(Box::new(ack(
                    &self.journal.provisioning.source,
                    &message.id,
                    code,
                )?))),
                _ => Ok(DeviceEvent::Silent),
            };
        }
        if related && message.relation != self.awaiting_control {
            return Err(EngineError::Unexpected);
        }
        // REQ-60 is independent of equipment and the ledger. REQ-27
        // suppresses an ACK when this is the backend's reply to our own read.
        if control.trust.is_some() && self.journal.provisioning.subsequent {
            if related {
                self.awaiting_control = None;
                return Ok(DeviceEvent::Silent);
            }
            return Ok(DeviceEvent::Reply(Box::new(ack(
                &self.journal.provisioning.source,
                &message.id,
                2,
            )?)));
        }
        if !related {
            // Reserve a representable terminal acknowledgement before exposing an equipment write.
            ack(&self.journal.provisioning.source, &message.id, 0)?;
        }
        let mut deadlines = Deadlines::default();
        deadlines.update(control, stamp.tick)?;
        let error = if !self.supports(control) {
            Some(4)
        } else if self.pending().any(|(_, other)| conflicts(control, other)) {
            Some(3)
        } else if !families(control).contains(&true) {
            Some(0)
        } else {
            None
        };
        let settings = PowerSettings::of(control);
        let last_sequence = self
            .journal
            .last_sequence
            .checked_add(u64::from(settings.is_some()))
            .ok_or(EngineError::Capacity)?;
        let event = match error {
            Some(code) if !related => DeviceEvent::Reply(Box::new(ack(
                &self.journal.provisioning.source,
                &message.id,
                code,
            )?)),
            Some(_) => DeviceEvent::Silent,
            None => DeviceEvent::Apply {
                request_id: message.id.clone(),
            },
        };
        self.journal.last_sequence = last_sequence;
        self.make_room();
        self.journal.ledger.insert(
            message.id.clone(),
            Entry {
                sequence: settings.is_some().then_some(last_sequence),
                fingerprint,
                related,
                received: stamp,
                dispatched: None,
                execution: error.map_or_else(
                    || Execution::Pending {
                        command: control.clone(),
                        reconcile: false,
                    },
                    |code| Execution::Done {
                        code,
                        settings,
                        completed: stamp,
                        uptime,
                    },
                ),
            },
        );
        if related {
            self.awaiting_control = None;
        }
        Ok(event)
    }

    /// Record downstream acceptance or failure. Unknown results stay pending. After a
    /// timeout, check the equipment, then call this again or [`retry`](Self::retry).
    /// Related controls have no ack.
    pub fn complete(
        &mut self,
        request_id: &str,
        outcome: Outcome,
        now: Clock,
    ) -> Result<Option<Message>, EngineError> {
        let stamp = self.stamp(now)?;
        let uptime = self.uptime(stamp);
        let entry = self
            .journal
            .ledger
            .get(request_id)
            .ok_or(EngineError::Unexpected)?;
        let Execution::Pending { command: c, .. } = &entry.execution else {
            return Err(EngineError::Unexpected);
        };
        let (code, trust) = match outcome {
            Outcome::Unknown => {
                if let Some(Entry {
                    execution: Execution::Pending { reconcile, .. },
                    ..
                }) = self.journal.ledger.get_mut(request_id)
                {
                    *reconcile = true;
                }
                return Ok(None);
            }
            Outcome::Rejected => (3, None),
            Outcome::Unsupported => (4, None),
            Outcome::Trusted(reports) => {
                let requested = c.trust.as_deref().ok_or(EngineError::Unexpected)?;
                (0, Some(commissioning::confirmed_trust(requested, reports)?))
            }
            Outcome::Accepted if c.trust.iter().flatten().any(|t| t.certificate.is_some()) => {
                return Err(EngineError::TrustReadback)
            }
            Outcome::Accepted => (0, c.trust.clone()),
        };
        let reply = if entry.related {
            None
        } else {
            Some(ack(&self.journal.provisioning.source, request_id, code)?)
        };
        if code == 0 {
            let mut state = self.journal.state.clone();
            merge_power(&mut state.limits, &c.limits);
            merge_power(&mut state.failsafes, &c.failsafes);
            let revision = if trust.is_some() {
                state.trust = trust;
                self.journal
                    .trust_revision
                    .checked_add(1)
                    .ok_or(EngineError::Capacity)?
            } else {
                self.journal.trust_revision
            };
            if c.notify.is_some() {
                state.notify.clone_from(&c.notify);
            }
            checked(Message::new(
                "validate",
                &self.journal.provisioning.source,
                Payload::State(state.clone()),
            ))?;
            self.journal.deadlines.update(c, entry.received.tick)?;
            if let Some(notify) = &c.notify {
                self.journal.next_notification = notify
                    .interval
                    .and_then(|i| stamp.tick.checked_add(u64::from(i)));
            }
            self.journal.state = state;
            self.journal.trust_revision = revision;
        }
        let entry = self
            .journal
            .ledger
            .get_mut(request_id)
            .expect("entry was just inspected");
        let settings = match &entry.execution {
            Execution::Pending { command, .. } => PowerSettings::of(command),
            Execution::Done { .. } => None,
        };
        entry.execution = Execution::Done {
            code,
            settings,
            completed: stamp,
            uptime,
        };
        Ok(reply)
    }
}
