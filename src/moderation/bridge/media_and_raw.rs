use super::ProbeBridge;
use crate::moderation::protocol::{Poll, RawMessageBatch, VERSION};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::time::Duration;

impl ProbeBridge {
    pub fn configure_raw_messages(&mut self, enabled: bool) -> Result<()> {
        if !self.sessions.is_empty() || !self.tickets.is_empty() {
            bail!("configuration is immutable after bootstrap");
        }
        self.raw_messages = enabled;
        Ok(())
    }

    pub fn raw_messages(&mut self, bearer: &str, batch: RawMessageBatch) -> Result<Value> {
        self.authorize(bearer, &batch.connection_id, &batch.binding_id)?;
        if !self.raw_messages
            || self.storage_failed
            || batch.v != VERSION
            || batch.chunks.is_empty()
            || batch.chunks.len() > 3
        {
            bail!("raw capture unavailable or invalid batch");
        }
        let acked = self.sessions[&batch.connection_id].raw_acked_seq;
        if batch.chunks[0].seq > acked.saturating_add(1) {
            bail!("raw sequence gap");
        }
        for (index, chunk) in batch.chunks.iter().enumerate() {
            chunk.validate()?;
            if batch.chunks[0].seq.checked_add(index as u64) != Some(chunk.seq) {
                bail!("raw batch sequence mismatch");
            }
        }
        if let Err(error) = self.journal.append_raw(
            &self.run_id,
            &batch.connection_id,
            &batch
                .chunks
                .iter()
                .filter(|c| c.seq > acked)
                .cloned()
                .collect::<Vec<_>>(),
        ) {
            self.record_storage_error(error)?;
        }
        let acked = acked.max(batch.chunks.last().unwrap().seq);
        self.sessions
            .get_mut(&batch.connection_id)
            .unwrap()
            .raw_acked_seq = acked;
        Ok(json!({"v":VERSION,"acked_seq":acked}))
    }

    pub fn speech(&mut self, bearer: &str, body: Value) -> Result<Value> {
        let scope: Poll = serde_json::from_value(body["scope"].clone())?;
        if self.draining
            || !self.unified_ui
            || scope.v != VERSION
            || !self.scope.matches(&scope.page_url)
        {
            bail!("speech scope unavailable");
        }
        self.authorize(bearer, &scope.connection_id, &scope.binding_id)?;
        if let Some(id) = body["request_id"].as_str() {
            if !self
                .speech_request
                .as_ref()
                .is_some_and(|(pending, connection, at)| {
                    pending == id
                        && connection == &scope.connection_id
                        && at.elapsed() < Duration::from_secs(15)
                })
            {
                bail!("语音请求已取消或过期");
            }
            if body["action"] == "status" {
                self.speech_feedback = body["error"]
                    .as_str()
                    .map(|s| s.chars().take(160).collect());
                self.speech_feedback_connection = Some(scope.connection_id.clone());
                self.speech_request = None;
            }
        }
        let session = self
            .sessions
            .get_mut(&scope.connection_id)
            .expect("authorized");
        match body["action"].as_str().unwrap_or("status") {
            "start" => session.speech.start_for_room(
                body["stream_url"]
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("直播音频尚未就绪"))?,
                if self.scope.platform() == "douyin" {
                    Some(self.scope.room_key.as_str())
                } else {
                    session.room_identity.as_deref()
                },
            )?,
            "stop" => session.speech.stop(),
            "status" => {}
            _ => bail!("invalid speech action"),
        }
        Ok(serde_json::to_value(session.speech.status())?)
    }

}
