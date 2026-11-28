use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
pub struct Command {
    pub channel_id: String,
    pub call_id: String,
    pub activity_id: Option<String>,
    pub request_id: String,
    pub op: String,
    pub data: Value,
}

pub fn result(command: &Command, error: Option<&str>) -> Value {
    let mut value = json!({"type":"activity_result", "channel_id":command.channel_id,
        "call_id":command.call_id, "request_id":command.request_id, "ok":error.is_none()});
    if let Some(id) = &command.activity_id {
        value["activity_id"] = json!(id);
    }
    if let Some(code) = error {
        value["error"] = json!({"code":code,"message":code.replace('_', " ")});
    }
    value
}

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
pub struct Input {
    pub channel_id: String,
    pub call_id: String,
    pub activity_id: String,
    pub slot: String,
    pub lease_id: String,
    pub seq: u64,
    pub data: Value,
}

pub fn input_error(input: &Input, code: &str) -> Value {
    json!({"type":"activity_result", "channel_id":input.channel_id, "call_id":input.call_id,
        "activity_id":input.activity_id, "ok":false,
        "error":{"code":code,"message":code.replace('_', " ")}})
}
