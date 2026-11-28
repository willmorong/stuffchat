use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Chunk {
    stroke_id: String,
    chunk_index: u32,
    color: String,
    width: f64,
    points: Vec<[f64; 2]>,
    done: bool,
}

#[derive(Serialize)]
struct Stroke {
    stroke_id: String,
    user_id: String,
    session_id: String,
    color: String,
    width: f64,
    points: Vec<[f64; 2]>,
    done: bool,
    next_chunk_index: u32,
}

#[derive(Default)]
pub struct Paint {
    strokes: Vec<Stroke>,
    points: usize,
    bytes: usize,
}
impl Paint {
    pub fn snapshot(&self) -> Value {
        json!({"strokes": self.strokes})
    }
    pub fn stroke(
        &mut self,
        user: &str,
        session: &str,
        data: Value,
    ) -> Result<Value, &'static str> {
        let chunk: Chunk = serde_json::from_value(data).map_err(|_| "invalid_payload")?;
        if uuid::Uuid::parse_str(&chunk.stroke_id).is_err()
            || chunk.points.len() > 256
            || (chunk.points.is_empty() && !chunk.done)
            || !chunk.width.is_finite()
            || chunk.width <= 0.0
            || chunk.width > 100.0
            || chunk.color.len() != 7
            || !chunk.color.starts_with('#')
            || !chunk.color[1..].bytes().all(|b| b.is_ascii_hexdigit())
            || chunk.points.iter().flatten().any(|v| !v.is_finite())
        {
            return Err("invalid_payload");
        }
        let existing = self
            .strokes
            .iter()
            .position(|s| s.stroke_id == chunk.stroke_id);
        match existing {
            Some(i) => {
                let s = &self.strokes[i];
                if s.session_id != session
                    || s.user_id != user
                    || s.done
                    || s.next_chunk_index != chunk.chunk_index
                    || s.color != chunk.color
                    || s.width != chunk.width
                {
                    return Err("invalid_payload");
                }
            }
            None if chunk.chunk_index != 0 => return Err("invalid_payload"),
            None => {}
        }
        let value = serde_json::to_value(&chunk).unwrap();
        // Conservative accounting includes per-stroke metadata and JSON delimiters.
        let growth = serde_json::to_vec(&chunk.points).unwrap().len()
            + if existing.is_none() { 512 } else { 1 };
        if self.points + chunk.points.len() > 20_000
            || self.bytes + growth > 1024 * 1024
            || (existing.is_none() && self.strokes.len() >= 2000)
        {
            return Err("limit_reached");
        }
        self.points += chunk.points.len();
        self.bytes += growth;
        if let Some(i) = existing {
            let s = &mut self.strokes[i];
            s.points.extend(chunk.points);
            s.done = chunk.done;
            s.next_chunk_index += 1;
        } else {
            self.strokes.push(Stroke {
                stroke_id: chunk.stroke_id,
                user_id: user.into(),
                session_id: session.into(),
                color: chunk.color,
                width: chunk.width,
                points: chunk.points,
                done: chunk.done,
                next_chunk_index: 1,
            });
        }
        Ok(value)
    }
    pub fn depart(&mut self, session: &str) -> bool {
        let mut changed = false;
        for stroke in &mut self.strokes {
            if stroke.session_id == session && !stroke.done {
                stroke.done = true;
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(id: &str, index: u32, points: Value) -> Value {
        json!({"stroke_id":id,"chunk_index":index,"color":"#123abc","width":2,"points":points,"done":false})
    }

    #[test]
    fn chunks_require_author_session_order_and_fixed_style_without_mutating_on_failure() {
        let mut paint = Paint::default();
        let id = uuid::Uuid::new_v4().to_string();
        paint
            .stroke("user", "session", chunk(&id, 0, json!([[1, 2]])))
            .unwrap();
        let before = paint.snapshot();
        for (user, session, data) in [
            ("user", "other-session", chunk(&id, 1, json!([[3, 4]]))),
            ("other-user", "session", chunk(&id, 1, json!([[3, 4]]))),
            ("user", "session", chunk(&id, 0, json!([[3, 4]]))),
            ("user", "session", chunk(&id, 2, json!([[3, 4]]))),
            ("user", "session", {
                let mut v = chunk(&id, 1, json!([[3, 4]]));
                v["width"] = json!(3);
                v
            }),
            ("user", "session", {
                let mut v = chunk(&id, 1, json!([[3, 4]]));
                v["color"] = json!("#ffffff");
                v
            }),
        ] {
            assert_eq!(paint.stroke(user, session, data), Err("invalid_payload"));
            assert_eq!(paint.snapshot(), before);
        }
        let other_id = uuid::Uuid::new_v4().to_string();
        paint
            .stroke(
                "user",
                "other-session",
                chunk(&other_id, 0, json!([[5, 6]])),
            )
            .unwrap();
        let mut final_chunk = chunk(&id, 1, json!([[3, 4]]));
        final_chunk["done"] = json!(true);
        paint.stroke("user", "session", final_chunk).unwrap();
        let strokes = paint.snapshot()["strokes"].as_array().unwrap().clone();
        assert_eq!(strokes[0]["stroke_id"], id);
        assert_eq!(strokes[1]["stroke_id"], other_id);
        assert_eq!(strokes[0]["points"], json!([[1.0, 2.0], [3.0, 4.0]]));
        assert_eq!(
            paint.stroke("user", "session", chunk(&id, 2, json!([[7, 8]]))),
            Err("invalid_payload")
        );
    }

    #[test]
    fn invalid_and_oversized_chunks_leave_document_unchanged() {
        let id = uuid::Uuid::new_v4().to_string();
        let valid = chunk(&id, 0, json!([[0, 0]]));
        let mut paint = Paint::default();
        for (key, value) in [
            ("stroke_id", json!("invalid")),
            ("chunk_index", json!(1)),
            ("points", json!([])),
            ("points", json!(vec![[0, 0]; 257])),
            ("points", json!([[null, 0]])),
            ("points", json!([[0, 0, 0]])),
            ("width", json!(0)),
            ("width", json!(-1)),
            ("width", json!(101)),
            ("color", json!("#gggggg")),
            ("color", json!("1234567")),
            ("extra", json!(true)),
        ] {
            let mut invalid = valid.clone();
            invalid[key] = value;
            assert_eq!(
                paint.stroke("user", "session", invalid),
                Err("invalid_payload"),
                "field {key}"
            );
            assert_eq!(paint.snapshot(), json!({"strokes":[]}));
        }
    }

    #[test]
    fn point_and_serialized_document_limits_reject_growth_atomically() {
        let id = uuid::Uuid::new_v4().to_string();
        let mut paint = Paint::default();
        for index in 0..78 {
            paint
                .stroke(
                    "user",
                    "session",
                    chunk(&id, index, json!(vec![[0, 0]; 256])),
                )
                .unwrap();
        }
        paint
            .stroke("user", "session", chunk(&id, 78, json!(vec![[0, 0]; 32])))
            .unwrap();
        let before = paint.snapshot();
        assert_eq!(
            paint.stroke("user", "session", chunk(&id, 79, json!([[0, 0]]))),
            Err("limit_reached")
        );
        assert_eq!(paint.snapshot(), before);
        assert!(serde_json::to_vec(&before).unwrap().len() <= 1024 * 1024);

        let mut paint = Paint::default();
        let mut reached_limit = false;
        for _ in 0..2100 {
            let data = chunk(
                &uuid::Uuid::new_v4().to_string(),
                0,
                json!([[1.7976931348623157e308, -1.7976931348623157e308]]),
            );
            match paint.stroke("user", "session", data) {
                Ok(_) => {}
                Err(error) => {
                    assert_eq!(error, "limit_reached");
                    reached_limit = true;
                    break;
                }
            }
        }
        assert!(reached_limit);
        assert!(serde_json::to_vec(&paint.snapshot()).unwrap().len() <= 1024 * 1024);
    }
}
