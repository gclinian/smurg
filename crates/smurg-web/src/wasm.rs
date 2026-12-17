//! The node for JavaScript. What to do comes back as an array of arrays: the word and its values, as
//! [`Out`] has them (`["binary", sock, Uint8Array]`).

use crate::node::{Config, In, Node, Out};
use js_sys::{Array, Uint8Array};
use smurg_proto::ids::UserId;
use smurg_proto::local::Account;
use wasm_bindgen::prelude::*;

/// A browser as a machine (see the crate's documentation).
#[wasm_bindgen]
pub struct WebNode {
    node: Node,
}

fn ms(now: f64) -> u64 {
    now.max(0.0) as u64
}

fn list(outs: Vec<Out>) -> Array {
    let sock = |s: u32| JsValue::from_f64(f64::from(s));
    outs.into_iter()
        .map(|o| {
            let items: Vec<JsValue> = match o {
                Out::Open { sock: s, path } => vec!["open".into(), sock(s), path.into()],
                Out::Close { sock: s } => vec!["close".into(), sock(s)],
                Out::Text { sock: s, text } => vec!["text".into(), sock(s), text.into()],
                Out::Binary { sock: s, data } => {
                    vec!["binary".into(), sock(s), Uint8Array::from(data.as_slice()).into()]
                }
                Out::Http {
                    id,
                    method,
                    path,
                    body,
                } => vec![
                    "http".into(),
                    sock(id),
                    method.into(),
                    path.into(),
                    body.map_or(JsValue::NULL, JsValue::from),
                ],
                Out::Line(l) => vec!["line".into(), l.into()],
                Out::Save(s) => vec!["save".into(), s.into()],
                Out::LoggedOut => vec!["logged-out".into()],
                Out::Replaced => vec!["replaced".into()],
            };
            JsValue::from(items.into_iter().collect::<Array>())
        })
        .collect()
}

#[wasm_bindgen]
impl WebNode {
    /// A node of an account at a relay, with what the last one kept.
    #[wasm_bindgen(constructor)]
    pub fn new(
        relay: String,
        user_id: String,
        name: String,
        email: String,
        saved: Option<String>,
        now: f64,
    ) -> Result<WebNode, JsError> {
        let account = Account {
            relay: relay.clone(),
            user_id: UserId::new(user_id).map_err(|e| JsError::new(&e.to_string()))?,
            name,
            email,
        };
        let node = Node::new(Config { relay, account }, saved.as_deref(), ms(now))
            .map_err(|e| JsError::new(&e.to_string()))?;
        Ok(WebNode { node })
    }

    /// The browser's machine id.
    #[wasm_bindgen(js_name = machineId)]
    pub fn machine_id(&self) -> String {
        self.node.machine_id().to_string()
    }

    /// Time passed.
    pub fn tick(&mut self, now: f64) -> Array {
        list(self.node.input(ms(now), In::Tick))
    }

    /// The browser is online again, or the page is in front again.
    pub fn wake(&mut self, now: f64) -> Array {
        list(self.node.input(ms(now), In::Wake))
    }

    /// A request line of the page.
    pub fn line(&mut self, now: f64, line: String) -> Array {
        list(self.node.input(ms(now), In::Line(line)))
    }

    /// A socket closed.
    pub fn closed(&mut self, now: f64, sock: u32) -> Array {
        list(self.node.input(ms(now), In::Closed { sock }))
    }

    /// A text message of a socket.
    pub fn text(&mut self, now: f64, sock: u32, text: String) -> Array {
        list(self.node.input(ms(now), In::Text { sock, text }))
    }

    /// A binary message of a socket.
    pub fn binary(&mut self, now: f64, sock: u32, data: Vec<u8>) -> Array {
        list(self.node.input(ms(now), In::Binary { sock, data }))
    }

    /// The answer of an HTTP request; status 0 when there was none.
    pub fn http(&mut self, now: f64, id: u32, status: u16, body: String) -> Array {
        list(self.node.input(ms(now), In::Http { id, status, body }))
    }
}
