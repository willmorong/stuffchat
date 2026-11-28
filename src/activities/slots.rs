use serde::Serialize;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(Serialize)]
pub struct Lease {
    user_id: String,
    session_id: String,
    lease_id: String,
    #[serde(skip)]
    seq: u64,
    #[serde(skip)]
    axis: i8,
    #[serde(skip)]
    last_input: Instant,
}

#[derive(Default, Serialize)]
#[serde(transparent)]
pub struct Slots(BTreeMap<String, Option<Lease>>);

impl Slots {
    pub fn pong() -> Self {
        Self([("left".into(), None), ("right".into(), None)].into())
    }

    pub fn claim(&mut self, slot: &str, user: &str, session: &str) -> Result<bool, &'static str> {
        let current = self.0.get(slot).ok_or("invalid_payload")?;
        if let Some(lease) = current {
            return if lease.user_id == user && lease.session_id == session {
                Ok(false)
            } else {
                Err("slot_taken")
            };
        }
        if self
            .0
            .values()
            .flatten()
            .any(|lease| lease.session_id == session)
        {
            return Err("not_slot_owner");
        }
        self.0.insert(
            slot.into(),
            Some(Lease {
                user_id: user.into(),
                session_id: session.into(),
                lease_id: uuid::Uuid::new_v4().to_string(),
                seq: 0,
                axis: 0,
                last_input: Instant::now(),
            }),
        );
        Ok(true)
    }

    pub fn release(
        &mut self,
        slot: &str,
        user: &str,
        session: &str,
        lease_id: &str,
    ) -> Result<bool, &'static str> {
        let current = self.0.get_mut(slot).ok_or("invalid_payload")?;
        let Some(lease) = current else {
            return Ok(false);
        };
        if lease.user_id != user || lease.session_id != session || lease.lease_id != lease_id {
            return Err("not_slot_owner");
        }
        *current = None;
        Ok(true)
    }

    pub fn depart(&mut self, session: &str) -> bool {
        let mut changed = false;
        for current in self.0.values_mut() {
            if current
                .as_ref()
                .is_some_and(|lease| lease.session_id == session)
            {
                *current = None;
                changed = true;
            }
        }
        changed
    }

    pub fn ready(&self) -> bool {
        !self.0.is_empty() && self.0.values().all(Option::is_some)
    }

    pub fn input(
        &mut self,
        user: &str,
        session: &str,
        input: &super::protocol::Input,
        axis: i8,
        now: Instant,
    ) -> Result<(), &'static str> {
        let lease = self
            .0
            .get_mut(&input.slot)
            .ok_or("invalid_payload")?
            .as_mut()
            .ok_or("not_slot_owner")?;
        if lease.user_id != user || lease.session_id != session || lease.lease_id != input.lease_id
        {
            return Err("not_slot_owner");
        }
        if input.seq > lease.seq {
            lease.seq = input.seq;
            lease.axis = axis;
            lease.last_input = now;
        }
        Ok(())
    }

    pub fn axes(&mut self, now: Instant) -> [i8; 2] {
        let mut axes = [0, 0];
        for (index, name) in ["left", "right"].iter().enumerate() {
            if let Some(Some(lease)) = self.0.get_mut(*name) {
                if now.saturating_duration_since(lease.last_input) >= Duration::from_millis(500) {
                    lease.axis = 0;
                }
                axes[index] = lease.axis;
            }
        }
        axes
    }
}
