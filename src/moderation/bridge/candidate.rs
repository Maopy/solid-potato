use super::ProbeBridge;
use crate::moderation::protocol::ProbeEvent;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use uuid::Uuid;

impl ProbeBridge {
    pub fn configure_candidate_preview(
        &mut self,
        config: crate::moderation::candidate_preview::CandidatePreviewConfig,
    ) -> Result<()> {
        if !self.sessions.is_empty() || !self.tickets.is_empty() {
            bail!("configuration is immutable after bootstrap");
        }
        config.validate(self.scope.platform(), true)?;
        self.candidate_config = config;
        Ok(())
    }

    pub(super) fn cancel_candidate(&mut self, connection: &str, reason: &str) -> Result<()> {
        let now = self.now();
        let logs = self
            .sessions
            .get_mut(connection)
            .and_then(|s| s.candidate_preview.as_mut())
            .map(|p| p.cancel(now, reason))
            .unwrap_or_default();
        if let Err(error) = self
            .journal
            .append_candidate_drafts(&self.run_id, connection, &logs)
        {
            self.record_storage_error(error)?;
        }
        Ok(())
    }
    pub(super) fn candidate_status(&self, connection: &str) -> Value {
        self.sessions
            .get(connection)
            .and_then(|s| s.candidate_preview.as_ref())
            .map(|p| p.status(self.now()))
            .unwrap_or_else(|| json!({"enabled":false,"send_chat":false,"fill_input":false}))
    }

    pub(super) fn candidate_drafts(
        &mut self,
        connection: &str,
        now: u64,
        events: &[ProbeEvent],
    ) -> Result<()> {
        if self.draining || !self.room_control(connection).0 {
            return Ok(());
        }
        let logs = if let Some(preview) = self
            .sessions
            .get_mut(connection)
            .and_then(|s| s.candidate_preview.as_mut())
        {
            let mut logs = Vec::new();
            for event in events {
                logs.extend(preview.ingest(now, event));
            }
            logs.extend(preview.advance(now));
            logs
        } else {
            vec![]
        };
        if let Err(error) = self
            .journal
            .append_candidate_drafts(&self.run_id, connection, &logs)
        {
            self.record_storage_error(error)?;
        }
        if self.candidate_fill_only && self.fill_test_text.is_none() {
            let mut fill_logs = Vec::new();
            let session = self.sessions.get_mut(connection).expect("authorized");
            if let Some(fill) = session.fill.as_mut() {
                for log in &logs {
                    if log["kind"] == "gift_candidate_draft"
                        || log["kind"] == "welcome_candidate_draft"
                        || log["kind"] == "upgrade_candidate_draft"
                    {
                        fill_logs.extend(fill.enqueue(
                            now,
                            format!("candidate-{}", Uuid::new_v4()),
                            log["text"].as_str().expect("draft text").into(),
                            log["expires_at_ms"].as_u64().unwrap_or(now + 20_000),
                        ));
                    } else if log["kind"] == "gift_candidate_cancelled"
                        || log["kind"] == "welcome_candidate_cancelled"
                    {
                        fill_logs.extend(fill.cancel(now, "observation_paused"));
                    }
                }
            }
            if let Err(error) =
                self.journal
                    .append_fill_audits(&self.run_id, connection, &fill_logs)
            {
                self.record_storage_error(error)?;
            }
        }
        for log in logs {
            println!(
                "live-archive moderation: {}{} {}",
                self.task_id
                    .as_ref()
                    .map(|id| format!("task {id} "))
                    .unwrap_or_default(),
                match log["kind"].as_str() {
                    Some(
                        "gift_candidate_draft"
                        | "welcome_candidate_draft"
                        | "upgrade_candidate_draft",
                    ) => "candidate draft",
                    Some("gift_candidate_cancelled" | "welcome_candidate_cancelled") =>
                        "candidate cancellation",
                    _ => "candidate event",
                },
                serde_json::to_string(&log)?
            );
        }
        Ok(())
    }

}
