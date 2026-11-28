mod paint;
mod pong;
pub mod protocol;
mod slots;
use paint::Paint;
use pong::Pong;
use protocol::Command;
use serde_json::{Value, json};
use slots::Slots;
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct ActivityManager {
    calls: HashMap<String, Call>,
}
struct Call {
    id: String,
    active: Option<Activity>,
}
struct Activity {
    id: String,
    user: String,
    session: String,
    revision: u64,
    module: Module,
    slots: Slots,
    last_tick: Instant,
    last_publish: Instant,
    accumulator: Duration,
}
enum Module {
    Paint(Paint),
    Pong(Pong),
}
impl Activity {
    fn snapshot(&self) -> Value {
        let (kind, state) = match &self.module {
            Module::Paint(paint) => ("paint", paint.snapshot()),
            Module::Pong(pong) => ("pong", pong.snapshot()),
        };
        json!({"activity_id":self.id,"kind":kind,
            "started_by":{"user_id":self.user,"session_id":self.session},"host":null,
            "slots":self.slots,"revision":self.revision,"state":state})
    }
    fn players_changed(&mut self) {
        if let Module::Pong(pong) = &mut self.module {
            pong.set_players(self.slots.ready());
            self.last_tick = Instant::now();
            self.accumulator = Duration::ZERO;
        }
    }
}
impl ActivityManager {
    pub fn join(&mut self, channel: &str) -> Value {
        self.calls.entry(channel.into()).or_insert_with(|| Call {
            id: uuid::Uuid::new_v4().to_string(),
            active: None,
        });
        self.snapshot(channel).unwrap()
    }
    pub fn snapshot(&self, channel: &str) -> Option<Value> {
        let call = self.calls.get(channel)?;
        Some(
            json!({"type":"activity_state", "channel_id":channel, "call_id":call.id,
            "active":call.active.as_ref().map(Activity::snapshot)}),
        )
    }
    pub fn depart(&mut self, channel: &str, session: &str, empty: bool) -> Option<Value> {
        if empty {
            self.calls.remove(channel);
            return None;
        }
        let a = self.calls.get_mut(channel)?.active.as_mut()?;
        let changed = match &mut a.module {
            Module::Paint(paint) => paint.depart(session),
            Module::Pong(_) => a.slots.depart(session),
        };
        if !changed {
            return None;
        }
        a.players_changed();
        a.revision += 1;
        self.snapshot(channel)
    }
    pub fn command(
        &mut self,
        user: &str,
        session: &str,
        c: &Command,
    ) -> Result<Value, &'static str> {
        let call = self.calls.get_mut(&c.channel_id).ok_or("stale_call")?;
        if call.id != c.call_id {
            return Err("stale_call");
        }
        if !c.data.is_object() {
            return Err("invalid_payload");
        }
        if c.op != "start" && c.op != "sync" {
            if call.active.as_ref().map(|a| a.id.as_str()) != c.activity_id.as_deref()
                || call.active.is_none()
            {
                return Err("activity_not_found");
            }
        }
        if matches!(
            c.op.as_str(),
            "sync" | "stop" | "paint.clear" | "pong.reset"
        ) && c.data != json!({})
        {
            return Err("invalid_payload");
        }
        match c.op.as_str() {
            "start" => {
                if call.active.is_some() {
                    return Err("activity_active");
                }
                if c.data["config"] != json!({}) {
                    return Err("invalid_payload");
                }
                let (module, slots) = match c.data["kind"].as_str() {
                    Some("paint") => (Module::Paint(Paint::default()), Slots::default()),
                    Some("pong") => (Module::Pong(Pong::default()), Slots::pong()),
                    _ => return Err("unknown_kind"),
                };
                call.active = Some(Activity {
                    id: uuid::Uuid::new_v4().to_string(),
                    user: user.into(),
                    session: session.into(),
                    revision: 1,
                    module,
                    slots,
                    last_tick: Instant::now(),
                    last_publish: Instant::now(),
                    accumulator: Duration::ZERO,
                });
            }
            "sync" => {}
            "stop" => {
                call.active = None;
            }
            "paint.clear" => {
                let a = call.active.as_mut().unwrap();
                let Module::Paint(paint) = &mut a.module else {
                    return Err("invalid_payload");
                };
                *paint = Paint::default();
                a.revision += 1;
            }
            "paint.stroke" => {
                let a = call.active.as_mut().unwrap();
                let Module::Paint(paint) = &mut a.module else {
                    return Err("invalid_payload");
                };
                let data = paint.stroke(user, session, c.data.clone())?;
                let base = a.revision;
                a.revision += 1;
                return Ok(
                    json!({"type":"activity_event","channel_id":c.channel_id,"call_id":call.id,
                    "activity_id":a.id,"name":"paint.stroke","base_revision":base,"revision":a.revision,"data":data}),
                );
            }
            "claim" | "release" => {
                let a = call.active.as_mut().unwrap();
                let slot = c.data["slot"].as_str().ok_or("invalid_payload")?;
                let changed = if c.op == "claim" {
                    a.slots.claim(slot, user, session)?
                } else {
                    let lease = c.data["lease_id"].as_str().ok_or("invalid_payload")?;
                    a.slots.release(slot, user, session, lease)?
                };
                if changed {
                    a.players_changed();
                    a.revision += 1;
                }
            }
            "pong.reset" => {
                let a = call.active.as_mut().unwrap();
                let Module::Pong(pong) = &mut a.module else {
                    return Err("invalid_payload");
                };
                pong.reset(a.slots.ready());
                a.last_tick = Instant::now();
                a.accumulator = Duration::ZERO;
                a.revision += 1;
            }
            _ => return Err("invalid_payload"),
        }
        Ok(self.snapshot(&c.channel_id).unwrap())
    }
    pub fn input(
        &mut self,
        user: &str,
        session: &str,
        input: &protocol::Input,
        now: Instant,
    ) -> Result<(), &'static str> {
        let call = self.calls.get_mut(&input.channel_id).ok_or("stale_call")?;
        if call.id != input.call_id {
            return Err("stale_call");
        }
        let a = call
            .active
            .as_mut()
            .filter(|a| a.id == input.activity_id)
            .ok_or("activity_not_found")?;
        if !matches!(a.module, Module::Pong(_)) {
            return Err("invalid_payload");
        }
        let axis = input.data["axis"]
            .as_i64()
            .filter(|axis| (-1..=1).contains(axis))
            .ok_or("invalid_payload")?;
        if input.seq == 0 || input.data.as_object().map(|o| o.len()) != Some(1) {
            return Err("invalid_payload");
        }
        a.slots.input(user, session, input, axis as i8, now)
    }

    pub fn tick(&mut self, now: Instant) -> Vec<(String, Value)> {
        let mut changed = Vec::new();
        let step = Duration::from_secs_f64(1.0 / 60.0);
        for (channel, call) in &mut self.calls {
            let Some(a) = &mut call.active else {
                continue;
            };
            let Module::Pong(pong) = &mut a.module else {
                continue;
            };
            let axes = a.slots.axes(now);
            let elapsed = now.saturating_duration_since(a.last_tick);
            a.last_tick = now;
            if !pong.is_running() {
                a.accumulator = Duration::ZERO;
                continue;
            }
            // Drop excess catch-up work after a stall instead of speeding up the game.
            a.accumulator = (a.accumulator + elapsed).min(step * 5);
            while a.accumulator >= step {
                pong.step(axes);
                a.accumulator -= step;
            }
            if now.saturating_duration_since(a.last_publish) >= Duration::from_millis(50)
                || !pong.is_running()
            {
                a.last_publish = now;
                a.revision += 1;
                changed.push(channel.clone());
            }
        }
        changed
            .into_iter()
            .map(|channel| {
                let snapshot = self.snapshot(&channel).unwrap();
                (channel, snapshot)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(snapshot: &Value, op: &str, data: Value) -> Command {
        Command {
            channel_id: snapshot["channel_id"].as_str().unwrap().into(),
            call_id: snapshot["call_id"].as_str().unwrap().into(),
            activity_id: snapshot["active"]["activity_id"]
                .as_str()
                .map(str::to_owned),
            request_id: uuid::Uuid::new_v4().to_string(),
            op: op.into(),
            data,
        }
    }

    #[test]
    fn lifecycle_rejects_stale_ids_and_preserves_call_until_last_departure() {
        let mut manager = ActivityManager::default();
        let empty = manager.join("room");
        assert!(empty["active"].is_null());
        let start = command(&empty, "start", json!({"kind":"paint","config":{}}));
        let active = manager.command("user", "session", &start).unwrap();
        assert_eq!(
            manager.command("other", "other-session", &start),
            Err("activity_active")
        );
        assert_eq!(manager.join("room"), active);
        assert!(manager.depart("room", "session", false).is_none());
        assert_eq!(manager.snapshot("room").unwrap(), active);

        let stop = command(&active, "stop", json!({}));
        assert!(manager.command("other", "other-session", &stop).unwrap()["active"].is_null());
        let replacement = manager.command("other", "other-session", &start).unwrap();
        assert_ne!(
            replacement["active"]["activity_id"],
            active["active"]["activity_id"]
        );
        assert_eq!(
            manager.command("user", "session", &stop),
            Err("activity_not_found")
        );
        assert_eq!(manager.snapshot("room").unwrap(), replacement);

        manager.depart("room", "other-session", true);
        assert!(manager.snapshot("room").is_none());
        let next_call = manager.join("room");
        assert_ne!(next_call["call_id"], empty["call_id"]);
        assert_eq!(
            manager.command("user", "session", &start),
            Err("stale_call")
        );
        assert_eq!(manager.snapshot("room").unwrap(), next_call);
    }

    #[test]
    fn paint_revisions_advance_only_for_accepted_changes_and_finalize_departed_session() {
        let mut manager = ActivityManager::default();
        let empty = manager.join("room");
        let active = manager
            .command(
                "user",
                "first",
                &command(&empty, "start", json!({"kind":"paint","config":{}})),
            )
            .unwrap();
        let mut stroke = command(
            &active,
            "paint.stroke",
            json!({
                "stroke_id":uuid::Uuid::new_v4().to_string(), "chunk_index":0,
                "color":"#aAbBcC", "width":2, "points":[[1,2]], "done":false
            }),
        );
        let delta = manager.command("user", "first", &stroke).unwrap();
        assert_eq!(delta["base_revision"], active["active"]["revision"]);
        assert_eq!(delta["revision"], 2);
        let snapshot = manager.snapshot("room").unwrap();
        assert_eq!(
            manager.command("user", "first", &stroke),
            Err("invalid_payload")
        );
        assert_eq!(manager.snapshot("room").unwrap(), snapshot);
        assert_eq!(
            manager
                .command("user", "second", &command(&active, "sync", json!({})))
                .unwrap(),
            snapshot
        );
        assert!(manager.depart("room", "second", false).is_none());
        let finalized = manager.depart("room", "first", false).unwrap();
        assert_eq!(finalized["active"]["revision"], 3);
        assert_eq!(finalized["active"]["state"]["strokes"][0]["done"], true);
        stroke.data["chunk_index"] = json!(1);
        assert_eq!(
            manager.command("user", "first", &stroke),
            Err("invalid_payload")
        );
        let cleared = manager
            .command(
                "user",
                "second",
                &command(&active, "paint.clear", json!({})),
            )
            .unwrap();
        assert_eq!(cleared["active"]["revision"], 4);
        assert_eq!(cleared["active"]["state"]["strokes"], json!([]));
    }
}
