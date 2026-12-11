use super::ProbeBridge;
use crate::moderation::protocol::{Poll, VERSION};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub struct AiRoomSnapshot {
    pub dashboard_id: String,
    pub room_key: String,
    pub platform: String,
    pub label: String,
    pub anchor_name: Option<String>,
    pub seed_messages: Vec<String>,
    pub timeline: crate::moderation::timeline::Timeline,
}

const MIN_DOUYIN_MANUAL_SEND_VERSION: (u32, u32, u32) = (0, 5, 14);
const RECOMMENDED_DOUYIN_SCRIPT_VERSION: (u32, u32, u32) = (0, 6, 25);

fn parse_semver_prefix(raw: &str) -> Option<(u32, u32, u32)> {
    let core = raw.split('-').next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    let patch = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn version_at_least(raw: Option<&str>, min: (u32, u32, u32)) -> bool {
    raw.and_then(parse_semver_prefix).is_some_and(|v| v >= min)
}

impl ProbeBridge {
    pub fn configure_ui(&mut self, recording: bool, unified: bool) {
        self.recording_ui = recording;
        self.unified_ui = unified;
    }
    pub fn anchor_name(&self) -> Option<&str> {
        self.anchor_name.as_deref()
    }
    pub(super) fn room_control(&self, connection: &str) -> (bool, u64) {
        self.sessions
            .get(connection)
            .and_then(|s| s.control_key.as_ref())
            .and_then(|key| self.room_states.get(key))
            .map(|state| (state.enabled, state.epoch))
            .unwrap_or((self.moderation_enabled, self.control_epoch))
    }
    pub(super) fn control_status_for(&self, connection: &str) -> Value {
        let mut status = self.control_status();
        let Some(session) = self.sessions.get(connection) else {
            return status;
        };
        let Some(key) = &session.control_key else {
            return status;
        };
        let (enabled, epoch) = self.room_control(connection);
        let matching: Vec<_> = self
            .sessions
            .iter()
            .filter(|(_, s)| {
                s.control_key.as_ref() == Some(key)
                    && s.last_seen.elapsed() < Duration::from_secs(15)
            })
            .collect();
        status["enabled"] = json!(enabled);
        status["epoch"] = json!(epoch);
        status["connected_pages"] = json!(matching.len());
        status["speech"] = json!(
            matching
                .iter()
                .map(|(_, s)| s.speech.status())
                .min_by_key(|s| !s.enabled)
                .unwrap_or_default()
        );
        status["blocked"] = json!(matching.iter().any(|(_, s)| {
            s.fill
                .as_ref()
                .is_some_and(|f| f.status()["blocked"] == true)
        }));
        status["speech_pending"] = json!(
            self.speech_request
                .as_ref()
                .is_some_and(|(_, id, at)| at.elapsed() < Duration::from_secs(15)
                    && matching.iter().any(|(connection, _)| *connection == id))
        );
        status["manual_message"] = matching
            .iter()
            .find_map(|(_, s)| {
                s.last_manual_action
                    .as_ref()
                    .and_then(|id| s.manual_fill.as_ref()?.action_status(id))
            })
            .unwrap_or(Value::Null);
        if !self
            .speech_feedback_connection
            .as_ref()
            .is_some_and(|id| matching.iter().any(|(connection, _)| *connection == id))
        {
            status["speech_feedback"] = Value::Null;
        }
        if !self
            .recording_result_connection
            .as_ref()
            .is_some_and(|id| matching.iter().any(|(connection, _)| *connection == id))
        {
            status["recording_result"] = Value::Null;
        }
        status
    }
    fn set_room_enabled(&mut self, key: &str, enabled: bool) -> Result<()> {
        if self.draining || self.storage_failed {
            bail!("service stopping or storage unavailable");
        }
        let state = self
            .room_states
            .get_mut(key)
            .ok_or_else(|| anyhow::anyhow!("unknown room"))?;
        if state.enabled == enabled {
            return Ok(());
        }
        state.enabled = enabled;
        state.epoch = state.epoch.saturating_add(1);
        let now = self.now();
        let mut storage_errors = Vec::new();
        for (connection, session) in self
            .sessions
            .iter_mut()
            .filter(|(_, s)| s.control_key.as_deref() == Some(key))
        {
            session.timed.set_active(now, enabled && session.collecting);
            session.keywords.set_active(enabled && session.collecting);
            if !enabled {
                let fill = session
                    .fill
                    .as_mut()
                    .map(|f| f.cancel_queued(now))
                    .unwrap_or_default();
                if let Err(error) = self
                    .journal
                    .append_fill_audits(&self.run_id, connection, &fill)
                {
                    storage_errors.push(error);
                }
                let logs = session
                    .preview
                    .as_mut()
                    .map(|p| p.cancel_pending(now))
                    .transpose()?
                    .unwrap_or_default();
                if let Err(error) = self.journal.append_audits(&self.run_id, connection, &logs) {
                    storage_errors.push(error);
                }
                let drafts = session
                    .candidate_preview
                    .as_mut()
                    .map(|p| p.cancel(now, "moderation_disabled"))
                    .unwrap_or_default();
                if let Err(error) =
                    self.journal
                        .append_candidate_drafts(&self.run_id, connection, &drafts)
                {
                    storage_errors.push(error);
                }
            }
        }
        for error in storage_errors {
            self.record_storage_error(error)?;
        }
        Ok(())
    }
    fn dashboard_id(task: &str, key: &str) -> String {
        use sha2::{Digest, Sha256};
        format!("{task}-room-{:x}", Sha256::digest(key.as_bytes()))
    }
    pub fn dashboard_rooms(&self, task: &str, label: &str, url: &str) -> Vec<Value> {
        let mut groups = std::collections::BTreeMap::new();
        for (connection, session) in self
            .sessions
            .iter()
            .filter(|(_, s)| s.last_seen.elapsed() < Duration::from_secs(15))
        {
            let Some(key) = session.control_key.as_ref() else {
                continue;
            };
            if session.anchor_name.is_none() && groups.contains_key(key) {
                continue;
            }
            let name = session.anchor_name.as_deref().unwrap_or(label);
            let timed = &session.profile.timed;
            groups.insert(
                key.clone(),
                json!({
                    "id": Self::dashboard_id(task, key),
                    "label": name,
                    "anchor_name": session.anchor_name,
                    "room_identity": session.room_identity,
                    "timed_summary": {
                        "enabled": timed.enabled,
                        "interval_seconds": timed.interval_seconds,
                        "min_comments": timed.min_comments,
                        "count_scope": timed.count_scope,
                        "messages_count": timed.messages.len(),
                    },
                    "url": url,
                    "platform": "wechat_channels",
                    "control": self.control_status_for(connection)
                }),
            );
        }
        groups.into_values().collect()
    }
    pub fn dashboard_connection(&self, task: &str, id: &str) -> Option<String> {
        self.sessions
            .iter()
            .filter(|(_, s)| {
                s.last_seen.elapsed() < Duration::from_secs(15)
                    && s.control_key
                        .as_ref()
                        .is_some_and(|key| Self::dashboard_id(task, key) == id)
            })
            .min_by_key(|(_, s)| (!s.collecting, s.last_seen.elapsed()))
            .map(|(connection, _)| connection.clone())
    }
    pub fn dashboard_identity(&self, connection: &str) -> Option<String> {
        self.sessions
            .get(connection)
            .and_then(|s| s.room_identity.clone())
    }
    pub fn dashboard_settings(&mut self, connection: &str) -> Result<Value> {
        let identity = self
            .dashboard_identity(connection)
            .ok_or_else(|| anyhow::anyhow!("直播间身份尚未识别"))?;
        let mut settings = self.room_settings();
        if let Some(rooms) = settings["rooms"].as_array_mut() {
            rooms.retain(|r| r["room_id"].as_str() == Some(identity.as_str()));
        }
        Ok(settings)
    }
    pub fn dashboard_set_enabled(&mut self, connection: &str, enabled: bool) -> Result<Value> {
        let key = self
            .sessions
            .get(connection)
            .and_then(|s| s.control_key.clone())
            .ok_or_else(|| anyhow::anyhow!("直播间未连接"))?;
        self.set_room_enabled(&key, enabled)?;
        Ok(self.control_status_for(connection))
    }
    pub fn dashboard_timeline(&self, connection: &str) -> Result<Value> {
        let session = self
            .sessions
            .get(connection)
            .ok_or_else(|| anyhow::anyhow!("直播间未连接"))?;
        Ok(
            json!({"entries":session.timeline.entries(),"retention_ms":crate::moderation::timeline::RETENTION_MS,"run_id":self.run_id}),
        )
    }
    pub fn dashboard_replies(&self, connection: &str, entry: &str) -> Result<Value> {
        let session = self
            .sessions
            .get(connection)
            .ok_or_else(|| anyhow::anyhow!("直播间未连接"))?;
        Ok(json!({"reply":crate::moderation::replies::request(session.timeline.clone(),entry)?}))
    }
    pub fn dashboard_speech(&mut self, connection: &str, enabled: bool) -> Result<Value> {
        if !self.unified_ui || self.draining {
            bail!("语音识别暂不可用");
        }
        let session = self
            .sessions
            .get_mut(connection)
            .ok_or_else(|| anyhow::anyhow!("直播间未连接"))?;
        self.speech_feedback = None;
        self.speech_feedback_connection = Some(connection.to_owned());
        if !enabled {
            session.speech.stop();
            if self
                .speech_request
                .as_ref()
                .is_some_and(|(_, id, _)| id == connection)
            {
                self.speech_request = None;
            }
        } else if !session.speech.status().enabled {
            if self.speech_request.as_ref().is_some_and(|(_, id, at)| {
                id != connection && at.elapsed() < Duration::from_secs(15)
            }) {
                bail!("另一直播间的语音请求处理中");
            }
            self.speech_request = Some((
                Uuid::new_v4().to_string(),
                connection.to_owned(),
                Instant::now(),
            ));
        }
        Ok(self.control_status_for(connection))
    }
    pub fn dashboard_record(&mut self, connection: &str) -> Result<Value> {
        if !self.recording_ui || self.draining {
            bail!("recording unavailable");
        }
        if !self
            .sessions
            .get(connection)
            .is_some_and(|s| s.last_seen.elapsed() < Duration::from_secs(15))
        {
            bail!("直播页未连接");
        }
        if self
            .recording_request
            .as_ref()
            .is_some_and(|(_, _, at)| at.elapsed() < Duration::from_secs(15))
        {
            bail!("录制请求处理中，请等待直播页响应");
        }
        let id = Uuid::new_v4().to_string();
        self.recording_request = Some((id.clone(), connection.to_owned(), Instant::now()));
        self.recording_result_connection = Some(connection.to_owned());
        self.recording_result = Some(json!({"state":"pending","message":"等待直播页响应"}));
        Ok(json!({"request_id":id}))
    }
    pub fn dashboard_like_burst(&mut self, connection: &str, count: u32) -> Result<Value> {
        if self.draining {
            bail!("场控正在关闭");
        }
        if count == 0 || count > 10_000 {
            bail!("点赞个数需在 1 到 10000 之间");
        }
        if !self
            .sessions
            .get(connection)
            .is_some_and(|s| s.last_seen.elapsed() < Duration::from_secs(15))
        {
            bail!("直播页未连接");
        }
        let id = Uuid::new_v4().to_string();
        self.like_burst_request = Some((id.clone(), connection.to_owned(), count, Instant::now()));
        Ok(json!({"request_id":id,"count":count}))
    }
    pub fn dashboard_send(&mut self, connection: Option<&str>, text: &str) -> Result<Value> {
        crate::moderation::fill::validate_text(text)
            .map_err(|_| anyhow::anyhow!("请输入 1 至 80 个字符，不能包含换行或控制字符"))?;
        if self.scope.platform() == "douyin" && text.encode_utf16().count() > 50 {
            bail!("抖音评论最多 50 个字符单位，请缩短后发送");
        }
        if !self.unified_ui || self.draining || self.storage_failed {
            bail!("当前直播间手动发送暂不可用");
        }
        let connection = match connection {
            Some(id) => id.to_owned(),
            None => self
                .sessions
                .iter()
                .filter(|(_, s)| s.last_seen.elapsed() < Duration::from_secs(15))
                .min_by_key(|(_, s)| s.last_seen.elapsed())
                .map(|(id, _)| id.clone())
                .ok_or_else(|| anyhow::anyhow!("直播页未连接"))?,
        };
        let now = self.now();
        let session = self
            .sessions
            .get_mut(&connection)
            .filter(|s| s.last_seen.elapsed() < Duration::from_secs(15))
            .ok_or_else(|| anyhow::anyhow!("直播页未连接"))?;
        if self.scope.platform() == "douyin"
            && !version_at_least(session.client_version.as_deref(), MIN_DOUYIN_MANUAL_SEND_VERSION)
        {
            bail!("请在中控更新抖音脚本并刷新直播页");
        }
        if self.scope.platform() == "wechat_channels" && session.room_identity.is_none() {
            bail!("请等待直播间身份识别");
        }
        let fill = session
            .manual_fill
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("当前直播间未启用手动发送功能"))?;
        let id = format!("manual-{}", Uuid::new_v4());
        let logs = fill.enqueue(now, id.clone(), text.to_owned(), now + 20_000);
        if !logs.iter().any(|a| a.state == "queued") {
            bail!("发送队列已满，请稍后重试");
        }
        session.last_manual_action = Some(id.clone());
        if let Err(error) = self
            .journal
            .append_fill_audits(&self.run_id, &connection, &logs)
        {
            self.record_storage_error(error)?;
        }
        Ok(json!({"action_id":id,"state":"queued"}))
    }
    pub fn control_status(&self) -> Value {
        let speech = self
            .sessions
            .values()
            .filter(|s| s.last_seen.elapsed() < Duration::from_secs(15))
            .min_by_key(|s| (!s.speech.status().enabled, s.last_seen.elapsed()))
            .map(|s| s.speech.status())
            .unwrap_or_default();
        let manual_message = self
            .sessions
            .values()
            .filter(|s| s.last_seen.elapsed() < Duration::from_secs(15))
            .find_map(|s| {
                s.last_manual_action
                    .as_ref()
                    .and_then(|id| s.manual_fill.as_ref()?.action_status(id))
            });
        json!({"manual_message":manual_message,"settings_error":self.config_error,"storage_warning":self.storage_warning,"speech":speech,"speech_available":self.unified_ui,"speech_pending":self.speech_request.as_ref().is_some_and(|(_,_,at)| at.elapsed()<Duration::from_secs(15)),"speech_feedback":if self.speech_request.as_ref().is_some_and(|(_,_,at)| at.elapsed()>=Duration::from_secs(15)){Some("直播页未响应，请刷新直播页后重试".to_owned())}else{self.speech_feedback.clone()},"enabled":self.moderation_enabled,"epoch":self.control_epoch,"recording":self.recording_ui,
            "client_version":self.sessions.values().filter(|s|s.last_seen.elapsed()<Duration::from_secs(15)).find_map(|s|s.client_version.clone()),
            "client_outdated":self.scope.platform()=="douyin" && self.unified_ui && self.sessions.values().any(|s|s.last_seen.elapsed()<Duration::from_secs(15) && !version_at_least(s.client_version.as_deref(), MIN_DOUYIN_MANUAL_SEND_VERSION)),
            "script_update_available":self.scope.platform()=="douyin" && self.unified_ui && self.sessions.values().any(|s|s.last_seen.elapsed()<Duration::from_secs(15) && !version_at_least(s.client_version.as_deref(), RECOMMENDED_DOUYIN_SCRIPT_VERSION)),
            "connected_pages":self.sessions.values().filter(|s|s.last_seen.elapsed()<Duration::from_secs(15)).count(),"automatic_send":self.automatic_send,"blocked":self.sessions.values().any(|s|s.fill.as_ref().is_some_and(|f|f.status()["blocked"]==true)),"recording_result":if self.recording_request.as_ref().is_some_and(|(_,_,at)|at.elapsed()>=Duration::from_secs(15)){Some(json!({"state":"failed","message":"直播页未响应，请重新打开并播放直播后重试"}))}else{self.recording_result.clone()}})
    }
    pub fn set_moderation_enabled(&mut self, enabled: bool) -> Result<Value> {
        if self.draining || self.storage_failed {
            bail!("service stopping or storage unavailable");
        }
        if self.scope.platform() == "wechat_channels" && !self.room_states.is_empty() {
            if self.moderation_enabled != enabled {
                self.moderation_enabled = enabled;
                self.control_epoch = self.control_epoch.saturating_add(1);
            }
            let keys: Vec<_> = self.room_states.keys().cloned().collect();
            for key in keys {
                self.set_room_enabled(&key, enabled)?;
            }
            return Ok(self.control_status());
        }
        if enabled != self.moderation_enabled {
            self.moderation_enabled = enabled;
            self.control_epoch += 1;
            let now = self.now();
            let mut storage_errors = Vec::new();
            for (connection, session) in &mut self.sessions {
                session.timed.set_active(now, enabled && session.collecting);
                session.keywords.set_active(enabled && session.collecting);
                if !enabled {
                    let fill = session
                        .fill
                        .as_mut()
                        .map(|f| f.cancel_queued(now))
                        .unwrap_or_default();
                    if let Err(error) =
                        self.journal
                            .append_fill_audits(&self.run_id, connection, &fill)
                    {
                        storage_errors.push(error);
                    }
                    let logs = session
                        .preview
                        .as_mut()
                        .map(|p| p.cancel_pending(now))
                        .transpose()?
                        .unwrap_or_default();
                    if let Err(error) = self.journal.append_audits(&self.run_id, connection, &logs)
                    {
                        storage_errors.push(error);
                    }
                    let candidates = session
                        .candidate_preview
                        .as_mut()
                        .map(|p| p.cancel(now, "moderation_disabled"))
                        .unwrap_or_default();
                    if let Err(error) =
                        self.journal
                            .append_candidate_drafts(&self.run_id, connection, &candidates)
                    {
                        storage_errors.push(error);
                    }
                }
            }
            for error in storage_errors {
                self.record_storage_error(error)?;
            }
        }
        Ok(self.control_status())
    }
    pub fn timeline(&self) -> Value {
        json!({"entries": self.timeline.entries(), "retention_ms": crate::moderation::timeline::RETENTION_MS, "run_id": self.run_id})
    }
    pub fn request_replies(&self, entry_id: &str) -> Result<Value> {
        Ok(json!({"reply":crate::moderation::replies::request(self.timeline.clone(),entry_id)?}))
    }

    pub fn request_speech(&mut self, enabled: bool) -> Result<Value> {
        if !self.unified_ui || self.draining {
            bail!("语音识别暂不可用");
        }
        self.speech_request = None;
        self.speech_feedback = None;
        self.speech_feedback_connection = None;
        if !enabled {
            for session in self.sessions.values_mut() {
                session.speech.stop();
            }
        } else {
            let connection = self
                .sessions
                .iter()
                .filter(|(_, s)| s.last_seen.elapsed() < Duration::from_secs(15))
                .min_by_key(|(_, s)| s.last_seen.elapsed())
                .map(|(id, _)| id.clone())
                .ok_or_else(|| anyhow::anyhow!("请先打开并播放直播页"))?;
            if !self.sessions.values().any(|s| s.speech.status().enabled) {
                self.speech_request =
                    Some((Uuid::new_v4().to_string(), connection, Instant::now()));
            }
        }
        Ok(self.control_status())
    }
    pub fn control(&mut self, bearer: &str, body: Value) -> Result<Value> {
        let c: Poll = serde_json::from_value(body["scope"].clone())?;
        self.authorize(bearer, &c.connection_id, &c.binding_id)?;
        if c.v != VERSION || !self.scope.matches(&c.page_url) {
            bail!("invalid control scope");
        }
        let enabled = body["enabled"]
            .as_bool()
            .ok_or_else(|| anyhow::anyhow!("enabled boolean required"))?;
        if let Some(key) = self.sessions[&c.connection_id].control_key.clone() {
            self.set_room_enabled(&key, enabled)?;
            Ok(self.control_status_for(&c.connection_id))
        } else {
            self.set_moderation_enabled(enabled)
        }
    }
    pub fn request_recording(&mut self) -> Result<Value> {
        if !self.recording_ui || self.draining {
            bail!("recording unavailable");
        }
        if self
            .recording_request
            .as_ref()
            .is_some_and(|(_, _, at)| at.elapsed() < Duration::from_secs(15))
        {
            bail!("录制请求处理中，请等待直播页响应");
        }
        let connection = self
            .sessions
            .iter()
            .filter(|(_, s)| s.last_seen.elapsed() < Duration::from_secs(15))
            .min_by_key(|(_, s)| s.last_seen.elapsed())
            .map(|(id, _)| id.clone())
            .ok_or_else(|| anyhow::anyhow!("直播页未连接，请先打开直播页"))?;
        let id = Uuid::new_v4().to_string();
        self.recording_result_connection = Some(connection.clone());
        self.recording_request = Some((id.clone(), connection, Instant::now()));
        self.recording_result = Some(json!({"state":"pending","message":"等待直播页响应"}));
        Ok(json!({"request_id":id}))
    }
    pub fn request_like_burst(&mut self, count: u32) -> Result<Value> {
        if self.draining {
            bail!("场控正在关闭");
        }
        if count == 0 || count > 10_000 {
            bail!("点赞个数需在 1 到 10000 之间");
        }
        let connection = self
            .sessions
            .iter()
            .filter(|(_, s)| s.last_seen.elapsed() < Duration::from_secs(15))
            .min_by_key(|(_, s)| s.last_seen.elapsed())
            .map(|(id, _)| id.clone())
            .ok_or_else(|| anyhow::anyhow!("直播页未连接，请先打开直播页"))?;
        let id = Uuid::new_v4().to_string();
        self.like_burst_request = Some((id.clone(), connection, count, Instant::now()));
        Ok(json!({"request_id":id,"count":count}))
    }

    pub fn timed_summary(&self) -> Value {
        json!({
            "enabled": self.timed_config.enabled,
            "interval_seconds": self.timed_config.interval_seconds,
            "min_comments": self.timed_config.min_comments,
            "count_scope": self.timed_config.count_scope,
            "messages_count": self.timed_config.messages.len(),
        })
    }

    pub(super) fn dashboard_room_id_for(&self, connection: &str) -> String {
        if self.scope.platform() == "wechat_channels" {
            if let Some((key, task)) = self
                .sessions
                .get(connection)
                .and_then(|s| s.control_key.as_deref())
                .zip(self.task_id.as_deref())
            {
                return Self::dashboard_id(task, key);
            }
        }
        self.task_id
            .clone()
            .unwrap_or_else(|| self.scope.room_key.clone())
    }

    pub(super) fn ai_room_key_for(&self, connection: &str, dash_id: &str) -> String {
        if self.scope.platform() == "douyin" {
            crate::moderation::ai::config_store::make_room_key(
                "douyin",
                Some(&self.scope.room_key),
                dash_id,
            )
        } else {
            let identity = self
                .sessions
                .get(connection)
                .and_then(|s| s.room_identity.as_deref());
            crate::moderation::ai::config_store::make_room_key("wechat_channels", identity, dash_id)
        }
    }

    pub(super) fn notify_ai_chat(
        &self,
        connection: &str,
        entry: &crate::moderation::timeline::Entry,
    ) {
        let Some(hub) = &self.ai_hub else {
            return;
        };
        let Some(session) = self.sessions.get(connection) else {
            return;
        };
        let own_text = session
            .fill
            .as_ref()
            .is_some_and(|f| f.is_own_text(&entry.text))
            || session
                .manual_fill
                .as_ref()
                .is_some_and(|f| f.is_own_text(&entry.text))
            || (self.delivery.actor_user_id.is_some()
                && entry.user_id == self.delivery.actor_user_id);
        if own_text {
            return;
        }
        let dash_id = self.dashboard_room_id_for(connection);
        let room_key = self.ai_room_key_for(connection, &dash_id);
        let anchor = session
            .anchor_name
            .clone()
            .or_else(|| self.anchor_name.clone());
        let label = anchor.clone().unwrap_or_else(|| dash_id.clone());
        let viewer_name = entry
            .user_id
            .as_ref()
            .and_then(|uid| session.profile.rules.gift_nicknames.get(uid))
            .cloned()
            .unwrap_or_else(|| entry.nickname.clone());
        let is_star_guardian = entry.supporter_title
            == Some(crate::moderation::events::SupporterTitle::StarGuardian);

        hub.observe_vip_chat(crate::moderation::ai::VipChatCandidate {
            dashboard_room_id: dash_id.clone(),
            room_key: room_key.clone(),
            platform: self.scope.platform().to_owned(),
            room_label: label.clone(),
            anchor_name: anchor.clone(),
            entry_id: entry.id.clone(),
            user_id: entry.user_id.clone().unwrap_or_default(),
            viewer_name,
            fan_level: entry.fan_level,
            is_star_guardian,
            text: entry.text.clone(),
            at_ms: entry.at_ms,
            timeline: session.timeline.clone(),
        });

        if !session.timed.is_active_enabled() {
            hub.observe_standalone_periodic_chat(
                &entry.id,
                crate::moderation::ai::PeriodicTrigger {
                    dashboard_room_id: dash_id,
                    room_key,
                    platform: self.scope.platform().to_owned(),
                    room_label: label,
                    anchor_name: anchor,
                    interval_seconds: session.profile.timed.interval_seconds,
                    min_comments: session.profile.timed.min_comments,
                    seed_messages: session.profile.timed.messages.clone(),
                    timeline: session.timeline.clone(),
                },
            );
        }
    }

    pub fn ai_snapshot(
        &self,
        dash_id: &str,
        fallback_label: &str,
        connection: Option<&str>,
    ) -> AiRoomSnapshot {
        if let Some(conn) = connection {
            if let Some(session) = self.sessions.get(conn) {
                let anchor = session
                    .anchor_name
                    .clone()
                    .or_else(|| self.anchor_name.clone());
                let label = anchor
                    .clone()
                    .unwrap_or_else(|| fallback_label.to_owned());
                return AiRoomSnapshot {
                    dashboard_id: dash_id.to_owned(),
                    room_key: self.ai_room_key_for(conn, dash_id),
                    platform: self.scope.platform().to_owned(),
                    label,
                    anchor_name: anchor,
                    seed_messages: session.profile.timed.messages.clone(),
                    timeline: session.timeline.clone(),
                };
            }
        }
        let room_key = if self.scope.platform() == "douyin" {
            crate::moderation::ai::config_store::make_room_key(
                "douyin",
                Some(&self.scope.room_key),
                dash_id,
            )
        } else {
            let identity = self
                .sessions
                .values()
                .find_map(|s| s.room_identity.as_deref());
            crate::moderation::ai::config_store::make_room_key("wechat_channels", identity, dash_id)
        };
        let anchor = self.anchor_name.clone();
        let label = anchor
            .clone()
            .unwrap_or_else(|| fallback_label.to_owned());
        let seed_messages = self
            .room_profiles
            .get(&self.scope.room_key)
            .map(|p| p.timed.messages.clone())
            .unwrap_or_else(|| self.timed_config.messages.clone());
        AiRoomSnapshot {
            dashboard_id: dash_id.to_owned(),
            room_key,
            platform: self.scope.platform().to_owned(),
            label,
            anchor_name: anchor,
            seed_messages,
            timeline: self.timeline.clone(),
        }
    }
}
