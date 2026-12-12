//! The local API's line protocol as the shell speaks it (DESIGN.md section 11): one JSON object per line.
//!
//! - Request `{id, op, params, auth}`, and `via` for a request another computer of the owner's account is to
//!   run; the shell adds `id` and the owner `auth`, the webview gives `op`, `params` and `via`.
//! - Response `{id, ok: true, result}` or `{id, ok: false, error: {code, message}}`.
//! - Event `{event, data}`.
//! - A response or event line that came from another computer carries `via` (its machine id) next to these
//!   fields; the shell matches responses by id as always and forwards events whole.
//!
//! The shell passes params, results and event data through as JSON values: the types live in `smurg-proto` and
//! the webview's generated TypeScript, and the shell never needs to understand them.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// The error the webview gets when a request fails: the daemon's own `{code, message}`, or one the shell makes
/// (`daemon_not_running`, `unavailable`, `bad_request`, `decode`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
}

impl ErrorBody {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
        }
    }
}

/// One line the daemon wrote.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerLine {
    /// A response to the request with this id.
    Response {
        id: Value,
        outcome: Result<Value, ErrorBody>,
    },
    /// An event, kept whole (`{event, data}`) so the webview sees exactly what the daemon sent.
    Event(Value),
}

/// Op names are short dotted lower-case words (`session.attach`); anything else is refused before it is sent.
pub fn valid_op(op: &str) -> bool {
    !op.is_empty()
        && op.len() <= 64
        && op
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'.' || b == b'_')
}

/// A machine id is exactly 32 lowercase hex characters (`MachineId` in `smurg-proto`). The webview's `via` is
/// checked against this before it is written, so nothing else can reach the request line through it.
pub fn valid_machine_id(machine: &str) -> bool {
    machine.len() == 32
        && machine
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A request id is a number or a string (`RequestId`); the key under which the shell waits for its response.
pub fn id_key(id: &Value) -> Option<String> {
    match id {
        Value::String(s) => Some(format!("s:{s}")),
        Value::Number(n) => Some(format!("n:{n}")),
        _ => None,
    }
}

/// The request line, newline included. `via` (another computer's machine id, already checked with
/// [`valid_machine_id`]) is written only when given.
pub fn encode_request(id: &Value, op: &str, params: Value, owner_token: &str, via: Option<&str>) -> String {
    let params = match params {
        Value::Null => Value::Object(Map::new()),
        other => other,
    };
    let mut request = json!({ "id": id, "op": op, "params": params, "auth": { "owner": owner_token } });
    if let (Some(via), Value::Object(fields)) = (via, &mut request) {
        fields.insert("via".to_owned(), Value::String(via.to_owned()));
    }
    let mut line = request.to_string();
    line.push('\n');
    line
}

/// Reads one line. `None` for a blank line; an error for anything that is neither a response nor an event.
pub fn parse_server_line(line: &str) -> Result<Option<ServerLine>, String> {
    let line = line.trim_end_matches(['\n', '\r']);
    if line.trim().is_empty() {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(line).map_err(|e| format!("not JSON: {e}"))?;
    let Value::Object(object) = &value else {
        return Err("not a JSON object".to_owned());
    };
    if object.contains_key("event") {
        if !object.get("event").is_some_and(Value::is_string) {
            return Err("event name is not a string".to_owned());
        }
        return Ok(Some(ServerLine::Event(value)));
    }
    let id = object
        .get("id")
        .cloned()
        .ok_or("neither a response (id) nor an event")?;
    let ok = object
        .get("ok")
        .and_then(Value::as_bool)
        .ok_or("response without a boolean `ok`")?;
    let outcome = if ok {
        Ok(object.get("result").cloned().unwrap_or(Value::Object(Map::new())))
    } else {
        let error = object
            .get("error")
            .and_then(|e| serde_json::from_value::<ErrorBody>(e.clone()).ok())
            .unwrap_or_else(|| ErrorBody::new("internal", "the daemon answered ok: false without an error"));
        Err(error)
    };
    Ok(Some(ServerLine::Response { id, outcome }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_has_exactly_the_envelope_fields() {
        let line = encode_request(
            &json!("app-1"),
            "session.list",
            json!({"machine": null}),
            "tok",
            None,
        );
        assert!(line.ends_with('\n'));
        assert_eq!(line.matches('\n').count(), 1);
        let v: Value = serde_json::from_str(&line).unwrap_or_default();
        assert_eq!(
            v,
            json!({"id": "app-1", "op": "session.list", "params": {"machine": null}, "auth": {"owner": "tok"}})
        );
    }

    #[test]
    fn null_params_become_an_empty_object() {
        let v: Value = serde_json::from_str(&encode_request(&json!(7), "status", Value::Null, "t", None))
            .unwrap_or_default();
        assert_eq!(v["params"], json!({}));
        assert_eq!(v["id"], json!(7));
    }

    #[test]
    fn parses_responses_and_events() {
        assert_eq!(
            parse_server_line("{\"id\":\"a\",\"ok\":true,\"result\":{\"x\":1}}\n"),
            Ok(Some(ServerLine::Response {
                id: json!("a"),
                outcome: Ok(json!({"x": 1}))
            }))
        );
        assert_eq!(
            parse_server_line(r#"{"id":3,"ok":false,"error":{"code":"forbidden","message":"no"}}"#),
            Ok(Some(ServerLine::Response {
                id: json!(3),
                outcome: Err(ErrorBody::new("forbidden", "no"))
            }))
        );
        assert_eq!(
            parse_server_line(r#"{"event":"inbox","data":{"items":[]}}"#),
            Ok(Some(ServerLine::Event(
                json!({"event": "inbox", "data": {"items": []}})
            )))
        );
        assert_eq!(parse_server_line("  \r\n"), Ok(None));
        assert!(parse_server_line("[1]").is_err());
        assert!(parse_server_line(r#"{"id":1}"#).is_err());
        assert!(parse_server_line("nope").is_err());
    }

    #[test]
    fn ok_false_without_error_is_still_an_error() {
        let parsed = parse_server_line(r#"{"id":1,"ok":false}"#);
        assert!(matches!(
            parsed,
            Ok(Some(ServerLine::Response { outcome: Err(_), .. }))
        ));
    }

    #[test]
    fn via_is_written_only_when_given() {
        let machine = "0123456789abcdef0123456789abcdef";
        let line = encode_request(&json!("app-2"), "status", Value::Null, "tok", Some(machine));
        assert_eq!(line.matches('\n').count(), 1);
        let v: Value = serde_json::from_str(&line).unwrap_or_default();
        assert_eq!(
            v,
            json!({"id": "app-2", "op": "status", "params": {}, "auth": {"owner": "tok"}, "via": machine})
        );
    }

    #[test]
    fn machine_ids() {
        assert!(valid_machine_id("0123456789abcdef0123456789abcdef"));
        for bad in [
            "",
            "0123456789abcdef",
            "0123456789ABCDEF0123456789abcdef",
            "0123456789abcdef0123456789abcdeg",
            "0123456789abcdef0123456789abcdef0",
            "0123456789abcdef0123456789abcde\n",
            "0123456789abcdef\",\"auth\":{}}\n{\"x",
            "0123456789abcdef 123456789abcdef",
        ] {
            assert!(!valid_machine_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn responses_and_events_from_another_computer_parse_as_usual() {
        let machine = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            parse_server_line(&format!(
                r#"{{"id":"a","ok":true,"result":{{}},"via":"{machine}"}}"#
            )),
            Ok(Some(ServerLine::Response {
                id: json!("a"),
                outcome: Ok(json!({}))
            }))
        );
        let event = json!({"via": machine, "event": "sessions", "data": {"sessions": []}});
        assert_eq!(
            parse_server_line(&event.to_string()),
            Ok(Some(ServerLine::Event(event)))
        );
    }

    #[test]
    fn op_names() {
        assert!(valid_op("session.attach"));
        assert!(valid_op("status"));
        assert!(!valid_op(""));
        assert!(!valid_op("Session"));
        assert!(!valid_op("a b"));
        assert!(!valid_op("x\n"));
    }

    #[test]
    fn id_keys_distinguish_numbers_and_strings() {
        assert_ne!(id_key(&json!(1)), id_key(&json!("1")));
        assert_eq!(id_key(&json!(null)), None);
    }
}
