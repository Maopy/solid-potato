use super::ProbeBridge;
use crate::moderation::protocol::ProbeEvent;
use anyhow::Result;
use serde_json::json;
use uuid::Uuid;

impl ProbeBridge {
    pub(super) fn keyword_drafts(&mut self, connection: &str, now: u64, events: &[ProbeEvent]) -> Result<()> {
        // Each session owns the selected room's keyword configuration. The
        // default may be disabled while this room explicitly enables replies.
        if self.draining || !self.room_control(connection).0 {
            return Ok(());
        }
        let platform = self.scope.platform();
        let actor = self.delivery.actor_user_id.as_deref();
        let session = self.sessions.get_mut(connection).expect("authorized");
        let mut logs = vec![];
        let mut fill_logs = vec![];
        for event in events {
            let active = if event.event_type == "probe.status"
                && event.payload["stage"] == "wechat_collection_started"
            {
                Some(true)
            } else if matches!(event.event_type.as_str(), "probe.gap" | "room.ended")
                || event.event_type == "probe.status"
                    && matches!(
                        event.payload["stage"].as_str(),
                        Some("wechat_collection_paused" | "document_stopped")
                    )
            {
                Some(false)
            } else {
                None
            };
            if let Some(active) = active {
                session.keywords.set_active(active);
                if !active {
                    if let Some(fill) = session.fill.as_mut() {
                        fill_logs.extend(fill.cancel(now, "observation_paused"));
                    }
                }
            }
            let own_text = event.payload["content"].as_str().is_some_and(|text| {
                session
                    .fill
                    .as_ref()
                    .is_some_and(|fill| fill.is_own_text(text))
                    || session
                        .manual_fill
                        .as_ref()
                        .is_some_and(|fill| fill.is_own_text(text))
            });
            if let Some(draft) = session
                .keywords
                .ingest(now, platform, event, own_text, actor)
            {
                let id = format!("keyword-{}", Uuid::new_v4());
                let records = session
                    .fill
                    .as_mut()
                    .expect("keyword fill enabled")
                    .enqueue(now, id.clone(), draft.text.clone(), now + 20_000);
                let queued = records.iter().any(|r| r.state == "queued");
                logs.push(json!({"kind":if queued {"keyword_reply_draft"} else {"keyword_reply_skipped"},
                    "at_ms":now,"action_id":id,"text":draft.text,"keyword":draft.keyword,
                    "event_id":draft.event_id,"native_event_id":draft.native_event_id,"seq":event.seq,
                    "reason":if queued {"keyword_matched"} else {"fill_queue_rejected"},"send_chat":false,"fill_input":false}));
                fill_logs.extend(records);
            }
        }
        if let Err(error) = self
            .journal
            .append_candidate_drafts(&self.run_id, connection, &logs)
            .and_then(|_| {
                self.journal
                    .append_fill_audits(&self.run_id, connection, &fill_logs)
            })
        {
            self.record_storage_error(error)?;
        }
        for log in logs {
            println!(
                "live-archive moderation: keyword reply {}",
                serde_json::to_string(&log)?
            );
        }
        Ok(())
    }

    pub(super) fn collect_fill(
        &mut self,
        connection: &str,
        now: u64,
        logs: &[crate::moderation::engine::Audit],
    ) -> Result<()> {
        let session = self.sessions.get_mut(connection).expect("authorized");
        let paused = session
            .preview
            .as_ref()
            .is_some_and(|p| p.status()["paused"] == true)
            || session
                .candidate_preview
                .as_ref()
                .is_some_and(|p| p.status(now)["paused"] == true);
        let records = if let Some(fill) = &mut session.fill {
            if paused {
                fill.cancel(now, "observation_paused")
            } else {
                fill.collect(now, logs)
            }
        } else {
            vec![]
        };
        if let Err(error) = self
            .journal
            .append_fill_audits(&self.run_id, connection, &records)
        {
            self.record_storage_error(error)?;
        }
        Ok(())
    }

}
