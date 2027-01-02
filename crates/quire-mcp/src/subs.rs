// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::protocol::{META_SUBSCRIPTION, modern_result};

pub type Sink = Arc<dyn Fn(Value) + Send + Sync>;

#[derive(Clone)]
pub struct UriVisibility(pub Arc<dyn Fn(&str) -> bool + Send + Sync>);

impl UriVisibility {
    pub fn all() -> Self {
        Self(Arc::new(|_| true))
    }

    pub fn sees(&self, uri: &str) -> bool {
        (self.0)(uri)
    }
}

impl std::fmt::Debug for UriVisibility {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UriVisibility")
    }
}

pub const MAX_URIS: usize = 200;
const MAX_LEGACY_URIS: usize = MAX_URIS * 5;
pub const DEBOUNCE: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    pub tools: bool,
    pub resources_list: bool,
    pub uris: Vec<String>,
}

impl Filter {
    pub fn from_params(params: &Value) -> Self {
        let n = params.get("notifications").cloned().unwrap_or_default();
        let mut uris: Vec<String> = n
            .get("resourceSubscriptions")
            .and_then(Value::as_array)
            .map_or_default(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect());
        uris.dedup();
        uris.truncate(MAX_URIS);
        Self {
            tools: n.get("toolsListChanged").and_then(Value::as_bool).unwrap_or(false),
            resources_list: n.get("resourcesListChanged").and_then(Value::as_bool).unwrap_or(false),
            uris,
        }
    }

    pub fn agreed(&self) -> Value {
        let mut o = serde_json::Map::new();
        if self.tools {
            o.insert("toolsListChanged".into(), true.into());
        }
        if self.resources_list {
            o.insert("resourcesListChanged".into(), true.into());
        }
        if !self.uris.is_empty() {
            o.insert("resourceSubscriptions".into(), json!(self.uris));
        }
        Value::Object(o)
    }
}

struct Sub {
    handle: u64,
    conn: u64,
    listen_request: Option<Value>,
    tools: bool,
    resources_list: bool,
    uris: HashSet<String>,
    sink: Sink,
    sees: UriVisibility,
}

impl Sub {
    fn note(&self, method: &str, mut params: Value) -> Value {
        if let Some(id) = &self.listen_request {
            params["_meta"] = json!({ META_SUBSCRIPTION: id });
        }
        json!({ "jsonrpc": "2.0", "method": method, "params": params })
    }

    fn watches(&self, uri: &str) -> bool {
        self.uris.contains(uri) || self.uris.iter().any(|u| u.split('?').next() == Some(uri))
    }
}

#[derive(Default)]
pub struct Subscriptions {
    subs: Mutex<Vec<Sub>>,
    due: Mutex<HashMap<String, Instant>>,
    next: AtomicU64,
}

impl Subscriptions {
    fn subs(&self) -> std::sync::MutexGuard<'_, Vec<Sub>> {
        self.subs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn conn(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn listen(&self, conn: u64, id: Value, filter: &Filter, sink: Sink, sees: UriVisibility) -> u64 {
        let handle = self.conn();
        let mut filter = filter.clone();
        filter.uris.retain(|u| sees.sees(u));
        let sub = Sub {
            handle,
            conn,
            listen_request: Some(id),
            tools: filter.tools,
            resources_list: filter.resources_list,
            uris: filter.uris.iter().cloned().collect(),
            sink,
            sees,
        };
        (sub.sink)(sub.note("notifications/subscriptions/acknowledged", json!({ "notifications": filter.agreed() })));
        self.subs().push(sub);
        handle
    }

    pub fn subscribe_legacy(&self, conn: u64, uri: &str, sink: Sink, sees: UriVisibility) -> bool {
        if !sees.sees(uri) {
            return false;
        }
        let mut subs = self.subs();
        if let Some(s) = subs.iter_mut().find(|s| s.conn == conn && s.listen_request.is_none()) {
            if s.uris.len() < MAX_LEGACY_URIS {
                s.uris.insert(uri.to_string());
            }
            return true;
        }
        let handle = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        subs.push(Sub {
            handle,
            conn,
            listen_request: None,
            tools: false,
            resources_list: false,
            uris: HashSet::from([uri.to_string()]),
            sink,
            sees,
        });
        true
    }

    pub fn unsubscribe_legacy(&self, conn: u64, uri: &str) {
        for s in self.subs().iter_mut().filter(|s| s.conn == conn && s.listen_request.is_none()) {
            s.uris.remove(uri);
        }
    }

    pub fn cancel(&self, conn: u64, id: &Value) -> bool {
        let mut subs = self.subs();
        let before = subs.len();
        subs.retain(|s| !(s.conn == conn && s.listen_request.as_ref() == Some(id)));
        subs.len() != before
    }

    pub fn remove(&self, handle: u64) {
        self.subs().retain(|s| s.handle != handle);
    }

    pub fn close_conn(&self, conn: u64) {
        let gone: Vec<Sub> = {
            let mut subs = self.subs();
            let (gone, keep) = std::mem::take(&mut *subs).into_iter().partition(|s| s.conn == conn);
            *subs = keep;
            gone
        };
        for s in gone {
            if let Some(id) = &s.listen_request {
                let result = modern_result(json!({ "_meta": { META_SUBSCRIPTION: id } }));
                (s.sink)(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
            }
        }
    }

    pub fn any(&self) -> bool {
        !self.subs().is_empty()
    }

    pub fn changed(&self, uri: &str, now: Instant) {
        if !self.subs().iter().any(|s| s.watches(uri)) {
            return;
        }
        self.due.lock().unwrap_or_else(PoisonError::into_inner).entry(uri.to_string()).or_insert(now + DEBOUNCE);
    }

    pub fn flush(&self, now: Instant) {
        let ready: Vec<String> = {
            let mut due = self.due.lock().unwrap_or_else(PoisonError::into_inner);
            let ready: Vec<String> = due.iter().filter(|(_, t)| **t <= now).map(|(u, _)| u.clone()).collect();
            for u in &ready {
                due.remove(u);
            }
            ready
        };
        if ready.is_empty() {
            return;
        }
        let subs = self.subs();
        for uri in ready {
            for s in subs.iter().filter(|s| s.sees.sees(&uri)) {
                for watched in s.uris.iter().filter(|w| w.as_str() == uri || w.split('?').next() == Some(uri.as_str())) {
                    (s.sink)(s.note("notifications/resources/updated", json!({ "uri": watched })));
                }
            }
        }
    }

    pub fn resources_list_changed(&self, uris: &[String]) {
        for s in self.subs().iter().filter(|s| s.resources_list && uris.iter().any(|u| s.sees.sees(u))) {
            (s.sink)(s.note("notifications/resources/list_changed", json!({})));
        }
    }

    pub fn tools_changed(&self) {
        for s in self.subs().iter().filter(|s| s.tools) {
            (s.sink)(s.note("notifications/tools/list_changed", json!({})));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink() -> (Sink, Arc<Mutex<Vec<Value>>>) {
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = Arc::clone(&got);
        (Arc::new(move |v| g.lock().unwrap().push(v)), got)
    }

    #[test]
    fn acknowledges_then_notifies_debounced() {
        let subs = Subscriptions::default();
        let (s, got) = sink();
        let f = Filter::from_params(
            &json!({"notifications": {"toolsListChanged": true, "promptsListChanged": true, "resourceSubscriptions": ["quire://note/A.md"]}}),
        );
        let conn = subs.conn();
        subs.listen(conn, json!(7), &f, s, UriVisibility::all());
        let ack = got.lock().unwrap()[0].clone();
        assert_eq!(ack["method"], "notifications/subscriptions/acknowledged");
        assert_eq!(ack["params"]["_meta"][META_SUBSCRIPTION], 7);
        assert_eq!(
            ack["params"]["notifications"],
            json!({"toolsListChanged": true, "resourceSubscriptions": ["quire://note/A.md"]}),
            "prompts are dropped"
        );
        let t0 = Instant::now();
        subs.changed("quire://note/A.md", t0);
        subs.changed("quire://note/A.md", t0 + Duration::from_millis(100));
        subs.changed("quire://note/B.md", t0);
        subs.flush(t0 + Duration::from_millis(100));
        assert_eq!(got.lock().unwrap().len(), 1, "debounced");
        subs.flush(t0 + DEBOUNCE);
        let n = got.lock().unwrap().clone();
        assert_eq!(n.len(), 2, "one update for A, none for B");
        assert_eq!(n[1]["params"]["uri"], "quire://note/A.md");
        subs.tools_changed();
        subs.resources_list_changed(&["quire://note/C.md".into()]);
        assert_eq!(got.lock().unwrap().len(), 3, "not subscribed to the resource list");
        subs.close_conn(conn);
        let last = got.lock().unwrap().last().cloned().unwrap();
        assert_eq!(last["id"], 7);
        assert_eq!(last["result"]["resultType"], "complete");
        assert!(!subs.any());
    }

    #[test]
    fn hidden_uris_are_neither_subscribed_nor_announced() {
        let subs = Subscriptions::default();
        let (s, got) = sink();
        let hidden = Arc::new(Mutex::new(vec!["quire://note/Private/".to_string()]));
        let h = Arc::clone(&hidden);
        let sees = UriVisibility(Arc::new(move |u: &str| !h.lock().unwrap().iter().any(|x| u.starts_with(x.as_str()))));
        let conn = subs.conn();
        assert!(!subs.subscribe_legacy(conn, "quire://note/Private/diary.md", Arc::clone(&s), sees.clone()), "refused");
        let f = Filter::from_params(&json!({"notifications": {"resourcesListChanged": true,
            "resourceSubscriptions": ["quire://note/Private/diary.md", "quire://note/A.md"]}}));
        subs.listen(conn, json!(1), &f, s, sees);
        let ack = got.lock().unwrap()[0].clone();
        assert_eq!(ack["params"]["notifications"]["resourceSubscriptions"], json!(["quire://note/A.md"]));
        let t0 = Instant::now();
        subs.changed("quire://note/Private/diary.md", t0);
        subs.flush(t0 + DEBOUNCE);
        subs.resources_list_changed(&["quire://note/Private/new.md".into()]);
        assert_eq!(got.lock().unwrap().len(), 1, "nothing about the private note");
        hidden.lock().unwrap().push("quire://note/A.md".into());
        subs.changed("quire://note/A.md", t0);
        subs.flush(t0 + DEBOUNCE);
        assert_eq!(got.lock().unwrap().len(), 1, "A.md was hidden after subscribing");
        subs.resources_list_changed(&["quire://note/B.md".into()]);
        assert_eq!(got.lock().unwrap().len(), 2, "visible changes are announced");
    }

    #[test]
    fn legacy_subscriptions_and_cancel() {
        let subs = Subscriptions::default();
        let (s, got) = sink();
        let conn = subs.conn();
        assert!(subs.subscribe_legacy(conn, "quire://note/A.md?section=Undo", Arc::clone(&s), UriVisibility::all()));
        subs.changed("quire://note/A.md", Instant::now());
        subs.flush(Instant::now() + DEBOUNCE);
        let n = got.lock().unwrap()[0].clone();
        assert_eq!(n["params"], json!({"uri": "quire://note/A.md?section=Undo"}), "no subscription id for legacy clients");
        subs.unsubscribe_legacy(conn, "quire://note/A.md?section=Undo");
        subs.listen(conn, json!("s1"), &Filter { tools: true, ..Filter::default() }, s, UriVisibility::all());
        assert!(subs.cancel(conn, &json!("s1")));
        assert!(!subs.cancel(conn, &json!("s1")));
        let many = Filter::from_params(
            &json!({"notifications": {"resourceSubscriptions": (0..300).map(|i| format!("u{i}")).collect::<Vec<_>>()}}),
        );
        assert_eq!(many.uris.len(), MAX_URIS);
    }
}
