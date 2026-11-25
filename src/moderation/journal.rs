use super::engine::Audit;
use super::fill::FillAudit;
use super::protocol::ProbeEvent;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub struct ProbeJournal {
    connection: Arc<Mutex<Connection>>,
    path: std::path::PathBuf,
}

impl ProbeJournal {
    pub fn open(path: &Path) -> Result<Self> {
        let diagnostic = super::database_diagnostics::Operation::start(path, "open");
        let result = (|| {
            let connection =
                Connection::open(path).context("opening separate moderation probe journal")?;
            connection.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA busy_timeout=5000;
             PRAGMA synchronous=NORMAL;
             PRAGMA max_page_count=2147483646;
             PRAGMA wal_autocheckpoint=100;
             CREATE TABLE IF NOT EXISTS like_periods (
                 room TEXT NOT NULL, every_minutes INTEGER NOT NULL, period_ms INTEGER NOT NULL,
                 PRIMARY KEY(room,every_minutes,period_ms)
             );
             CREATE TABLE IF NOT EXISTS raw_messages (
                 run_id TEXT NOT NULL, connection_id TEXT NOT NULL, seq INTEGER NOT NULL,
                 capture_id TEXT NOT NULL, captured_at_ms INTEGER NOT NULL,
                 channel TEXT NOT NULL, category TEXT NOT NULL, encoding TEXT NOT NULL,
                 part INTEGER NOT NULL, parts INTEGER NOT NULL, data TEXT NOT NULL,
                 received_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
                 PRIMARY KEY(run_id, connection_id, seq)
             );
             CREATE INDEX IF NOT EXISTS raw_messages_capture ON raw_messages(run_id,connection_id,capture_id,part);
             CREATE TABLE IF NOT EXISTS probe_events (
                 run_id TEXT NOT NULL, connection_id TEXT NOT NULL,
                 seq INTEGER NOT NULL, event_json TEXT NOT NULL,
                 received_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
                 PRIMARY KEY(run_id, connection_id, seq)
             );
             CREATE TABLE IF NOT EXISTS speech_transcripts (
                 id INTEGER PRIMARY KEY, run_id TEXT NOT NULL, connection_id TEXT NOT NULL,
                 start_ms INTEGER NOT NULL, end_ms INTEGER NOT NULL, text TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS speech_transcripts_room_time ON speech_transcripts(run_id,connection_id,end_ms);
             CREATE TABLE IF NOT EXISTS preview_audits (
                 id INTEGER PRIMARY KEY, run_id TEXT NOT NULL, connection_id TEXT NOT NULL,
                 audit_json TEXT NOT NULL,
                 received_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
             );
             CREATE TABLE IF NOT EXISTS candidate_draft_audits (
                 id INTEGER PRIMARY KEY, run_id TEXT NOT NULL, connection_id TEXT NOT NULL,
                 audit_json TEXT NOT NULL,
                 received_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
             );
             CREATE TABLE IF NOT EXISTS delivery_audits (
                 run_id TEXT NOT NULL, connection_id TEXT NOT NULL, action_id TEXT NOT NULL,
                 audit_json TEXT NOT NULL,
                 received_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
                 PRIMARY KEY(run_id,connection_id,action_id)
             );
             CREATE TABLE IF NOT EXISTS fill_audits (
                 id INTEGER PRIMARY KEY, run_id TEXT NOT NULL, connection_id TEXT NOT NULL,
                 audit_json TEXT NOT NULL,
                 received_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
             );",
        )?;
            super::retention::initialize(&connection)?;
            Ok(Self {
                connection: Arc::new(Mutex::new(connection)),
                path: path.to_path_buf(),
            })
        })();
        diagnostic.finish(&result);
        result
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn claim_like_period(
        &mut self,
        room: &str,
        every_minutes: u32,
        period_ms: i64,
    ) -> Result<bool> {
        let diagnostic =
            super::database_diagnostics::Operation::start(&self.path, "claim_like_period");
        let result = (|| {
            let db = self
                .connection
                .lock()
                .map_err(|_| anyhow::anyhow!("journal connection lock poisoned"))?;
            let changed = db.execute(
                "INSERT OR IGNORE INTO like_periods(room,every_minutes,period_ms) VALUES(?1,?2,?3)",
                params![room, every_minutes, period_ms],
            )?;
            db.execute(
                "DELETE FROM like_periods WHERE period_ms < ?1",
                params![period_ms - 7 * 86400 * 1000],
            )?;
            Ok(changed == 1)
        })();
        diagnostic.finish(&result);
        result
    }

    pub fn cleanup(
        &mut self,
        policy: &super::retention::RetentionPolicy,
        now_ms: i64,
        reclaim: bool,
    ) -> Result<super::retention::CleanupReport> {
        let diagnostic = super::database_diagnostics::Operation::start(&self.path, "cleanup");
        let result = (|| {
            let mut db = self
                .connection
                .lock()
                .map_err(|_| anyhow::anyhow!("journal connection lock poisoned"))?;
            let report = super::retention::clean(&mut db, policy, now_ms)?;
            if policy.enabled && reclaim {
                let free: i64 = db.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
                let pages: i64 = db.query_row("PRAGMA page_count", [], |r| r.get(0))?;
                let size: i64 = db.query_row("PRAGMA page_size", [], |r| r.get(0))?;
                if free * size >= 16 * 1024 * 1024 && free * 4 >= pages {
                    db.execute_batch("VACUUM;")?;
                }
                db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
            }
            Ok(report)
        })();
        diagnostic.finish(&result);
        result
    }

    pub fn append(&mut self, run: &str, connection: &str, events: &[ProbeEvent]) -> Result<()> {
        let diagnostic = super::database_diagnostics::Operation::start(&self.path, "append");
        let result = (|| {
            let mut db = self
                .connection
                .lock()
                .map_err(|_| anyhow::anyhow!("journal connection lock poisoned"))?;
            let transaction = db.transaction()?;
            for event in events {
                let seq = i64::try_from(event.seq).context("sequence exceeds SQLite range")?;
                let serialized = serde_json::to_string(event)?;
                let previous: Option<String> = transaction
                .query_row(
                    "SELECT event_json FROM probe_events WHERE run_id=?1 AND connection_id=?2 AND seq=?3",
                    params![run, connection, seq], |row| row.get(0),
                ).optional()?;
                if let Some(previous) = previous {
                    if previous != serialized {
                        bail!("sequence reuse with different event");
                    }
                    continue;
                }
                transaction.execute(
                "INSERT INTO probe_events(run_id,connection_id,seq,event_json) VALUES(?1,?2,?3,?4)",
                params![run, connection, seq, serialized],
            )?;
            }
            transaction.commit()?;
            Ok(())
        })();
        diagnostic.finish(&result);
        result
    }

    pub fn append_raw(
        &mut self,
        run: &str,
        connection: &str,
        chunks: &[super::protocol::RawMessageChunk],
    ) -> Result<()> {
        let diagnostic = super::database_diagnostics::Operation::start(&self.path, "append_raw");
        let result = (|| {
            let mut db = self
                .connection
                .lock()
                .map_err(|_| anyhow::anyhow!("journal connection lock poisoned"))?;
            let transaction = db.transaction()?;
            for chunk in chunks {
                chunk.validate()?;
                let previous: Option<(String,i64,String,String,String,u32,u32,String)> = transaction.query_row(
                "SELECT capture_id,captured_at_ms,channel,category,encoding,part,parts,data FROM raw_messages WHERE run_id=?1 AND connection_id=?2 AND seq=?3",
                params![run,connection,chunk.seq as i64], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?))
            ).optional()?;
                if let Some(previous) = previous {
                    if previous
                        != (
                            chunk.capture_id.clone(),
                            chunk.captured_at_ms as i64,
                            chunk.channel.clone(),
                            chunk.category.clone(),
                            chunk.encoding.clone(),
                            chunk.part,
                            chunk.parts,
                            chunk.data.clone(),
                        )
                    {
                        bail!("raw sequence reuse with different content");
                    }
                    continue;
                }
                transaction.execute("INSERT INTO raw_messages(run_id,connection_id,seq,capture_id,captured_at_ms,channel,category,encoding,part,parts,data) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                params![run,connection,chunk.seq as i64,chunk.capture_id,chunk.captured_at_ms as i64,chunk.channel,chunk.category,chunk.encoding,chunk.part,chunk.parts,chunk.data])?;
            }
            transaction.commit()?;
            Ok(())
        })();
        diagnostic.finish(&result);
        result
    }

    pub fn append_audits(&mut self, run: &str, connection: &str, logs: &[Audit]) -> Result<()> {
        let diagnostic = super::database_diagnostics::Operation::start(&self.path, "append_audits");
        let result = (|| {
            let mut db = self
                .connection
                .lock()
                .map_err(|_| anyhow::anyhow!("journal connection lock poisoned"))?;
            let transaction = db.transaction()?;
            for log in logs {
                transaction.execute(
                    "INSERT INTO preview_audits(run_id,connection_id,audit_json) VALUES(?1,?2,?3)",
                    params![run, connection, serde_json::to_string(log)?],
                )?;
            }
            transaction.commit()?;
            Ok(())
        })();
        diagnostic.finish(&result);
        result
    }

    pub fn append_candidate_drafts(
        &mut self,
        run: &str,
        connection: &str,
        logs: &[serde_json::Value],
    ) -> Result<()> {
        let diagnostic =
            super::database_diagnostics::Operation::start(&self.path, "append_candidate_drafts");
        let result = (|| {
            let mut db = self
                .connection
                .lock()
                .map_err(|_| anyhow::anyhow!("journal connection lock poisoned"))?;
            let transaction = db.transaction()?;
            for log in logs {
                transaction.execute("INSERT INTO candidate_draft_audits(run_id,connection_id,audit_json) VALUES(?1,?2,?3)", params![run, connection, serde_json::to_string(log)?])?;
            }
            transaction.commit()?;
            Ok(())
        })();
        diagnostic.finish(&result);
        result
    }

    pub fn append_delivery(
        &mut self,
        run: &str,
        connection: &str,
        report: &super::delivery::DeliveryReport,
    ) -> Result<()> {
        let diagnostic =
            super::database_diagnostics::Operation::start(&self.path, "append_delivery");
        let result = (|| {
            let db = self
                .connection
                .lock()
                .map_err(|_| anyhow::anyhow!("journal connection lock poisoned"))?;
            let encoded = serde_json::to_string(report)?;
            let previous:Option<String>=db.query_row("SELECT audit_json FROM delivery_audits WHERE run_id=?1 AND connection_id=?2 AND action_id=?3",params![run,connection,report.action_id],|r|r.get(0)).optional()?;
            if let Some(previous) = previous {
                if previous != encoded {
                    bail!("conflicting delivery evidence");
                }
                return Ok(());
            }
            db.execute("INSERT INTO delivery_audits(run_id,connection_id,action_id,audit_json) VALUES(?1,?2,?3,?4)",params![run,connection,report.action_id,encoded])?;
            Ok(())
        })();
        diagnostic.finish(&result);
        result
    }

    pub fn append_fill_audits(
        &mut self,
        run: &str,
        connection: &str,
        logs: &[FillAudit],
    ) -> Result<()> {
        let diagnostic =
            super::database_diagnostics::Operation::start(&self.path, "append_fill_audits");
        let result = (|| {
            let mut db = self
                .connection
                .lock()
                .map_err(|_| anyhow::anyhow!("journal connection lock poisoned"))?;
            let transaction = db.transaction()?;
            for log in logs {
                transaction.execute(
                    "INSERT INTO fill_audits(run_id,connection_id,audit_json) VALUES(?1,?2,?3)",
                    params![run, connection, serde_json::to_string(log)?],
                )?;
            }
            transaction.commit()?;
            Ok(())
        })();
        diagnostic.finish(&result);
        result
    }
    pub(crate) fn append_transcripts(
        &self,
        run: &str,
        connection: &str,
        sentences: &[&str],
        start: i64,
        end: i64,
    ) -> Result<()> {
        let diagnostic =
            super::database_diagnostics::Operation::start(&self.path, "speech_transcripts");
        let result = (|| {
            let mut db = self
                .connection
                .lock()
                .map_err(|_| anyhow::anyhow!("journal connection lock poisoned"))?;
            let tx = db.transaction()?;
            for sentence in sentences {
                tx.execute("INSERT INTO speech_transcripts(run_id,connection_id,start_ms,end_ms,text) VALUES(?1,?2,?3,?4,?5)", params![run, connection, start, end, sentence])?;
            }
            tx.commit().context("保存语音转写失败")?;
            Ok(())
        })();
        diagnostic.finish(&result);
        result
    }
}

use rusqlite::OptionalExtension;

#[cfg(test)]
mod shared_connection_tests {
    use super::*;
    #[test]
    fn speech_and_event_writes_share_connection_under_concurrency() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite3");
        let mut journal = ProbeJournal::open(&path).unwrap();
        let speech = journal.clone();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let speech_barrier = barrier.clone();
        let thread = std::thread::spawn(move || {
            speech_barrier.wait();
            for _ in 0..300 {
                speech
                    .append_transcripts("run", "room", &["speech"], 1, 2)
                    .unwrap();
            }
        });
        barrier.wait();
        for index in 0..300 {
            let event = ProbeEvent {
                seq: index as u64 + 1,
                event_id: format!("event-{index}"),
                event_type: "chat.observed".into(),
                source_kind: "network".into(),
                native_event_id: None,
                user_id: None,
                nickname: None,
                payload: serde_json::json!({"content":"test"}),
            };
            journal.append("run", "room", &[event]).unwrap();
        }
        thread.join().unwrap();
        drop(journal);
        let db = Connection::open(&path).unwrap();
        let speech_count: i64 = db
            .query_row("SELECT COUNT(*) FROM speech_transcripts", [], |r| r.get(0))
            .unwrap();
        let event_count: i64 = db
            .query_row("SELECT COUNT(*) FROM probe_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!((speech_count, event_count), (300, 300));
        assert!(!dir.path().join("database-errors.jsonl").exists());
    }
}
