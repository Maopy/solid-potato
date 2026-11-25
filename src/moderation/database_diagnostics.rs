//! Diagnostics for SQLite failures; never include SQL values or live content.
use anyhow::Result;
use serde_json::json;
use std::{
    collections::{HashMap, VecDeque},
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Instant,
};

#[derive(Clone)]
struct Activity {
    path: PathBuf,
    operation: &'static str,
    started: Instant,
    ended: Option<Instant>,
}
#[derive(Default)]
struct Registry {
    next: u64,
    active: HashMap<u64, Activity>,
    recent: VecDeque<Activity>,
}
static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
static LOG_WRITER: Mutex<()> = Mutex::new(());
fn registry() -> &'static Mutex<Registry> {
    REGISTRY.get_or_init(|| Mutex::new(Registry::default()))
}

pub(crate) struct Operation {
    id: u64,
    path: PathBuf,
    operation: &'static str,
    started: Instant,
}
impl Operation {
    pub(crate) fn start(path: &Path, operation: &'static str) -> Self {
        let started = Instant::now();
        let mut registry = registry().lock().unwrap_or_else(|e| e.into_inner());
        registry.next = registry.next.wrapping_add(1);
        let id = registry.next;
        registry.active.insert(
            id,
            Activity {
                path: path.to_path_buf(),
                operation,
                started,
                ended: None,
            },
        );
        Self {
            id,
            path: path.to_path_buf(),
            operation,
            started,
        }
    }
    pub(crate) fn finish<T>(&self, result: &Result<T>) {
        let Some(error) = result.as_ref().err() else {
            return;
        };
        let Some(sqlite) = error
            .chain()
            .find_map(|e| e.downcast_ref::<rusqlite::Error>())
        else {
            return;
        };
        let (code, extended) = match sqlite {
            rusqlite::Error::SqliteFailure(info, _) => {
                (Some(info.extended_code & 255), Some(info.extended_code))
            }
            _ => (None, None),
        };
        let now = Instant::now();
        let registry = registry().lock().unwrap_or_else(|e| e.into_inner());
        let related: Vec<_> = registry.active.iter().filter(|(id, a)| **id != self.id && a.path == self.path)
            .map(|(_, a)| json!({"operation":a.operation,"state":"active","duration_ms":now.duration_since(a.started).as_millis()}))
            .chain(registry.recent.iter().filter(|a| a.path == self.path && a.ended.is_some_and(|end| end >= self.started))
            .map(|a| json!({"operation":a.operation,"state":"completed_during_failure","duration_ms":a.ended.unwrap().duration_since(a.started).as_millis()})))
            .collect();
        drop(registry);
        let record = json!({"time":chrono::Utc::now().to_rfc3339(),"version":env!("CARGO_PKG_VERSION"),"process_id":std::process::id(),"database":self.path,"operation":self.operation,"duration_ms":now.duration_since(self.started).as_millis(),"sqlite_code":code,"sqlite_extended_code":extended,"sqlite_error_kind":format!("{:?}", sqlite.sqlite_error_code()),"concurrent_operations":related});
        let Some(parent) = self.path.parent() else {
            return;
        };
        let log = parent.join("database-errors.jsonl");
        let _writer = LOG_WRITER.lock().unwrap_or_else(|e| e.into_inner());
        let write = || -> std::io::Result<()> {
            let mut file = OpenOptions::new().create(true).append(true).open(&log)?;
            if file.metadata()?.len() >= 2 * 1024 * 1024 {
                return Err(std::io::Error::other("diagnostic log size limit reached"));
            }
            file.write_all(format!("{record}\n").as_bytes())
        };
        if let Err(error) = write() {
            eprintln!(
                "database diagnostic log unavailable ({}): {}",
                log.display(),
                error
            );
        }
    }
}
impl Drop for Operation {
    fn drop(&mut self) {
        let mut registry = registry().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut activity) = registry.active.remove(&self.id) {
            activity.ended = Some(Instant::now());
            registry.recent.push_back(activity);
            while registry.recent.len() > 256 {
                registry.recent.pop_front();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn records_extended_lock_error_and_overlapping_operations_without_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite3");
        let first = rusqlite::Connection::open(&path).unwrap();
        first
            .execute_batch("CREATE TABLE t(x); BEGIN IMMEDIATE;")
            .unwrap();
        let second = rusqlite::Connection::open(&path).unwrap();
        second.busy_timeout(std::time::Duration::ZERO).unwrap();
        let _speech = Operation::start(&path, "speech_transcripts");
        let operation = Operation::start(&path, "append");
        let result: Result<()> = second
            .execute("INSERT INTO t VALUES('private-message')", [])
            .map(|_| ())
            .map_err(Into::into);
        assert!(result.is_err());
        operation.finish(&result);
        let log = std::fs::read_to_string(dir.path().join("database-errors.jsonl")).unwrap();
        let record: serde_json::Value = serde_json::from_str(&log).unwrap();
        assert_eq!(record["sqlite_code"], 5);
        assert_eq!(record["sqlite_extended_code"], 5);
        assert_eq!(record["operation"], "append");
        assert_eq!(
            record["concurrent_operations"][0]["operation"],
            "speech_transcripts"
        );
        assert!(!log.contains("private-message"));
        first.execute_batch("ROLLBACK").unwrap();
    }
}
