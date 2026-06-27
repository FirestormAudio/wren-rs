//! DAP message construction + accessors. Only the subset wren-dap uses.

use std::sync::atomic::{AtomicI64, Ordering};

use serde_json::{json, Value};

/// Monotonic source of outgoing message `seq` numbers.
pub struct Seq(AtomicI64);

impl Seq {
    pub fn new() -> Self {
        Seq(AtomicI64::new(1))
    }
    /// Next `seq` (1, 2, 3, ...).
    pub fn next(&self) -> i64 {
        self.0.fetch_add(1, Ordering::SeqCst)
    }
}

impl Default for Seq {
    fn default() -> Self {
        Self::new()
    }
}

/// A success response to `request` with `body`, stamped with the next `seq`.
pub fn response_with_seq(seq: &Seq, request: &Value, body: Value) -> Value {
    json!({
        "seq": seq.next(),
        "type": "response",
        "request_seq": req_seq(request),
        "command": req_command(request),
        "success": true,
        "body": body,
    })
}

/// A failure response to `request`.
pub fn error_response(seq: &Seq, request: &Value, message: &str) -> Value {
    json!({
        "seq": seq.next(),
        "type": "response",
        "request_seq": req_seq(request),
        "command": req_command(request),
        "success": false,
        "message": message,
    })
}

/// An event with `body`, stamped with the next `seq`.
pub fn event(seq: &Seq, event: &str, body: Value) -> Value {
    json!({
        "seq": seq.next(),
        "type": "event",
        "event": event,
        "body": body,
    })
}

pub fn req_command(request: &Value) -> &str {
    request["command"].as_str().unwrap_or("")
}

pub fn req_seq(request: &Value) -> i64 {
    request["seq"].as_i64().unwrap_or(0)
}

pub fn req_arguments(request: &Value) -> &Value {
    &request["arguments"]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_success_response_echoing_command_and_seq() {
        let request = serde_json::json!({"seq": 7, "type": "request", "command": "threads"});
        let seq = Seq::new();
        let resp = response_with_seq(&seq, &request, serde_json::json!({"threads": []}));
        assert_eq!(resp["type"], "response");
        assert_eq!(resp["request_seq"], 7);
        assert_eq!(resp["command"], "threads");
        assert_eq!(resp["success"], true);
        assert_eq!(resp["body"]["threads"], serde_json::json!([]));
        assert!(resp["seq"].as_i64().unwrap() >= 1);
    }

    #[test]
    fn builds_event_with_increasing_seq() {
        let seq = Seq::new();
        let e1 = event(&seq, "initialized", Value::Null);
        let e2 = event(&seq, "terminated", serde_json::json!({}));
        assert_eq!(e1["type"], "event");
        assert_eq!(e1["event"], "initialized");
        assert!(e2["seq"].as_i64().unwrap() > e1["seq"].as_i64().unwrap());
    }

    #[test]
    fn reads_request_fields() {
        let request = serde_json::json!({"seq": 3, "type": "request", "command": "launch",
            "arguments": {"program": "x.wren"}});
        assert_eq!(req_command(&request), "launch");
        assert_eq!(req_seq(&request), 3);
        assert_eq!(req_arguments(&request)["program"], "x.wren");
    }
}
