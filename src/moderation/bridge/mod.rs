use super::{
    AUTO_SEND, DOUYIN_ADAPTER, DOUYIN_DECODER, DOUYIN_FILL, DOUYIN_RECORDING, PANEL, RAW_CAPTURE,
    SDK, WECHAT_DESKTOP, WECHAT_FILL, WECHAT_PK_DIAGNOSTICS,
    engine::{Engine, RulesConfig},
    fill::{FillReport, FillSession, validate_text},
    journal::ProbeJournal,
    online::OnlinePreview,
    protocol::*,
    scheduler::SchedulerConfig,
};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use uuid::Uuid;


mod dashboard;
mod likes;
mod room_settings;
mod candidate;
mod drafts;
mod media_and_raw;

pub use dashboard::AiRoomSnapshot;
pub use room_settings::RoomRulesPatch;

struct Ticket {
    profile: Option<super::room_profiles::RoomProfile>,
    room_identity: Option<String>,
    deadline: Instant,
}
struct Session {
    room_identity: Option<String>,
    control_key: Option<String>,
    timeline: super::timeline::Timeline,
    anchor_name: Option<String>,
    last_manual_action: Option<String>,
    manual_fill: Option<FillSession>,
    profile: super::room_profiles::RoomProfile,
    next_like_period: Option<i64>,
    last_like_grant: Option<Instant>,
    clock_like_remaining: u32,
    clock_like_queued: Option<u32>,
    clock_like_attempted: bool,
    client_version: Option<String>,
    speech: super::speech::SpeechSession,
    client_id: Option<String>,
    collecting: bool,
    timed: super::timed::TimedMessages,
    keywords: super::keywords::KeywordReplies,
    token: String,
    binding: String,
    last_seen: Instant,
    acked_seq: u64,
    raw_acked_seq: u64,
    preview: Option<OnlinePreview>,
    candidate_preview: Option<super::candidate_preview::CandidatePreview>,
    fill: Option<FillSession>,
}

struct RoomState {
    enabled: bool,
    epoch: u64,
    timeline: super::timeline::Timeline,
}

pub struct ProbeBridge {
    pub scope: ProbeScope,
    pub relay_token: String,
    pub run_id: String,
    tickets: HashMap<String, Ticket>,
    sessions: HashMap<String, Session>,
    journal: ProbeJournal,
    pub counts: HashMap<String, u64>,
    pub total_events: usize,
    room_profiles: std::collections::BTreeMap<String, super::room_profiles::RoomProfile>,
    room_states: HashMap<String, RoomState>,
    candidate_config: super::candidate_preview::CandidatePreviewConfig,
    candidate_fill_only: bool,
    rules_preview: bool,
    scheduler_preview: bool,
    fill_preview: bool,
    automatic_send: bool,
    delivery: super::delivery::DeliveryConfig,
    timed_config: super::timed::TimedConfig,
    likes_config: super::likes::LikeConfig,
    keyword_config: super::keywords::KeywordConfig,
    task_id: Option<String>,
    prefix: String,
    account_budget: Option<std::sync::Arc<std::sync::Mutex<super::account_budget::AccountBudget>>>,
    raw_messages: bool,
    retention: super::retention::RetentionPolicy,
    last_cleanup: Instant,
    fill_test_text: Option<String>,
    rules_config: RulesConfig,
    scheduler_config: SchedulerConfig,
    started: Instant,
    storage_failed: bool,
    storage_warning: Option<String>,
    draining: bool,
    pub moderation_enabled: bool,
    control_epoch: u64,
    recording_ui: bool,
    unified_ui: bool,
    recording_request: Option<(String, String, Instant)>,
    recording_result: Option<Value>,
    recording_result_connection: Option<String>,
    timeline: super::timeline::Timeline,
    speech_request: Option<(String, String, Instant)>,
    speech_feedback: Option<String>,
    speech_feedback_connection: Option<String>,
    like_burst_request: Option<(String, String, u32, Instant)>,
    anchor_name: Option<String>,
    config_path: Option<std::path::PathBuf>,
    config_source: Option<Vec<u8>>,
    config_checked: Instant,
    config_error: Option<String>,
    ai_hub: Option<super::ai::AiHub>,
}

fn token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

impl ProbeBridge {
    pub fn new(scope: ProbeScope, journal: ProbeJournal) -> Self {
        let rules_config = super::engine::RulesConfig {
            overflow_template: if scope.platform() == "wechat_channels" {
                "感谢礼物飘屏".into()
            } else {
                RulesConfig::default().overflow_template
            },
            ..Default::default()
        };
        Self {
            scope,
            relay_token: token(),
            run_id: Uuid::new_v4().to_string(),
            tickets: HashMap::new(),
            sessions: HashMap::new(),
            journal,
            counts: HashMap::new(),
            total_events: 0,
            room_profiles: Default::default(),
            room_states: Default::default(),
            candidate_config: Default::default(),
            candidate_fill_only: false,
            rules_preview: false,
            scheduler_preview: false,
            fill_preview: false,
            automatic_send: false,
            delivery: Default::default(),
            timed_config: Default::default(),
            likes_config: Default::default(),
            keyword_config: Default::default(),
            task_id: None,
            prefix: PREFIX.into(),
            account_budget: None,
            raw_messages: false,
            retention: super::retention::RetentionPolicy {
                enabled: false,
                ..Default::default()
            },
            last_cleanup: Instant::now(),
            fill_test_text: None,
            rules_config,
            scheduler_config: SchedulerConfig::default(),
            started: Instant::now(),
            storage_failed: false,
            storage_warning: None,
            draining: false,
            moderation_enabled: true,
            control_epoch: 0,
            recording_ui: false,
            unified_ui: false,
            recording_request: None,
            recording_result: None,
            recording_result_connection: None,
            timeline: Default::default(),
            speech_request: None,
            speech_feedback: None,
            speech_feedback_connection: None,
            like_burst_request: None,
            anchor_name: None,
            config_path: None,
            config_source: None,
            config_checked: Instant::now(),
            config_error: None,
            ai_hub: None,
        }
    }

    pub fn set_ai_hub(&mut self, hub: super::ai::AiHub) {
        self.ai_hub = Some(hub);
    }

    pub fn configure_keywords(&mut self, config: super::keywords::KeywordConfig) -> Result<()> {
        if !self.sessions.is_empty() || !self.tickets.is_empty() {
            bail!("configuration is immutable after bootstrap");
        }
        config.validate(80)?;
        self.keyword_config = config;
        Ok(())
    }

    pub fn configure_likes(&mut self, config: super::likes::LikeConfig) -> Result<()> {
        config.validate(self.scope.platform())?;
        self.likes_config = config;
        Ok(())
    }
    pub fn configure_timed(&mut self, config: super::timed::TimedConfig) -> Result<()> {
        if !self.sessions.is_empty() || !self.tickets.is_empty() {
            bail!("configuration is immutable after bootstrap");
        }
        config.validate(80)?;
        self.timed_config = config;
        Ok(())
    }
    pub fn configure_delivery(&mut self, config: super::delivery::DeliveryConfig) -> Result<()> {
        if !self.sessions.is_empty() || !self.tickets.is_empty() {
            bail!("configuration is immutable after bootstrap");
        }
        config.validate()?;
        self.delivery = config;
        Ok(())
    }
    pub fn delivery_result(
        &mut self,
        bearer: &str,
        report: super::delivery::DeliveryReport,
    ) -> Result<Value> {
        self.authorize(bearer, &report.connection_id, &report.binding_id)?;
        if !self.scope.matches(&report.page_url) || self.storage_failed {
            bail!("invalid delivery scope");
        }
        report.validate(
            self.scope.platform(),
            self.delivery.actor_user_id.as_deref(),
        )?;
        let session = self
            .sessions
            .get_mut(&report.connection_id)
            .expect("authorized");
        let fill = if report.action_id.starts_with("manual-") {
            &mut session.manual_fill
        } else {
            &mut session.fill
        };
        fill.as_mut()
            .ok_or_else(|| anyhow::anyhow!("no fill session"))?
            .record_delivery(&report)?;
        if let Err(error) =
            self.journal
                .append_delivery(&self.run_id, &report.connection_id, &report)
        {
            self.record_storage_error(error)?;
        }
        let now = self.now();
        let session = self
            .sessions
            .get_mut(&report.connection_id)
            .expect("authorized");
        let fill = if report.action_id.starts_with("manual-") {
            &mut session.manual_fill
        } else {
            &mut session.fill
        };
        let (resumed, logs) = fill
            .as_mut()
            .expect("validated fill session")
            .reconcile_delivery(now, &report);
        if let Err(error) =
            self.journal
                .append_fill_audits(&self.run_id, &report.connection_id, &logs)
        {
            self.record_storage_error(error)?;
        }
        Ok(json!({"v":VERSION,"acked_action_id":report.action_id,"submission_resumed":resumed}))
    }
    pub fn configure_task(
        &mut self,
        id: &str,
        budget: std::sync::Arc<std::sync::Mutex<super::account_budget::AccountBudget>>,
    ) -> Result<()> {
        if !self.sessions.is_empty()
            || !self.tickets.is_empty()
            || !identifier(id, 64)
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            bail!("invalid task configuration");
        }
        self.task_id = Some(id.into());
        self.prefix = format!("/__live_archive/moderation/v2/tasks/{id}/");
        self.account_budget = Some(budget);
        Ok(())
    }

    pub fn configure_retention(&mut self, policy: super::retention::RetentionPolicy) -> Result<()> {
        if !self.sessions.is_empty() || !self.tickets.is_empty() {
            bail!("configuration is immutable after bootstrap");
        }
        policy.validate()?;
        self.retention = policy;
        Ok(())
    }
    // Storage failures should not disconnect the live session. Keep the warning
    // for the rest of this run: later successful writes cannot restore lost rows.
    fn record_storage_error(&mut self, error: anyhow::Error) -> Result<()> {
        if error
            .chain()
            .any(|cause| cause.downcast_ref::<rusqlite::Error>().is_some())
        {
            eprintln!("live-archive moderation: journal write failed: {error:#}");
            self.storage_warning = Some(format!(
                "本地记录保存失败，部分记录可能丢失；服务继续运行。请检查磁盘空间和权限（{error:#}）"
            ));
            Ok(())
        } else {
            Err(error)
        }
    }
    pub fn maintain_journal(&mut self, reclaim: bool) -> Result<()> {
        let now = chrono::Utc::now().timestamp_millis();
        let result = self.journal.cleanup(&self.retention, now, reclaim);
        self.last_cleanup = Instant::now();
        let report = match result {
            Ok(report) => report,
            Err(error) => {
                self.record_storage_error(error)?;
                return Ok(());
            }
        };
        if report.raw_captures_deleted > 0 || report.audit_rows_deleted > 0 || report.over_limit {
            eprintln!(
                "live-archive moderation: journal cleanup: {}",
                serde_json::to_string(&report)?
            );
        }
        Ok(())
    }

    /// Run potentially slow SQLite retention cleanup / VACUUM off the async worker threads.
    pub async fn maintain_journal_blocking(
        bridge: std::sync::Arc<std::sync::Mutex<Self>>,
        reclaim: bool,
    ) -> Result<()> {
        tokio::task::spawn_blocking(move || {
            bridge
                .lock()
                .map_err(|_| anyhow::anyhow!("bridge lock poisoned"))?
                .maintain_journal(reclaim)
        })
        .await
        .map_err(|e| anyhow::anyhow!("journal maintenance task failed: {e}"))?
    }

    pub fn enable_rules_preview(&mut self) {
        self.rules_preview = true;
    }

    pub fn begin_drain(&mut self) {
        for session in self.sessions.values_mut() {
            session.speech.stop();
        }
        self.draining = true;
        self.tickets.clear();
        let connections: Vec<_> = self.sessions.keys().cloned().collect();
        for connection in connections {
            let _ = self.cancel_candidate(&connection, "service_stopped");
        }
    }

    pub fn drain_finished(&mut self) -> bool {
        self.prune();
        self.sessions.is_empty()
    }

    pub fn configure(&mut self, rules: RulesConfig, scheduler: SchedulerConfig) -> Result<()> {
        if !self.sessions.is_empty() || !self.tickets.is_empty() {
            bail!("configuration is immutable after bootstrap; restart to apply changes");
        }
        Engine::new(rules.clone())?;
        scheduler.validate()?;
        self.rules_config = rules;
        self.scheduler_config = scheduler;
        Ok(())
    }

    pub fn enable_scheduler_preview(&mut self) {
        self.enable_rules_preview();
        self.scheduler_preview = true;
    }

    pub fn enable_automatic_send(&mut self) -> Result<()> {
        if !self.fill_preview
            || self.fill_test_text.is_some()
            || !self.tickets.is_empty()
            || !self.sessions.is_empty()
        {
            bail!("automatic sending requires fill mode without test text before bootstrap");
        }
        self.automatic_send = true;
        Ok(())
    }

    pub fn enable_candidate_fill_preview(&mut self, test_text: Option<String>) -> Result<()> {
        if self.scope.platform() != "wechat_channels"
            || !self.candidate_config.enabled
            || self.rules_preview
        {
            bail!("candidate fill requires an enabled WeChat target without other rules");
        }
        if let Some(text) = &test_text {
            validate_text(text)?;
        }
        self.candidate_fill_only = true;
        self.fill_preview = true;
        self.fill_test_text = test_text;
        Ok(())
    }
    pub fn enable_fill_preview(&mut self, test_text: Option<String>) -> Result<()> {
        if self.scope.platform() == "wechat_channels" {
            bail!("WeChat desktop adapter currently supports observation only");
        }
        if let Some(text) = &test_text {
            validate_text(text)?;
        }
        self.enable_scheduler_preview();
        self.fill_preview = true;
        self.fill_test_text = test_text;
        Ok(())
    }

    fn now(&self) -> u64 {
        self.started
            .elapsed()
            .as_millis()
            .min(u128::from(u64::MAX - 1_800_000)) as u64
    }

    fn prune(&mut self) {
        let now = Instant::now();
        self.tickets.retain(|_, ticket| ticket.deadline > now);
        let expired: Vec<_> = self
            .sessions
            .iter()
            .filter(|(_, s)| now.duration_since(s.last_seen) >= Duration::from_secs(30))
            .map(|(id, _)| id.clone())
            .collect();
        for connection in expired {
            let _ = self.cancel_candidate(&connection, "connection_expired");
            self.sessions.remove(&connection);
        }
    }

    /// Only authenticated local transports mint scoped single-use tickets.
    pub fn bootstrap_config(&mut self, relay: &str) -> Result<Value> {
        if self.draining {
            bail!("probe is draining");
        }
        self.refresh_file_settings();
        if self.scope.platform() == "wechat_channels"
            && (self.rules_preview || (self.fill_preview && !self.candidate_fill_only))
        {
            bail!("WeChat desktop adapter currently supports observation only");
        }
        self.prune();
        if relay != self.relay_token || self.tickets.len() >= 32 {
            bail!("bootstrap denied");
        }
        let ticket = token();
        self.tickets.insert(
            ticket.clone(),
            Ticket {
                profile: None,
                room_identity: None,
                deadline: Instant::now() + Duration::from_secs(60),
            },
        );
        let config = json!({"v":VERSION,"reload_handoff":true,"task_id":self.task_id,"ticket":ticket,"room_url":self.scope.room_url.as_str(),"adapter_id":self.scope.adapter(),"prefix":self.prefix,"rules_preview":self.rules_preview,"fill_preview":self.fill_preview,"manual_send":self.unified_ui,"automatic_send":self.automatic_send,"raw_messages":self.raw_messages,"delivery_actor_user_id":self.delivery.actor_user_id,"keyword_replies":self.keyword_config,"speech_recognition":self.unified_ui,"like_period_ledger":true,"likes":self.likes_config,"timed_messages":{"enabled":self.timed_config.enabled,"min_comments":self.timed_config.min_comments,"count_scope":self.timed_config.count_scope},"moderation_enabled":self.moderation_enabled,"control_epoch":self.control_epoch,"recording":self.recording_ui,"unified_ui":self.unified_ui,"input_open_test":self.scope.platform()=="wechat_channels" && self.fill_test_text.is_some(),"wait_for_input":self.unified_ui || self.automatic_send || self.candidate_fill_only || (self.fill_preview && !self.rules_config.gift_show_quantity)});
        Ok(config)
    }

    pub fn bootstrap(&mut self, relay: &str) -> Result<String> {
        self.bootstrap_for_room(relay, None)
    }
    pub fn bootstrap_for_room(&mut self, relay: &str, identity: Option<&str>) -> Result<String> {
        let mut config = self.bootstrap_config(relay)?;
        let identity = identity.filter(|id| {
            self.scope.platform() == "wechat_channels"
                && super::events::valid_user_id(id)
                && !id.trim().is_empty()
                && id.trim() == *id
        });
        let mut profile = identity
            .and_then(|id| self.room_profiles.get(id))
            .cloned()
            .unwrap_or_else(|| self.default_room_profile());
        config["room_profile"] = json!(
            identity
                .filter(|id| self.room_profiles.contains_key(*id))
                .unwrap_or("default")
        );
        if let Some(id) = identity {
            config["room_identity"] = json!(id);
            let state = self
                .room_states
                .entry(format!("I:{id}"))
                .or_insert_with(|| RoomState {
                    enabled: self.moderation_enabled,
                    epoch: 0,
                    timeline: Default::default(),
                });
            config["moderation_enabled"] = json!(state.enabled);
            config["control_epoch"] = json!(state.epoch);
            if profile.candidate.enabled {
                profile.candidate.recipient_user_id = Some(id.into());
            }
        }
        let recipient_pending =
            profile.candidate.enabled && profile.candidate.needs_page_identity();
        config["recipient_pending"] = json!(recipient_pending);
        if recipient_pending {
            profile.candidate.enabled = false;
        }
        profile.boot(&mut config);
        let ticket = self
            .tickets
            .get_mut(config["ticket"].as_str().expect("minted ticket"))
            .expect("minted ticket");
        ticket.profile = Some(profile);
        ticket.room_identity = identity.map(str::to_owned);

        if self.scope.platform() == "wechat_channels" {
            return Ok(format!(
                "(() => {{ const BOOT = {config};\n{SDK}\n{RAW_CAPTURE}\n{AUTO_SEND}\n{WECHAT_PK_DIAGNOSTICS}\n{WECHAT_DESKTOP}\n{WECHAT_FILL}\n{PANEL}\n}})();"
            ));
        }
        Ok(format!(
            "(() => {{ const BOOT = {config};\n{SDK}\n{RAW_CAPTURE}\n{AUTO_SEND}\n{DOUYIN_DECODER}\n{DOUYIN_ADAPTER}\n{DOUYIN_FILL}\nif(BOOT.recording||BOOT.speech_recognition){{{DOUYIN_RECORDING}}}\n{PANEL}\n}})();"
        ))
    }

    pub fn hello(&mut self, hello: Hello) -> Result<Value> {
        if self.draining {
            bail!("probe is draining");
        }
        if self.scope.platform() == "wechat_channels"
            && (self.rules_preview || (self.fill_preview && !self.candidate_fill_only))
        {
            bail!("WeChat desktop adapter currently supports observation only");
        }
        self.prune();
        if self.storage_failed {
            bail!("journal failed; restart required");
        }
        if hello.v != VERSION
            || hello.adapter_id != self.scope.adapter()
            || !identifier(&hello.document_id, 128)
            || !self.scope.matches(&hello.page_url)
            || hello
                .client_id
                .as_ref()
                .is_some_and(|id| Uuid::parse_str(id).is_err())
        {
            bail!("hello scope or version mismatch");
        }
        if !self.tickets.contains_key(&hello.ticket) {
            bail!("pairing denied");
        }
        self.refresh_file_settings();
        let mut profile = self
            .tickets
            .get(&hello.ticket)
            .and_then(|ticket| ticket.profile.clone())
            .unwrap_or_else(|| self.default_room_profile());
        let room_identity = self
            .tickets
            .get(&hello.ticket)
            .and_then(|ticket| ticket.room_identity.clone());
        // Direct/legacy bootstrap callers must also wait for a real target.
        if profile.candidate.needs_page_identity() {
            profile.candidate.enabled = false;
        }
        if profile.keywords.enabled
            && (!self.automatic_send || !self.fill_preview || self.fill_test_text.is_some())
        {
            bail!("keyword_replies requires automatic sending without fixed test text");
        }
        if profile.timed.enabled
            && (!self.automatic_send || !self.fill_preview || self.fill_test_text.is_some())
        {
            bail!("timed_messages requires automatic sending without fixed test text");
        }
        // A scoped, single-use ticket may replace only this tab's previous
        // document. Other tabs still cannot take over an automatic sender.
        if self.automatic_send {
            if let Some(client) = &hello.client_id {
                let previous: Vec<_> = self
                    .sessions
                    .iter()
                    .filter(|(_, s)| s.client_id.as_ref() == Some(client))
                    .map(|(id, _)| id.clone())
                    .collect();
                for connection in previous {
                    self.cancel_candidate(&connection, "document_stopped")?;
                    let now = self.now();
                    let records = self
                        .sessions
                        .get_mut(&connection)
                        .and_then(|s| s.fill.as_mut())
                        .map(|fill| fill.cancel(now, "document_stopped"))
                        .unwrap_or_default();
                    if let Err(error) =
                        self.journal
                            .append_fill_audits(&self.run_id, &connection, &records)
                    {
                        self.record_storage_error(error)?;
                    }
                    self.sessions.remove(&connection);
                }
            }
        }
        if self.sessions.len() >= 16
            || (self.automatic_send
                && self.scope.platform() == "douyin"
                && !self.sessions.is_empty())
        {
            bail!("pairing denied");
        }
        self.tickets.remove(&hello.ticket);
        let connection = Uuid::new_v4().to_string();
        let binding = Uuid::new_v4().to_string();
        let session_token = token();
        let control_key = if self.scope.platform() == "wechat_channels" {
            Some(
                room_identity
                    .as_ref()
                    .map(|id| format!("I:{id}"))
                    .unwrap_or_else(|| format!("U:{connection}")),
            )
        } else {
            None
        };
        let (room_enabled, timeline) = if let Some(key) = &control_key {
            let state = self
                .room_states
                .entry(key.clone())
                .or_insert_with(|| RoomState {
                    enabled: self.moderation_enabled,
                    epoch: 0,
                    timeline: Default::default(),
                });
            (state.enabled, state.timeline.clone())
        } else {
            (self.moderation_enabled, self.timeline.clone())
        };
        let mut manual_fill = if self.unified_ui {
            let mut fill = FillSession::new(
                connection.clone(),
                binding.clone(),
                hello.document_id.clone(),
                self.scope.room_url.to_string(),
                false,
            );
            fill.enable_automatic_send(self.scheduler_config.clone())?;
            Some(fill)
        } else {
            None
        };
        let mut fill = self.fill_preview.then(|| {
            FillSession::new(
                connection.clone(),
                binding.clone(),
                hello.document_id.clone(),
                self.scope.room_url.to_string(),
                self.fill_test_text.is_some(),
            )
        });
        if self.automatic_send {
            fill.as_mut()
                .expect("fill enabled")
                .enable_automatic_send(self.scheduler_config.clone())?;
        }
        let logs = if let (Some(fill), Some(text)) = (&mut fill, &self.fill_test_text) {
            fill.enqueue(
                self.now(),
                "fill-test-1".into(),
                text.clone(),
                // Fixed UI acceptance may need time to load and start collection.
                // Natural gift drafts keep their separate 20-second expiry.
                self.now() + 120_000,
            )
        } else {
            vec![]
        };
        if let Err(error) = self
            .journal
            .append_fill_audits(&self.run_id, &connection, &logs)
        {
            self.record_storage_error(error)?;
        }
        let preview = if self.rules_preview {
            let mut preview = OnlinePreview::with_rules(
                self.scope.room_key.clone(),
                format!("{}:{binding}", self.run_id),
                profile.rules.clone(),
            )?;
            if self.scheduler_preview {
                preview.configure_scheduler(self.scheduler_config.clone())?;
            }
            Some(preview)
        } else {
            None
        };
        self.sessions.insert(
            connection.clone(),
            Session {
                room_identity,
                control_key,
                timeline: timeline.clone(),
                anchor_name: None,
                last_manual_action: None,
                manual_fill: manual_fill.take(),
                profile: profile.clone(),
                next_like_period: None,
                last_like_grant: None,
                clock_like_remaining: 0,
                clock_like_queued: None,
                clock_like_attempted: false,
                client_version: hello.client_version.clone().filter(|v| {
                    v.len() <= 32
                        && v.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
                }),
                speech: super::speech::SpeechSession::with_timeline(timeline).with_archive(
                    super::speech::SpeechArchive::new(
                        self.journal.clone(),
                        self.run_id.clone(),
                        connection.clone(),
                    ),
                ),
                client_id: hello.client_id.clone(),
                collecting: self.scope.platform() != "wechat_channels",
                keywords: super::keywords::KeywordReplies::new(
                    profile.keywords.clone(),
                    room_enabled && self.scope.platform() != "wechat_channels",
                ),
                timed: super::timed::TimedMessages::new(
                    profile.timed.clone(),
                    self.now(),
                    room_enabled && self.scope.platform() != "wechat_channels",
                ),
                token: session_token.clone(),
                binding: binding.clone(),
                last_seen: Instant::now(),
                acked_seq: 0,
                raw_acked_seq: 0,
                fill,
                preview,
                candidate_preview: profile.candidate.enabled.then(|| {
                    super::candidate_preview::CandidatePreview::with_format(
                        profile
                            .candidate
                            .recipient_user_id
                            .clone()
                            .expect("validated target"),
                        &profile.rules,
                    )
                    .expect("validated rules format")
                }),
            },
        );
        Ok(
            json!({"v":VERSION,"mode":if self.automatic_send {"fill_and_send"} else if self.fill_preview {"fill_only"} else {"observe"},"connection_id":connection,"binding_id":binding,"token":session_token,"room_key":self.scope.room_key,"actor_verified":false,"send_chat":self.automatic_send,"acked_seq":0}),
        )
    }

    pub fn authorize_scope(&mut self, bearer: &str, scope: Poll) -> Result<()> {
        if self.draining || !self.recording_ui {
            bail!("recording unavailable");
        }
        if scope.v != VERSION || !self.scope.matches(&scope.page_url) {
            bail!("invalid scope");
        }
        self.authorize(bearer, &scope.connection_id, &scope.binding_id)
    }

    fn authorize(&mut self, bearer: &str, connection: &str, binding: &str) -> Result<()> {
        self.prune();
        let Some(session) = self.sessions.get_mut(connection) else {
            bail!("unknown connection");
        };
        if bearer != session.token || binding != session.binding {
            bail!("invalid binding");
        }
        session.last_seen = Instant::now();
        Ok(())
    }

    pub fn events(&mut self, bearer: &str, batch: EventBatch) -> Result<Value> {
        self.authorize(bearer, &batch.connection_id, &batch.binding_id)?;
        if self.storage_failed {
            bail!("journal failed; restart required");
        }
        if batch.v != VERSION
            || batch.events.is_empty()
            || batch.events.len() > 50
            || batch.first_seq == 0
        {
            bail!("invalid batch");
        }
        let acked = self.sessions[&batch.connection_id].acked_seq;
        if batch.first_seq > acked.saturating_add(1) {
            bail!("sequence gap");
        }
        let mut sanitized = Vec::new();
        for (index, event) in batch.events.iter().enumerate() {
            if batch.first_seq.checked_add(index as u64) != Some(event.seq) {
                bail!("batch sequence mismatch");
            }
            event.validate()?;
            sanitized.push(sanitize(event));
        }
        let new_count = sanitized.iter().filter(|e| e.seq > acked).count();
        if !self.raw_messages && self.total_events + new_count > 50_000 {
            bail!("probe event budget exceeded; restart with a fresh journal");
        }
        if let Err(error) = self
            .journal
            .append(&self.run_id, &batch.connection_id, &sanitized)
        {
            self.record_storage_error(error)?;
        }
        for event in sanitized
            .iter()
            .filter(|e| e.seq > acked && e.event_type == "room.profile")
        {
            if let Some(name) = event.payload["nickname"].as_str() {
                let name = name.trim();
                if !name.is_empty()
                    && name.chars().count() <= 128
                    && !name.chars().any(char::is_control)
                {
                    self.anchor_name = Some(name.to_owned());
                    if let Some(session) = self.sessions.get_mut(&batch.connection_id) {
                        session.anchor_name = Some(name.to_owned());
                    }
                }
            }
        }
        for event in sanitized
            .iter()
            .filter(|e| e.seq > acked && e.event_type == "recording.result")
        {
            if self
                .recording_request
                .as_ref()
                .is_some_and(|(id, connection, _)| {
                    connection == &batch.connection_id
                        && event.payload["request_id"].as_str() == Some(id.as_str())
                })
            {
                self.recording_result = Some(event.payload.clone());
                self.recording_request = None;
            }
        }
        let now = self.now();
        let mut logs = Vec::new();
        let room_enabled = self.room_control(&batch.connection_id).0;
        let draining = self.draining || !room_enabled;
        if let Some(preview) = self
            .sessions
            .get_mut(&batch.connection_id)
            .and_then(|s| if draining { None } else { s.preview.as_mut() })
        {
            for event in sanitized.iter().filter(|e| e.seq > acked) {
                logs.extend(preview.ingest(now, event)?);
            }
            // All deadline events in a batch precede advancing that deadline.
            logs.extend(preview.advance(now)?);
        }
        if let Err(error) = self
            .journal
            .append_audits(&self.run_id, &batch.connection_id, &logs)
        {
            self.record_storage_error(error)?;
        }
        for event in sanitized.iter().filter(|e| e.seq > acked) {
            let active = if event.event_type == "probe.status"
                && event.payload["stage"] == "wechat_collection_started"
            {
                Some(true)
            } else if event.event_type == "room.ended"
                || event.event_type == "probe.gap"
                || (event.event_type == "probe.status"
                    && matches!(
                        event.payload["stage"].as_str(),
                        Some("wechat_collection_paused" | "document_stopped")
                    ))
            {
                Some(false)
            } else {
                None
            };
            if let Some(active) = active {
                let session = self
                    .sessions
                    .get_mut(&batch.connection_id)
                    .expect("authorized");
                session.collecting = active;
                session.timed.set_active(now, active && room_enabled);
            }
            if !draining {
                let session = self
                    .sessions
                    .get_mut(&batch.connection_id)
                    .expect("authorized");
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
                session.timed.observe_comment(
                    now,
                    self.scope.platform(),
                    event,
                    own_text,
                    self.delivery.actor_user_id.as_deref(),
                );
            }
        }
        for event in sanitized.iter().filter(|e| e.seq > acked) {
            *self.counts.entry(event.event_type.clone()).or_default() += 1;
        }
        self.candidate_drafts(
            &batch.connection_id,
            now,
            &sanitized
                .iter()
                .filter(|e| e.seq > acked)
                .cloned()
                .collect::<Vec<_>>(),
        )?;
        self.collect_fill(&batch.connection_id, now, &logs)?;
        self.keyword_drafts(
            &batch.connection_id,
            now,
            &sanitized
                .iter()
                .filter(|e| e.seq > acked)
                .cloned()
                .collect::<Vec<_>>(),
        )?;
        self.total_events += new_count;
        let timeline = self.sessions[&batch.connection_id].timeline.clone();
        for event in sanitized.iter().filter(|e| e.seq > acked) {
            let own_sent = {
                let session = &self.sessions[&batch.connection_id];
                (self.delivery.actor_user_id.is_some()
                    && event.user_id == self.delivery.actor_user_id)
                    || event.payload["content"].as_str().is_some_and(|text| {
                        session
                            .fill
                            .as_ref()
                            .is_some_and(|fill| fill.is_own_text(text))
                            || session
                                .manual_fill
                                .as_ref()
                                .is_some_and(|fill| fill.is_own_text(text))
                    })
            };
            if let Some(entry) = timeline.observe_entry_with_own(event, own_sent) {
                if !self.draining {
                    self.notify_ai_chat(&batch.connection_id, &entry);
                }
            }
        }
        let last = sanitized.last().expect("nonempty validated").seq.max(acked);
        self.sessions
            .get_mut(&batch.connection_id)
            .expect("authorized session")
            .acked_seq = last;
        Ok(json!({"v":VERSION,"acked_seq":last}))
    }

    pub fn poll(&mut self, bearer: &str, poll: Poll) -> Result<Value> {
        if poll.v != VERSION || !self.scope.matches(&poll.page_url) {
            // Validate the bearer before revoking, so unauthenticated callers
            // cannot evict an otherwise healthy page.
            self.authorize(bearer, &poll.connection_id, &poll.binding_id)?;
            self.cancel_candidate(&poll.connection_id, "page_changed")?;
            self.sessions.remove(&poll.connection_id);
            bail!("page changed; binding revoked");
        }
        self.authorize(bearer, &poll.connection_id, &poll.binding_id)?;
        self.refresh_file_settings();
        if self.last_cleanup.elapsed() >= Duration::from_secs(60) {
            self.maintain_journal(false)?;
        }
        if self.storage_failed {
            bail!("journal failed; restart required");
        }
        if self.draining {
            return Ok(
                json!({"v":VERSION,"mode":"observe","send_chat":false,"draining":true,"commands":[],"previews":[],"candidate_preview":self.candidate_status(&poll.connection_id)}),
            );
        }
        let now = self.now();
        let room_enabled = self.room_control(&poll.connection_id).0;
        let logs = if let Some(preview) = self.sessions.get_mut(&poll.connection_id).and_then(|s| {
            if room_enabled {
                s.preview.as_mut()
            } else {
                None
            }
        }) {
            preview.advance(now)?
        } else {
            Vec::new()
        };
        if let Err(error) = self
            .journal
            .append_audits(&self.run_id, &poll.connection_id, &logs)
        {
            self.record_storage_error(error)?;
        }
        self.candidate_drafts(&poll.connection_id, now, &[])?;
        self.collect_fill(&poll.connection_id, now, &logs)?;
        let wait_for_input = self.automatic_send
            || self.candidate_fill_only
            || (self.fill_preview && !self.rules_config.gift_show_quantity);
        let session = self
            .sessions
            .get_mut(&poll.connection_id)
            .expect("authorized");
        let paused = !room_enabled
            || session
                .preview
                .as_ref()
                .is_some_and(|p| p.status()["paused"] == true)
            || session
                .candidate_preview
                .as_ref()
                .is_some_and(|p| p.status(now)["paused"] == true);
        let shared = self.account_budget.clone();
        let mut account_guard = shared
            .as_ref()
            .map(|budget| {
                budget
                    .lock()
                    .map_err(|_| anyhow::anyhow!("account budget poisoned"))
            })
            .transpose()?;
        let budget_ready = account_guard.as_mut().is_none_or(|g| g.ready());
        let account_ready = !self.automatic_send || budget_ready;
        let pending_interactions = session
            .preview
            .as_ref()
            .is_some_and(|p| p.has_pending_dispatch())
            || session
                .candidate_preview
                .as_ref()
                .is_some_and(|p| p.status(now)["pending_users"].as_u64().unwrap_or(0) > 0);
        let dash_id = self.dashboard_room_id_for(&poll.connection_id);
        let room_key = self.ai_room_key_for(&poll.connection_id, &dash_id);
        let ai_periodic = self
            .ai_hub
            .as_ref()
            .is_some_and(|hub| hub.is_periodic_ai_mode(&room_key));
        let session = self
            .sessions
            .get_mut(&poll.connection_id)
            .expect("authorized");
        let timed_ready = !paused
            && account_ready
            && poll.input_ready == Some(true)
            && !pending_interactions
            && session
                .fill
                .as_ref()
                .is_some_and(|f| f.ready_for_timed(now));
        let mut timed_logs = vec![];
        if ai_periodic {
            if session.timed.check_and_consume_window(now, !paused) {
                if let Some(hub) = &self.ai_hub {
                    let cfg = session.timed.config();
                    let anchor = session.anchor_name.clone().or_else(|| self.anchor_name.clone());
                    let label = anchor.clone().unwrap_or_else(|| dash_id.clone());
                    hub.trigger_periodic(super::ai::PeriodicTrigger {
                        dashboard_room_id: dash_id,
                        room_key,
                        platform: self.scope.platform().to_owned(),
                        room_label: label,
                        anchor_name: anchor,
                        interval_seconds: cfg.interval_seconds,
                        min_comments: cfg.min_comments,
                        seed_messages: cfg.messages.clone(),
                        timeline: session.timeline.clone(),
                    });
                }
            }
        } else if let Some(text) = session.timed.tick(now, timed_ready) {
            let id = format!("timed-{}", Uuid::new_v4());
            timed_logs.extend(session.fill.as_mut().expect("timed fill enabled").enqueue(
                now,
                id,
                text,
                now + 20000,
            ));
        }
        let auto_in_flight = session
            .fill
            .as_ref()
            .is_some_and(|fill| fill.has_in_flight());
        let (manual_commands, mut manual_logs) = session
            .manual_fill
            .as_mut()
            .map(|fill| {
                fill.issue_when_ready(
                    now,
                    false,
                    budget_ready && !auto_in_flight && poll.input_ready == Some(true),
                )
            })
            .unwrap_or_default();
        let manual_in_flight = session
            .manual_fill
            .as_ref()
            .is_some_and(|fill| fill.has_in_flight());
        let manual_waiting = session
            .manual_fill
            .as_ref()
            .is_some_and(|fill| fill.status()["pending"].as_u64().unwrap_or(0) > 0);
        let (auto_commands, mut fill_logs) = session
            .fill
            .as_mut()
            .map(|fill| {
                fill.issue_when_ready(
                    now,
                    paused,
                    account_ready
                        && !manual_in_flight
                        && !manual_waiting
                        && (!wait_for_input || poll.input_ready == Some(true)),
                )
            })
            .unwrap_or_default();
        let mut commands = manual_commands;
        commands.extend(auto_commands);
        timed_logs.append(&mut manual_logs);
        timed_logs.append(&mut fill_logs);
        let fill_logs = timed_logs;
        if !commands.is_empty()
            && (self.automatic_send || commands[0].action_id.starts_with("manual-"))
        {
            if let Some(budget) = account_guard.as_mut() {
                budget.reserve();
            }
        }
        drop(account_guard);
        if let Err(error) =
            self.journal
                .append_fill_audits(&self.run_id, &poll.connection_id, &fill_logs)
        {
            self.record_storage_error(error)?;
        }
        let fill = self.sessions[&poll.connection_id]
            .fill
            .as_ref()
            .map(FillSession::status);
        let (rules, previews) = if let Some(preview) = self
            .sessions
            .get_mut(&poll.connection_id)
            .and_then(|s| s.preview.as_mut())
        {
            (preview.status(), preview.drain())
        } else {
            (Value::Null, Vec::new())
        };
        Ok(
            json!({"v":VERSION,"mode":if self.automatic_send {"fill_and_send"} else if self.fill_preview {"fill_only"} else {"observe"},"commands":commands,"fill":fill,"manual_pending":self.sessions[&poll.connection_id].manual_fill.as_ref().map(|f|f.status()["pending"].clone()).unwrap_or(json!(0)),"send_chat":self.automatic_send,"rules":rules,"previews":previews,"candidate_preview":self.candidate_status(&poll.connection_id),"timed_messages":self.sessions[&poll.connection_id].timed.status(now),"keyword_replies":self.sessions[&poll.connection_id].keywords.status(),"likes_config":self.sessions[&poll.connection_id].profile.likes,"moderation_control":self.control_status_for(&poll.connection_id),"speech_request":self.speech_request.as_ref().filter(|(_,connection,at)|connection==&poll.connection_id && at.elapsed()<Duration::from_secs(15)).map(|(id,_,_)|id),"recording_request":self.recording_request.as_ref().filter(|(_,connection,at)|connection==&poll.connection_id && at.elapsed()<Duration::from_secs(15)).map(|(id,_,_)|id),"like_burst":self.like_burst_request.as_ref().filter(|(_,connection,_,at)|connection==&poll.connection_id && at.elapsed()<Duration::from_secs(15)).map(|(id,_,count,_)|json!({"id":id,"count":count}))}),
        )
    }

    pub fn fill_result(&mut self, bearer: &str, report: FillReport) -> Result<Value> {
        self.authorize(bearer, &report.connection_id, &report.binding_id)?;
        if self.storage_failed || report.v != VERSION || !self.scope.matches(&report.page_url) {
            bail!("fill result scope or journal unavailable");
        }
        let now = self.now();
        let session = self
            .sessions
            .get_mut(&report.connection_id)
            .expect("authorized");
        let records = if report.action_id.starts_with("manual-") {
            &mut session.manual_fill
        } else {
            &mut session.fill
        }
        .as_mut()
        .ok_or_else(|| anyhow::anyhow!("fill-only mode disabled"))?
        .report(now, &report)?;
        if let Err(error) =
            self.journal
                .append_fill_audits(&self.run_id, &report.connection_id, &records)
        {
            self.record_storage_error(error)?;
        }
        Ok(json!({"v":VERSION,"acked_action_id":report.action_id,"send_chat":self.automatic_send}))
    }

    pub fn goodbye(&mut self, bearer: &str, poll: Poll) -> Result<Value> {
        self.authorize(bearer, &poll.connection_id, &poll.binding_id)?;
        self.cancel_candidate(&poll.connection_id, "document_stopped")?;
        let now = self.now();
        let records = self
            .sessions
            .get_mut(&poll.connection_id)
            .expect("authorized")
            .fill
            .as_mut()
            .map(|fill| fill.cancel(now, "document_stopped"))
            .unwrap_or_default();
        if let Err(error) =
            self.journal
                .append_fill_audits(&self.run_id, &poll.connection_id, &records)
        {
            self.record_storage_error(error)?;
        }
        self.sessions.remove(&poll.connection_id);
        Ok(json!({"v":VERSION,"stopped":true}))
    }

    pub fn summary(&mut self) -> Value {
        self.prune();
        let decoding = if self.scope.platform() == "wechat_channels" {
            "wechat.msg_list.type1.candidate.v1"
        } else if self.rules_preview {
            "douyin.pb.v1_candidate"
        } else {
            "not_implemented"
        };
        json!({"mode":if self.automatic_send {"fill_and_send"} else if self.fill_preview {"fill_only"} else {"observe"},"send_chat":self.automatic_send,"run_id":self.run_id,"room_key":self.scope.room_key,"active_connections":self.sessions.len(),"event_count":self.total_events,"event_types":self.counts,"actor_verified":false,"network_decoding":decoding,"rules_preview":self.rules_preview,"scheduler_preview":self.scheduler_preview,"fill_preview":self.fill_preview,"storage_failed":self.storage_failed,"raw_messages":self.raw_messages,"coverage":"observed_only","candidate_preview":self.candidate_config.enabled,"candidate_fill_only":self.candidate_fill_only})
    }
}
