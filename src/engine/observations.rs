//! Freshness follows the replacement scope of KEO REQ-29 through REQ-37.
use super::{checked, has, replace, EngineError, Message, Payload, State, MAX_METERS};
use crate::wire::{Property, Read};
use std::collections::BTreeMap;

#[derive(Clone, Default)]
pub(super) struct Observations {
    pub state: Option<State>,
    // Includes clears from full/selective snapshots. At most six entries.
    properties: BTreeMap<Property, i64>,
    // A complete inventory also covers absent IDs, without keeping tombstones.
    inventory: Option<i64>,
    meter_times: BTreeMap<String, i64>,
}

impl Observations {
    pub fn property_time(&self, property: Property) -> Option<i64> {
        self.properties.get(&property).copied()
    }

    pub fn meter_time(&self, id: &str) -> Option<i64> {
        self.meter_times.get(id).copied().or_else(|| {
            let meters = self.state.as_ref()?.measurements.as_ref()?;
            if meters.iter().any(|meter| meter.id == id) {
                self.inventory
            } else {
                None
            }
        })
    }

    fn merge_meters(
        &mut self,
        state: &mut State,
        items: &[crate::wire::Meter],
        at: i64,
    ) -> Result<bool, EngineError> {
        if self.inventory.is_some_and(|t| at < t) {
            return Ok(false);
        }
        let mut applied = false;
        for item in items {
            if self.meter_times.get(&item.id).is_some_and(|t| at < *t) {
                continue;
            }
            let values = state.measurements.get_or_insert_with(Vec::new);
            if let Some(slot) = values.iter_mut().find(|m| m.id == item.id) {
                slot.clone_from(item);
            } else if values.len() < MAX_METERS {
                values.push(item.clone());
            } else {
                return Err(EngineError::Capacity);
            }
            self.meter_times.insert(item.id.clone(), at);
            applied = true;
        }
        Ok(applied)
    }

    /// Stage both values and clocks. A failed capacity or wire check publishes neither.
    pub fn apply(
        &mut self,
        input: &State,
        read: Option<(&Read, Option<i64>)>,
        source: &str,
    ) -> Result<Option<Vec<Property>>, EngineError> {
        let at = input.timestamp;
        let mut next = self.clone();
        let mut state = next.state.take().unwrap_or_default();
        let mut changed = Vec::new();
        let all = || Property::ALL.iter().copied();
        if let Some((read, raced_at)) = read {
            if all().any(|p| !read.selects(p) && has(input, p)) {
                return Err(EngineError::Unexpected);
            }
            if raced_at.is_some_and(|since| at <= since)
                || self
                    .properties
                    .iter()
                    .any(|(p, t)| read.selects(*p) && at < *t)
            {
                return Ok(None);
            }
            for property in all().filter(|p| read.selects(*p)) {
                replace(&mut state, input, property);
                if property == Property::Measurements {
                    next.inventory = Some(at);
                    next.meter_times.clear();
                }
                changed.push(property);
            }
        } else {
            for property in all().filter(|p| has(input, *p)) {
                if property == Property::Measurements {
                    let items = input.measurements.as_deref().unwrap_or_default();
                    if !next.merge_meters(&mut state, items, at)? {
                        continue;
                    }
                } else {
                    if self.properties.get(&property).is_some_and(|t| at < *t) {
                        continue;
                    }
                    replace(&mut state, input, property);
                }
                changed.push(property);
            }
            if changed.is_empty()
                && all().any(|p| match p {
                    Property::Measurements => {
                        input.measurements.as_ref().is_some_and(|m| !m.is_empty())
                    }
                    p => has(input, p),
                })
            {
                return Ok(None);
            }
        }
        for property in &changed {
            next.properties
                .entry(*property)
                .and_modify(|t| *t = (*t).max(at))
                .or_insert(at);
        }
        state.timestamp = state.timestamp.max(at);
        checked(Message::new(
            "validate",
            source,
            Payload::State(state.clone()),
        ))?;
        next.state = Some(state);
        *self = next;
        Ok(Some(changed))
    }
}
