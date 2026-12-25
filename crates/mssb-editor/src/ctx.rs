//! Application state shared by every route (Python server/context.py and
//! jobs.py): the Store for the selected game, background jobs, the cached
//! catalog.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};

use mssb_core::cancel::Cancel;
use mssb_core::catalog;
use mssb_core::store::Store;
use serde_json::{json, Map, Value};

use crate::undo::History;

/// No game is selected, or it could not be opened.
#[derive(Debug)]
pub struct NoGame(pub String);

impl std::fmt::Display for NoGame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoGame {}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Default for Ctx {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Ctx {
    /// The open game. Reads share it; anything that changes the game takes the
    /// write side (Python's write_lock).
    store: RwLock<Option<Store>>,
    store_error: Mutex<String>,
    catalog: Mutex<Option<Arc<Value>>>,
    pub jobs: Jobs,
    history: Mutex<History>,
}

pub type StoreRead<'a> = RwLockReadGuard<'a, Option<Store>>;
pub type StoreWrite<'a> = RwLockWriteGuard<'a, Option<Store>>;

impl Ctx {
    pub fn new() -> Ctx {
        let c = Ctx {
            store: RwLock::new(None),
            store_error: Mutex::new(String::new()),
            catalog: Mutex::new(None),
            jobs: Jobs::default(),
            history: Mutex::new(History::default()),
        };
        c.load_store();
        c
    }

    /// (Re)opens the configured game.
    pub fn load_store(&self) {
        let mut w = self.write();
        Self::load_into(self, &mut w);
    }

    /// (Re)opens the configured game while the caller holds the write lock.
    pub fn load_into(&self, w: &mut StoreWrite<'_>) {
        self.invalidate();
        **w = None; // let the old store's memory go before the new one loads
        match Store::open(None, None, None) {
            Ok(s) => {
                **w = Some(s);
                lock(&self.store_error).clear();
            }
            Err(e) => *lock(&self.store_error) = format!("{e:#}"),
        }
    }

    pub fn read(&self) -> StoreRead<'_> {
        self.store.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn write(&self) -> StoreWrite<'_> {
        self.store.write().unwrap_or_else(|e| e.into_inner())
    }

    /// What can be undone. Taken after the store, never the other way round.
    pub fn history(&self) -> std::sync::MutexGuard<'_, History> {
        lock(&self.history)
    }

    pub fn store_error(&self) -> String {
        lock(&self.store_error).clone()
    }

    pub fn invalidate(&self) {
        *lock(&self.catalog) = None;
    }

    /// The catalog of the open game, built once.
    pub fn catalog(&self, st: &Store) -> Arc<Value> {
        let mut c = lock(&self.catalog);
        if let Some(v) = c.as_ref() {
            return v.clone();
        }
        let mut made = catalog::build_catalog(&st.entries);
        made.names.extend(crate::routes::sounds::page_names(st));
        let v = Arc::new(
            serde_json::to_value(made).unwrap_or_else(|_| json!({"categories": [], "names": {}})),
        );
        *c = Some(v.clone());
        v
    }

    /// The error a route reports when no game is open.
    pub fn no_game(&self) -> NoGame {
        let e = self.store_error();
        NoGame(if e.is_empty() {
            "no game selected".into()
        } else {
            e
        })
    }
}

/// One background job (Python Job).
pub struct Job {
    pub id: String,
    pub kind: String,
    cancel: Arc<Cancel>,
    state: Mutex<JobState>,
}

struct JobState {
    state: &'static str,
    progress: f64,
    note: String,
    error: Option<String>,
    result: Value,
    fields: Map<String, Value>,
}

impl Job {
    pub fn set_progress(&self, done: u64, total: u64) {
        lock(&self.state).progress = done as f64 / total.max(1) as f64;
    }

    pub fn set_note(&self, note: &str) {
        lock(&self.state).note = note.to_string();
    }

    /// Changes one of the job's extra fields (the build log).
    pub fn with_field(&self, k: &str, f: impl FnOnce(&mut Value)) {
        let mut s = lock(&self.state);
        let v = s.fields.entry(k.to_string()).or_insert(Value::Null);
        f(v);
    }

    /// Asks the job to stop. It ends as "stopped", unless it finishes first.
    pub fn stop(&self) {
        self.cancel.stop();
    }

    pub fn running(&self) -> bool {
        lock(&self.state).state == "running"
    }

    pub fn to_json(&self) -> Value {
        let s = lock(&self.state);
        let mut m = Map::new();
        m.insert("id".into(), json!(self.id));
        m.insert("kind".into(), json!(self.kind));
        m.insert("state".into(), json!(s.state));
        m.insert("progress".into(), json!(s.progress));
        m.insert("note".into(), json!(s.note));
        m.insert("error".into(), json!(s.error));
        m.insert("result".into(), s.result.clone());
        for (k, v) in &s.fields {
            m.insert(k.clone(), v.clone());
        }
        Value::Object(m)
    }
}

/// The job registry (Python Jobs): work runs on its own thread.
#[derive(Default)]
pub struct Jobs {
    jobs: Mutex<VecDeque<Arc<Job>>>,
    next: AtomicU64,
}

impl Jobs {
    /// Runs `work(job)` on a thread; its value becomes the job's result.
    pub fn start<F>(&self, kind: &str, fields: Map<String, Value>, work: F) -> Arc<Job>
    where
        F: FnOnce(&Job) -> anyhow::Result<Value> + Send + 'static,
    {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let job = Arc::new(Job {
            id: format!("{:016x}{:016x}", stamp as u64, n),
            kind: kind.to_string(),
            cancel: Arc::default(),
            state: Mutex::new(JobState {
                state: "running",
                progress: 0.0,
                note: String::new(),
                error: None,
                result: Value::Null,
                fields,
            }),
        });
        {
            let mut jobs = lock(&self.jobs);
            jobs.push_back(job.clone());
            // keep the registry small
            if jobs.len() > 200 {
                let drop = jobs.len() - 100;
                jobs.drain(..drop);
            }
        }
        let j = job.clone();
        std::thread::Builder::new()
            .name(format!("job-{kind}"))
            .spawn(move || {
                j.cancel.attach();
                let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&j)));
                let mut s = lock(&j.state);
                match out {
                    Ok(Ok(v)) => {
                        s.result = v;
                        s.state = "done";
                        s.progress = 1.0;
                    }
                    Ok(Err(_)) if j.cancel.stopped() => s.state = "stopped",
                    Ok(Err(e)) => {
                        s.state = "error";
                        s.error = Some(format!("{e:#}"));
                    }
                    Err(_) => {
                        s.state = "error";
                        s.error = Some("the job stopped unexpectedly".into());
                    }
                }
            })
            .expect("spawning a job thread");
        job
    }

    pub fn get(&self, id: &str) -> Option<Arc<Job>> {
        lock(&self.jobs).iter().find(|j| j.id == id).cloned()
    }

    /// The most recent job of a kind.
    pub fn find(&self, kind: &str) -> Option<Arc<Job>> {
        lock(&self.jobs)
            .iter()
            .rev()
            .find(|j| j.kind == kind)
            .cloned()
    }
}
