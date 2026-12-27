//! Serial, event-driven Core client. The UI sends only cheap snapshots of
//! persistent ropes. Encoding, process startup and all I/O happen here.
use super::process::Process;
use super::wire::{self, Delta};
use crate::core_tools::{Fault, Tools};
use gpui_kit::component::input::Rope;
use lsp_types::Diagnostic;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, SyncSender},
};
use std::thread;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_secs(4);
const DEADLINE: Duration = Duration::from_secs(20);
const IDLE: Duration = Duration::from_secs(90);
pub(super) const MAX_ISSUES: usize = 200;

pub(super) struct Overlay {
    pub uri: String,
    pub text: Rope,
    pub version: i32,
    pub delta: Option<Delta>,
}

pub(super) struct Snapshot {
    pub generation: u64,
    pub refresh: u64,
    pub docs: Vec<Overlay>,
}

impl Snapshot {
    fn find(&self, uri: &str) -> Option<&Overlay> {
        self.docs.iter().find(|d| d.uri == uri)
    }

    fn matches(&self, versions: &Value) -> bool {
        versions.as_object().is_some_and(|map| {
            map.len() == self.docs.len()
                && self
                    .docs
                    .iter()
                    .all(|d| map.get(&d.uri).and_then(Value::as_i64) == Some(d.version.into()))
        })
    }

    fn send(&self, process: &Process, previous: Option<&Self>) -> Result<(), Fault> {
        let mut notified = false;
        if let Some(old) = previous {
            for doc in &old.docs {
                if self.find(&doc.uri).is_none() {
                    notified = true;
                    process.send(
                        "textDocument/didClose",
                        json!({"textDocument":{"uri":doc.uri}}),
                        None,
                    )?;
                }
            }
        }
        for doc in &self.docs {
            let id = json!({"uri":doc.uri,"version":doc.version});
            if let Some(old) = previous.and_then(|s| s.find(&doc.uri)) {
                if doc.version == old.version {
                    continue;
                }
                let change = doc
                    .delta
                    .filter(|d| d.base == old.version)
                    .and_then(|d| d.change(&old.text, &doc.text))
                    .unwrap_or_else(|| json!({"text":doc.text.to_string()}));
                process.send(
                    "textDocument/didChange",
                    json!({"textDocument":id,"contentChanges":[change]}),
                    None,
                )?;
            } else {
                let mut open = id;
                open["languageId"] = "litrity".into();
                open["text"] = doc.text.to_string().into();
                process.send("textDocument/didOpen", json!({"textDocument":open}), None)?;
            }
            notified = true;
        }
        // Opening and closing a tab in a single debounce interval can leave
        // the same document versions but a new UI generation. Republish it.
        if !notified || previous.is_some_and(|s| s.refresh != self.refresh) {
            process.send(
                "workspace/didChangeConfiguration",
                json!({"settings":{}}),
                None,
            )?;
        }
        Ok(())
    }
}

pub(super) struct Query {
    pub method: &'static str,
    pub uri: String,
    pub offset: usize,
    pub keywords: bool,
    pub reply: async_channel::Sender<Value>,
}

// Keep at most one live request per feature, including during the handshake.
// A background hover must never evict a completion, definition or call tip.
const FEATURES: usize = 4;
const SIGNATURE: usize = 2;
const HOVER: usize = 3;

#[derive(Default)]
struct Queries([Option<Query>; FEATURES]);

impl Queries {
    fn merge(&mut self, changed: bool, query: Option<Query>) {
        if changed {
            self.0 = Default::default();
        }
        if let Some(query) = query {
            let slot = match query.method {
                "textDocument/definition" => 0,
                "textDocument/completion" => 1,
                "textDocument/signatureHelp" => SIGNATURE,
                "textDocument/hover" => HOVER,
                _ => return,
            };
            self.0[slot] = Some(query);
        }
    }
}

struct Pending {
    id: u64,
    reply: async_channel::Sender<Value>,
    keywords: bool,
}

pub(super) enum Event {
    Status(Result<String, Fault>),
    Issues {
        generation: u64,
        path: PathBuf,
        diagnostics: Vec<Diagnostic>,
    },
}

pub(super) enum Command {
    Sync(Arc<Snapshot>, Option<Query>),
    Message(u64, Value),
    Lost(u64),
    Resolved(Result<Tools, Fault>),
    Stop,
}

pub(super) struct Handle {
    tx: SyncSender<Command>,
    stop: Arc<AtomicBool>,
    watcher: thread::Thread,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.watcher.unpark();
        let _ = self.tx.try_send(Command::Stop);
    }
}

impl Handle {
    pub fn start(
        app: PathBuf,
        selected: Option<PathBuf>,
        root: PathBuf,
    ) -> Result<(Self, async_channel::Receiver<Event>), Fault> {
        let uri = wire::file_uri(&root).ok_or(Fault::Invalid)?;
        let (events, incoming) = async_channel::bounded(64);
        let (tx, rx) = mpsc::sync_channel(64);
        let stop = Arc::new(AtomicBool::new(false));
        // Probe the trusted installation independently. Even a slow mount
        // cannot queue interactive requests behind manifest or binary reads.
        let watch_stop = stop.clone();
        let changes = tx.clone();
        let watcher = thread::Builder::new()
            .name("studio-core-watch".into())
            .spawn(move || {
                let mut previous = None;
                while !watch_stop.load(Ordering::Acquire) {
                    let current = Tools::resolve(&app, selected.as_deref()).and_then(|tools| {
                        tools
                            .analysis
                            .then_some(tools)
                            .ok_or(Fault::Incompatible)?
                            .pin(&app)
                    });
                    if previous.as_ref() != Some(&current) {
                        if changes.send(Command::Resolved(current.clone())).is_err() {
                            break;
                        }
                        previous = Some(current);
                    }
                    thread::park_timeout(POLL);
                }
            })
            .map_err(|_| Fault::Disconnected)?;
        let handle = Self {
            watcher: watcher.thread().clone(),
            tx: tx.clone(),
            stop: stop.clone(),
        };
        thread::Builder::new()
            .name("studio-analysis".into())
            .spawn(move || {
                let mut worker = Worker {
                    tx,
                    events,
                    initial: Queries::default(),
                    root,
                    uri,
                    serial: 0,
                    latest: None,
                    session: None,
                    last_tools: None,
                    last_activity: Instant::now(),
                };
                while !stop.load(Ordering::Acquire) {
                    let result = match rx.recv_timeout(POLL) {
                        Ok(Command::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Ok(Command::Resolved(tools)) => worker.resolved(tools),
                        Ok(Command::Sync(snapshot, query)) => worker.update(snapshot, query),
                        Ok(Command::Message(serial, v)) if worker.current(serial) => {
                            worker.message(v)
                        }
                        Ok(Command::Lost(serial)) if worker.current(serial) => {
                            Err(Fault::Disconnected)
                        }
                        Ok(_) => continue,
                        Err(mpsc::RecvTimeoutError::Timeout) => worker.maintenance(),
                    };
                    if let Err(error) = result {
                        worker.session = None;
                        let _ = worker.events.send_blocking(Event::Status(Err(error)));
                    }
                }
            })
            .map_err(|_| Fault::Disconnected)?;
        Ok((handle, incoming))
    }
    pub fn sync(&self, snapshot: Arc<Snapshot>, query: Option<Query>) -> bool {
        self.tx.try_send(Command::Sync(snapshot, query)).is_ok()
    }
}

#[derive(PartialEq, Eq)]
enum Phase {
    Greeting,
    Initializing,
    Ready,
}

struct Session {
    process: Process,
    phase: Phase,
    sent: Option<Arc<Snapshot>>,
    queued: Queries,
    pending: [Option<Pending>; FEATURES],
    supported: [bool; FEATURES],
    next: u64,
    since: Instant,
    waiting: bool,
    keywords: Vec<String>,
}

impl Session {
    fn flush(&mut self, latest: &Arc<Snapshot>) -> Result<(), Fault> {
        if self.phase != Phase::Ready {
            return Ok(());
        }
        let changed = self
            .sent
            .as_ref()
            .is_none_or(|old| old.generation != latest.generation);
        for (key, slot) in self.pending.iter_mut().enumerate() {
            if (changed
                || self.queued.0[key].is_some()
                || slot.as_ref().is_some_and(|q| q.reply.is_closed()))
                && let Some(p) = slot.take()
            {
                self.process
                    .send("$/cancelRequest", json!({"id":p.id}), None)?;
            }
        }
        if changed {
            latest.send(&self.process, self.sent.as_deref())?;
            self.sent = Some(latest.clone());
            self.since = Instant::now();
            self.waiting = true;
        }
        for (key, slot) in self.queued.0.iter_mut().enumerate() {
            let Some(q) = slot.take() else { continue };
            if q.reply.is_closed() || !self.supported[key] {
                continue;
            }
            let Some(doc) = latest.find(&q.uri) else {
                continue;
            };
            let Some(pos) = wire::position(&doc.text, q.offset) else {
                continue;
            };
            self.next += 1;
            self.process.send(
                q.method,
                json!({"textDocument":{"uri":q.uri},"position":pos}),
                Some(self.next),
            )?;
            self.pending[key] = Some(Pending {
                id: self.next,
                reply: q.reply,
                keywords: q.keywords,
            });
            self.since = Instant::now();
        }
        Ok(())
    }
}

struct Worker {
    tx: SyncSender<Command>,
    events: async_channel::Sender<Event>,
    initial: Queries,
    root: PathBuf,
    uri: String,
    serial: u64,
    latest: Option<Arc<Snapshot>>,
    session: Option<Session>,
    last_tools: Option<Result<Tools, Fault>>,
    last_activity: Instant,
}

impl Worker {
    fn current(&self, serial: u64) -> bool {
        self.session.is_some() && self.serial == serial
    }

    fn maintenance(&mut self) -> Result<(), Fault> {
        if self.session.as_ref().is_some_and(|s| {
            (s.phase != Phase::Ready || s.pending.iter().any(Option::is_some) || s.waiting)
                && s.since.elapsed() > DEADLINE
        }) {
            return Err(Fault::Disconnected);
        }
        if self.last_activity.elapsed() >= IDLE {
            self.session = None;
        }
        Ok(())
    }

    fn resolved(&mut self, tools: Result<Tools, Fault>) -> Result<(), Fault> {
        self.session = None;
        self.last_tools = Some(tools);
        let Some(snapshot) = self.latest.clone() else {
            return Ok(());
        };
        let requests = std::mem::take(&mut self.initial);
        self.update(snapshot.clone(), None)?;
        for query in requests.0.into_iter().flatten() {
            self.update(snapshot.clone(), Some(query))?;
        }
        Ok(())
    }

    fn connect(&mut self) -> Result<(), Fault> {
        if self.session.is_some() {
            return Ok(());
        }
        let tools = self
            .last_tools
            .as_ref()
            .ok_or(Fault::Missing)?
            .as_ref()
            .map_err(|e| *e)?;
        self.serial += 1;
        self.last_activity = Instant::now();
        self.session = Some(Session {
            process: Process::start(tools, &self.tx, self.serial)
                .map_err(|_| Fault::Disconnected)?,
            phase: Phase::Greeting,
            sent: None,
            queued: Queries::default(),
            pending: Default::default(),
            supported: [true, true, false, false],
            next: 0,
            since: Instant::now(),
            waiting: false,
            keywords: Vec::new(),
        });
        Ok(())
    }

    fn update(&mut self, snapshot: Arc<Snapshot>, query: Option<Query>) -> Result<(), Fault> {
        self.last_activity = Instant::now();
        let changed = self
            .latest
            .as_ref()
            .is_none_or(|old| old.generation != snapshot.generation);
        self.latest = Some(snapshot.clone());
        if self.last_tools.is_none() {
            self.initial.merge(changed, query);
            return Ok(());
        }
        self.connect()?;
        let session = self.session.as_mut().ok_or(Fault::Disconnected)?;
        session.queued.merge(changed, query);
        session.flush(&snapshot)
    }

    fn message(&mut self, mut value: Value) -> Result<(), Fault> {
        let latest = self.latest.as_ref().ok_or(Fault::Invalid)?;
        let session = self.session.as_mut().ok_or(Fault::Disconnected)?;
        if session.phase == Phase::Greeting {
            if value["studio"] != 1 || value["analysis"] != 1 {
                return Err(Fault::Incompatible);
            }
            if let Some(words) = value["keywords"].as_array() {
                session.keywords = words
                    .iter()
                    .take(256)
                    .filter_map(|v| v.as_str())
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() < 64
                            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    })
                    .map(String::from)
                    .collect();
            }
            session.phase = Phase::Initializing;
            return session.process.send(
                "initialize",
                json!({"rootUri":self.uri,"capabilities":{
                    "general":{"positionEncodings":["utf-16"]}
                }}),
                Some(0),
            );
        }
        if value["jsonrpc"] != "2.0" {
            return Err(Fault::Incompatible);
        }
        if session.phase == Phase::Initializing {
            let caps = &value["result"]["capabilities"];
            if value["id"] != 0
                || caps["positionEncoding"] != "utf-16"
                || caps["textDocumentSync"]["change"] != 2
                || !caps["completionProvider"].is_object()
                || caps["definitionProvider"] != true
            {
                return Err(Fault::Incompatible);
            }
            // New features negotiate independently with replaceable compilers.
            session.supported[SIGNATURE] = caps["signatureHelpProvider"].is_object();
            session.supported[HOVER] =
                caps["hoverProvider"] == true || caps["hoverProvider"].is_object();
            session.process.send("initialized", json!({}), None)?;
            session.phase = Phase::Ready;
            if let Some(Ok(tools)) = &self.last_tools {
                let _ = self
                    .events
                    .send_blocking(Event::Status(Ok(tools.label().to_owned())));
            }
            return session.flush(latest);
        }
        if let Some(id) = value["id"].as_u64() {
            if let Some(Pending {
                reply, keywords, ..
            }) = session
                .pending
                .iter_mut()
                .find(|entry| entry.as_ref().is_some_and(|p| p.id == id))
                .and_then(Option::take)
            {
                let mut result = value["result"].take();
                if keywords && value.get("error").is_none() {
                    // A new file may have no semantic snapshot yet. The optional
                    // lexical catalog still belongs to the connected Core.
                    if result.is_null() {
                        result = Value::Array(Vec::new());
                    }
                    let items = if result.is_object() {
                        result["items"].as_array_mut()
                    } else {
                        result.as_array_mut()
                    };
                    if let Some(items) = items {
                        items.extend(
                            session
                                .keywords
                                .iter()
                                .map(|s| json!({"label":s,"kind":14})),
                        );
                    }
                }
                let _ = reply.try_send(result);
            }
            return Ok(());
        }
        if value["method"] != "textDocument/publishDiagnostics" {
            return Ok(());
        }
        let params = &mut value["params"];
        if !latest.matches(&params["litritySnapshotVersions"]) {
            return Ok(());
        }
        let Some(uri) = params["uri"].as_str() else {
            return Ok(());
        };
        if let Some(doc) = latest.find(uri)
            && params["version"] != doc.version
        {
            return Ok(());
        }
        let Some(path) = wire::local_path(&self.root, uri) else {
            return Ok(());
        };
        session.waiting = false;
        let Some(array) = params["diagnostics"].as_array_mut() else {
            return Ok(());
        };
        let diagnostics = array
            .iter_mut()
            .take(MAX_ISSUES)
            .filter_map(|v| {
                // No links, commands or unbounded related-data trees enter the UI.
                if let Some(obj) = v.as_object_mut() {
                    obj.retain(|k, _| {
                        matches!(
                            k.as_str(),
                            "range" | "code" | "message" | "severity" | "source"
                        )
                    });
                }
                let mut d: Diagnostic = serde_json::from_value(v.take()).ok()?;
                if d.message.len() > 4096 {
                    d.message.truncate(d.message.floor_char_boundary(4096));
                }
                Some(d)
            })
            .collect();
        let _ = self.events.send_blocking(Event::Issues {
            generation: latest.generation,
            path,
            diagnostics,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_requests_replace_only_their_own_kind() {
        let mut slots = Queries::default();
        let mut receivers = Vec::new();
        for method in [
            "textDocument/completion",
            "textDocument/signatureHelp",
            "textDocument/definition",
            "textDocument/hover",
            "textDocument/hover",
        ] {
            let (reply, receiver) = async_channel::bounded(1);
            slots.merge(
                false,
                Some(Query {
                    method,
                    uri: "file:///a.lits".into(),
                    offset: 5,
                    keywords: false,
                    reply,
                }),
            );
            receivers.push(receiver);
        }
        assert!(receivers[3].is_closed());
        assert!(receivers[..3].iter().all(|rx| !rx.is_closed()));
        assert!(!receivers[4].is_closed());
        slots.merge(true, None);
        assert!(receivers.iter().all(|rx| rx.is_closed()));
    }

    #[test]
    fn a_result_must_match_every_open_buffer() {
        let snap = Snapshot {
            generation: 2,
            refresh: 0,
            docs: ["a", "b"]
                .into_iter()
                .enumerate()
                .map(|(i, uri)| Overlay {
                    uri: uri.to_string(),
                    text: Rope::from("x"),
                    version: i as i32 + 1,
                    delta: None,
                })
                .collect(),
        };
        assert!(snap.matches(&json!({"a":1,"b":2})));
        for wrong in [
            json!({"a":1,"b":1}),
            json!({"b":2}),
            json!({"a":1,"b":2,"extra":1}),
            Value::Null,
        ] {
            assert!(!snap.matches(&wrong));
        }
    }
}
