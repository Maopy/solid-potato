//! AI Studio coordinator: persistent profiles, review queue, VIP throttle watcher, and periodic AI copy.
pub mod config_store;
pub mod generator;
pub mod skills;

use crate::{
    credentials::{CredentialStore, SystemCredentialStore},
    moderation::{dashboard, deepseek, timeline::Timeline},
};
use anyhow::{Context, Result, bail};
use config_store::{
    AiStudioConfig, ApiProtocol, ProviderProfileConfig, RoomAiProfile, VipReplyOverride,
    find_builtin_provider, make_room_key, validate_base_url, validate_model_id,
    validate_provider_id,
};
use generator::{GenerationContext, generate_cloud_llm, generate_local_startlux};
use serde::Serialize;
use serde_json::{Value, json};
use skills::{
    Skill, fits_platform, load_all_skills, measure_platform_units, platform_unit_limit,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const MAX_REVIEW_ITEMS: usize = 60;
const MAX_SENT_HISTORY_PER_ROOM: usize = 15;

#[derive(Clone, Debug, Serialize)]
pub struct RoomDeliveryStatus {
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ReviewItem {
    pub id: String,
    pub seq: u64,
    pub created_at_ms: i64,
    pub skill_id: String,
    pub skill_name: String,
    pub angle: String,
    pub engine_used: String,
    pub priority_vip: bool,
    pub universal_multi_room: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_room_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_room_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_summary: Option<String>,
    pub text: String,
    pub dismissed: bool,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub dismissed_rooms: BTreeSet<String>,
    pub sent_count: u32,
    pub deliveries: BTreeMap<String, RoomDeliveryStatus>,
}

#[derive(Clone)]
pub struct VipChatCandidate {
    pub dashboard_room_id: String,
    pub room_key: String,
    pub platform: String,
    pub room_label: String,
    pub anchor_name: Option<String>,
    pub entry_id: String,
    pub user_id: String,
    pub viewer_name: String,
    pub fan_level: Option<u32>,
    pub is_star_guardian: bool,
    pub text: String,
    pub at_ms: i64,
    pub timeline: Timeline,
}

#[derive(Clone)]
pub struct PeriodicTrigger {
    pub dashboard_room_id: String,
    pub room_key: String,
    pub platform: String,
    pub room_label: String,
    pub anchor_name: Option<String>,
    pub interval_seconds: u64,
    pub min_comments: u64,
    pub seed_messages: Vec<String>,
    pub timeline: Timeline,
}

struct VipRoomWindow {
    last_fired: Option<Instant>,
    pending: Option<VipChatCandidate>,
    timer_running: bool,
    seen_entries: VecDeque<String>,
}

struct StandalonePeriodicWindow {
    due: Instant,
    comments: u64,
    seen_entries: VecDeque<String>,
}

struct MutableState {
    enabled: bool,
    config: AiStudioConfig,
    credentials: Arc<dyn CredentialStore>,
    skills: Vec<Skill>,
    next_seq: u64,
    queue: VecDeque<ReviewItem>,
    sent_history: HashMap<String, VecDeque<String>>,
    prompt_tokens: u64,
    completion_tokens: u64,
    total_tokens: u64,
    circuit_tripped: bool,
    last_notice: Option<String>,
    vip_windows: HashMap<String, VipRoomWindow>,
    periodic_windows: HashMap<String, StandalonePeriodicWindow>,
}

#[derive(Clone)]
pub struct AiHub {
    config_dir: PathBuf,
    inner: Arc<Mutex<MutableState>>,
}

impl AiHub {
    pub fn load(config_dir: PathBuf) -> Result<Self> {
        let had_file = config_store::config_file_path(&config_dir).exists();
        let mut config = config_store::load_from_dir(&config_dir).unwrap_or_default();
        let store: Arc<dyn CredentialStore> = Arc::new(SystemCredentialStore);
        // Seamless upgrade from legacy single-provider DeepSeek settings if user had a saved key.
        if !had_file || config.providers.is_empty() {
            let has_ds_key = deepseek::has_provider_key(store.as_ref(), "deepseek").unwrap_or(false);
            let has_tp_key =
                deepseek::has_provider_key(store.as_ref(), "tokenplus").unwrap_or(false);
            if let Some(legacy) = deepseek::legacy_custom_settings(store.as_ref()) {
                let entry = config.providers.entry("deepseek".to_owned()).or_default();
                if entry.model.is_empty() {
                    entry.model = legacy.model;
                }
                if entry.base_url.is_empty() {
                    entry.base_url = legacy.base_url;
                }
            }
            if !had_file && has_ds_key && !has_tp_key {
                config.engine.active_provider = "deepseek".to_owned();
            }
        }
        let initial_enabled = config.engine.start_enabled;
        let skills = load_all_skills(Some(&config_dir));
        let hub = Self {
            config_dir,
            inner: Arc::new(Mutex::new(MutableState {
                enabled: initial_enabled,
                config,
                credentials: store,
                skills,
                next_seq: 1,
                queue: VecDeque::new(),
                sent_history: HashMap::new(),
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                circuit_tripped: false,
                last_notice: None,
                vip_windows: HashMap::new(),
                periodic_windows: HashMap::new(),
            })),
        };
        hub.sync_scoring_backend();
        Ok(hub)
    }

    fn sync_scoring_backend_with(config: &AiStudioConfig, store: Arc<dyn CredentialStore>) {
        let backend = match config.resolve_scoring_provider() {
            Ok(Some(provider)) => crate::moderation::decision::ScoringBackend::CloudLlm {
                provider,
                credentials: store,
            },
            Ok(None) | Err(_) => crate::moderation::decision::ScoringBackend::LocalStartLux,
        };
        crate::moderation::decision::set_backend(backend);
    }

    pub fn sync_scoring_backend(&self) {
        if let Ok(guard) = self.inner.lock() {
            Self::sync_scoring_backend_with(&guard.config, guard.credentials.clone());
        }
    }

    pub fn scoring_model_summary(&self) -> Value {
        let Ok(guard) = self.inner.lock() else {
            return json!({
                "mode": "local_startlux",
                "provider_id": "tokenplus",
                "model": "",
                "effective_model": crate::moderation::decision::MODEL,
                "effective_label": "本地 StartLux",
            });
        };
        let sc = &guard.config.scoring;
        let (effective_model, effective_label) = match guard.config.resolve_scoring_provider() {
            Ok(Some(p)) => {
                let prefix = if sc.mode == "follow_ai" {
                    "复用 AI 场控 · "
                } else {
                    ""
                };
                (p.model.clone(), format!("{prefix}{} / {}", p.name, p.model))
            }
            _ => (
                crate::moderation::decision::MODEL.to_owned(),
                if sc.mode == "follow_ai" {
                    "复用 AI 场控 · 本地 StartLux".to_owned()
                } else {
                    "本地 StartLux".to_owned()
                },
            ),
        };
        json!({
            "mode": sc.mode,
            "provider_id": sc.provider_id,
            "model": sc.model,
            "effective_model": effective_model,
            "effective_label": effective_label,
        })
    }

    pub fn replace_credential_store(&self, store: Arc<dyn CredentialStore>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.credentials = store;
            Self::sync_scoring_backend_with(&guard.config, guard.credentials.clone());
        }
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.lock().map(|g| g.enabled).unwrap_or(false)
    }

    pub fn is_periodic_ai_mode(&self, room_key: &str) -> bool {
        let Ok(guard) = self.inner.lock() else {
            return false;
        };
        guard.enabled
            && guard.config.features.periodic_copy
            && !guard.circuit_tripped
            && guard
                .config
                .rooms
                .get(room_key)
                .is_some_and(|r| r.periodic_mode == "ai")
    }

    pub fn unread_review_count(&self) -> usize {
        let Ok(guard) = self.inner.lock() else {
            return 0;
        };
        guard
            .queue
            .iter()
            .filter(|item| {
                !item.dismissed
                    && (item.sent_count == 0
                        || item.deliveries.values().any(|d| d.error.is_some()))
            })
            .count()
    }

    /// Return only the single newest unsent/undismissed candidate applicable to `dash_id` for the main dashboard popup bar.
    pub fn latest_pending_for_room(
        &self,
        dash_id: &str,
        room_key: &str,
        fallback_anchor: Option<&str>,
        platform: &str,
    ) -> Option<Value> {
        let guard = self.inner.lock().ok()?;
        if !guard.enabled {
            return None;
        }
        let host = guard
            .config
            .rooms
            .get(room_key)
            .map(|r| r.host_nickname.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                fallback_anchor
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "主播".to_owned());

        for item in &guard.queue {
            if item.dismissed
                || item.dismissed_rooms.contains(dash_id)
                || item
                    .deliveries
                    .get(dash_id)
                    .is_some_and(|d| d.error.is_none())
            {
                continue;
            }
            let matches_room = if item.universal_multi_room {
                true
            } else {
                item.sent_count == 0 && item.source_room_id.as_deref() == Some(dash_id)
            };
            if !matches_room {
                continue;
            }
            let rendered = item
                .text
                .replace("{主播}", &host)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if !fits_platform(&rendered, platform) {
                continue;
            }
            return Some(json!({
                "id": item.id,
                "seq": item.seq,
                "skill_id": item.skill_id,
                "skill_name": item.skill_name,
                "priority_vip": item.priority_vip,
                "trigger_summary": item.trigger_summary,
                "text": item.text,
                "rendered_text": rendered,
                "created_at_ms": item.created_at_ms,
            }));
        }
        None
    }

    pub fn bootstrap_state(&self, active_rooms: &[Value]) -> Result<Value> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("AI 状态不可用"))?;
        guard.skills = load_all_skills(Some(&self.config_dir));

        let mut enriched_rooms = Vec::new();
        for r in active_rooms {
            let dash_id = r["id"].as_str().unwrap_or("");
            let platform = r["platform"].as_str().unwrap_or("");
            let identity = r["room_identity"].as_str();
            let room_key = make_room_key(platform, identity, dash_id);
            let anchor_name = r["anchor_name"].as_str();
            let mut profile = guard.config.rooms.get(&room_key).cloned().unwrap_or_default();
            if profile.host_nickname.is_empty() {
                if let Some(anchor) = anchor_name.filter(|s| !s.trim().is_empty()) {
                    profile.host_nickname = anchor.chars().take(24).collect();
                }
            }
            let effective_vip = guard.config.effective_vip_for(&room_key);
            let mut merged = r.clone();
            merged["room_key"] = json!(room_key);
            merged["ai_profile"] = serde_json::to_value(&profile)?;
            merged["effective_vip"] = serde_json::to_value(&effective_vip)?;
            merged["unit_limit"] = json!(platform_unit_limit(platform));
            enriched_rooms.push(merged);
        }

        let local_startlux_installed = crate::moderation::decision::Config::discover()
            .ok()
            .flatten()
            .is_some();

        let active_resolved = guard.config.resolve_active_provider()?;
        let store = guard.credentials.clone();
        let mut providers_json = Vec::new();
        let mut configured_provider_count = 0usize;
        let mut active_cloud_ready = false;
        for p in guard.config.all_resolved_providers() {
            let has_key = deepseek::has_provider_key(store.as_ref(), &p.id).unwrap_or(false);
            if has_key {
                configured_provider_count += 1;
            }
            let ready = has_key || !p.requires_key;
            let is_active = p.id == active_resolved.id;
            if is_active {
                active_cloud_ready = ready;
            }
            let mut val = serde_json::to_value(&p)?;
            val["active"] = json!(is_active);
            val["configured"] = json!(has_key);
            val["ready"] = json!(ready);
            providers_json.push(val);
        }

        Ok(json!({
            "enabled": guard.enabled,
            "config": guard.config,
            "providers": providers_json,
            "skills": guard.skills,
            "rooms": enriched_rooms,
            "queue": guard.queue,
            "unread_count": guard.queue.iter().filter(|i| !i.dismissed && (i.sent_count == 0 || i.deliveries.values().any(|d| d.error.is_some()))).count(),
            "usage": {
                "prompt_tokens": guard.prompt_tokens,
                "completion_tokens": guard.completion_tokens,
                "total_tokens": guard.total_tokens,
                "max_session_tokens": guard.config.engine.max_session_tokens,
                "circuit_tripped": guard.circuit_tripped,
            },
            "last_notice": guard.last_notice,
            "engines": {
                "local_startlux_installed": local_startlux_installed,
                "cloud_configured": active_cloud_ready,
                "active_provider": active_resolved.id,
                "active_provider_name": active_resolved.name,
                "active_model": active_resolved.model,
                "configured_provider_count": configured_provider_count,
            }
        }))
    }

    pub fn update_settings(&self, patch: &Value) -> Result<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("AI 状态不可用"))?;
        if let Some(en) = patch["enabled"].as_bool() {
            guard.enabled = en;
            if !en {
                for w in guard.vip_windows.values_mut() {
                    w.pending = None;
                }
                guard.last_notice = None;
            }
        }
        let mut next = guard.config.clone();
        if let Some(engine) = patch.get("engine") {
            if let Some(mode) = engine["mode"].as_str() {
                next.engine.mode = mode.trim().to_owned();
            }
            if let Some(max_t) = engine["max_session_tokens"].as_u64() {
                next.engine.max_session_tokens = max_t;
            }
            if let Some(ap) = engine["active_provider"].as_str() {
                next.engine.active_provider = ap.trim().to_owned();
            }
        }
        if let Some(scoring) = patch.get("scoring") {
            if let Some(mode) = scoring["mode"].as_str() {
                next.scoring.mode = mode.trim().to_owned();
            }
            if let Some(pid) = scoring["provider_id"].as_str() {
                next.scoring.provider_id = pid.trim().to_owned();
            }
            if let Some(model) = scoring["model"].as_str() {
                next.scoring.model = model.trim().to_owned();
            }
        }
        if let Some(features) = patch.get("features") {
            for (field, slot) in [
                ("periodic_copy", &mut next.features.periodic_copy),
                ("vip_exclusive_reply", &mut next.features.vip_exclusive_reply),
                ("talent_intro", &mut next.features.talent_intro),
                ("talent_stage_mc", &mut next.features.talent_stage_mc),
                ("talent_encore", &mut next.features.talent_encore),
                ("lively_cohost", &mut next.features.lively_cohost),
                ("invisible_wingman", &mut next.features.invisible_wingman),
            ] {
                if let Some(val) = features[field].as_bool() {
                    *slot = val;
                }
            }
        }
        if let Some(vip) = patch.get("vip_reply") {
            if let Some(sg) = vip["douyin_star_guardian"].as_bool() {
                next.vip_reply.douyin_star_guardian = sg;
            }
            if let Some(lv) = vip["douyin_min_fan_level"].as_u64() {
                next.vip_reply.douyin_min_fan_level = lv as u32;
            }
            if let Some(lv) = vip["wechat_min_fan_level"].as_u64() {
                next.vip_reply.wechat_min_fan_level = lv as u32;
            }
            if let Some(cd) = vip["cooldown_seconds"].as_u64() {
                next.vip_reply.cooldown_seconds = cd;
            }
        }
        if let Some(ctx) = patch.get("context") {
            if let Some(v) = ctx["include_speech"].as_bool() {
                next.context.include_speech = v;
            }
            if let Some(v) = ctx["max_speech_lines"].as_u64() {
                next.context.max_speech_lines = v as usize;
            }
            if let Some(v) = ctx["include_high_score_chat"].as_bool() {
                next.context.include_high_score_chat = v;
            }
            if let Some(v) = ctx["min_chat_score"].as_u64() {
                next.context.min_chat_score = v as u8;
            }
            if let Some(v) = ctx["max_chat_lines"].as_u64() {
                next.context.max_chat_lines = v as usize;
            }
        }
        if patch["reset_token_counter"].as_bool() == Some(true) {
            guard.prompt_tokens = 0;
            guard.completion_tokens = 0;
            guard.total_tokens = 0;
            guard.circuit_tripped = false;
            guard.last_notice = None;
        } else if guard.total_tokens < next.engine.max_session_tokens {
            guard.circuit_tripped = false;
        }
        if next != guard.config {
            config_store::save_to_dir(&self.config_dir, &mut next)?;
            guard.config = next;
        }
        Self::sync_scoring_backend_with(&guard.config, guard.credentials.clone());
        drop(guard);
        dashboard::notify_update();
        Ok(())
    }

    pub async fn handle_provider_action(
        &self,
        body: &Value,
        active_rooms: &[Value],
    ) -> Result<Value> {
        let action = body["action"].as_str().context("缺少平台操作类型 action")?;
        match action {
            "select" => {
                let pid = body["provider_id"]
                    .as_str()
                    .context("缺少平台标识 provider_id")?
                    .trim();
                validate_provider_id(pid)?;
                {
                    let mut guard = self
                        .inner
                        .lock()
                        .map_err(|_| anyhow::anyhow!("AI 状态不可用"))?;
                    let mut next = guard.config.clone();
                    if find_builtin_provider(pid).is_none() && !next.providers.contains_key(pid) {
                        bail!("平台「{pid}」不存在");
                    }
                    next.engine.active_provider = pid.to_owned();
                    if let Some(m) = body["model"].as_str().map(str::trim).filter(|s| !s.is_empty())
                    {
                        let valid_m = validate_model_id(m)?;
                        let entry = next.providers.entry(pid.to_owned()).or_default();
                        entry.model = valid_m;
                    }
                    if body["enable_cloud"].as_bool() == Some(true) {
                        next.engine.mode = "cloud_llm".to_owned();
                    }
                    config_store::save_to_dir(&self.config_dir, &mut next)?;
                    guard.config = next;
                }
                self.sync_scoring_backend();
                dashboard::notify_update();
                self.bootstrap_state(active_rooms)
            }
            "save_key" => {
                let pid = body["provider_id"]
                    .as_str()
                    .context("缺少平台标识 provider_id")?
                    .trim();
                let secret = body["api_key"].as_str().context("请输入 API Key")?;
                let store = {
                    let guard = self
                        .inner
                        .lock()
                        .map_err(|_| anyhow::anyhow!("AI 状态不可用"))?;
                    if find_builtin_provider(pid).is_none()
                        && !guard.config.providers.contains_key(pid)
                    {
                        bail!("请先保存该自定义平台信息，再保存其 API Key");
                    }
                    guard.credentials.clone()
                };
                deepseek::save_provider_key(store.as_ref(), pid, secret)?;
                dashboard::notify_update();
                self.bootstrap_state(active_rooms)
            }
            "delete_key" => {
                let pid = body["provider_id"]
                    .as_str()
                    .context("缺少平台标识 provider_id")?
                    .trim();
                let store = {
                    let guard = self
                        .inner
                        .lock()
                        .map_err(|_| anyhow::anyhow!("AI 状态不可用"))?;
                    guard.credentials.clone()
                };
                deepseek::delete_provider_key(store.as_ref(), pid)?;
                dashboard::notify_update();
                self.bootstrap_state(active_rooms)
            }
            "save" => {
                let pid = body["provider_id"]
                    .as_str()
                    .context("缺少平台标识 provider_id")?
                    .trim();
                validate_provider_id(pid)?;
                let maybe_key = body["api_key"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(k) = maybe_key {
                    deepseek::validate_secret(k)?;
                }
                let store = {
                    let mut guard = self
                        .inner
                        .lock()
                        .map_err(|_| anyhow::anyhow!("AI 状态不可用"))?;
                    let mut next = guard.config.clone();
                    let builtin = find_builtin_provider(pid);
                    let mut entry = next
                        .providers
                        .get(pid)
                        .cloned()
                        .unwrap_or_else(ProviderProfileConfig::default);
                    entry.custom = builtin.is_none();

                    if let Some(name) = body["name"].as_str() {
                        let trimmed_name = name.trim();
                        if let Some(meta) = builtin {
                            entry.name = if trimmed_name.is_empty() || trimmed_name == meta.name {
                                String::new()
                            } else {
                                trimmed_name.to_owned()
                            };
                        } else {
                            entry.name = trimmed_name.to_owned();
                        }
                    }
                    if let Some(proto_str) = body["protocol"].as_str() {
                        if proto_str.trim().is_empty() {
                            entry.protocol = None;
                        } else {
                            let parsed = ApiProtocol::parse(proto_str)?;
                            entry.protocol = match builtin {
                                Some(meta) if meta.protocol == parsed => None,
                                _ => Some(parsed),
                            };
                        }
                    }
                    if let Some(raw_url) = body["base_url"].as_str() {
                        let trimmed_url = raw_url.trim().trim_end_matches('/');
                        if let Some(meta) = builtin {
                            entry.base_url =
                                if trimmed_url.is_empty() || trimmed_url == meta.default_base_url {
                                    String::new()
                                } else {
                                    validate_base_url(trimmed_url)?
                                };
                        } else {
                            entry.base_url = validate_base_url(trimmed_url)?;
                        }
                    }
                    if let Some(raw_model) = body["model"].as_str() {
                        let trimmed_model = raw_model.trim();
                        if let Some(meta) = builtin {
                            entry.model =
                                if trimmed_model.is_empty() || trimmed_model == meta.default_model {
                                    String::new()
                                } else {
                                    validate_model_id(trimmed_model)?
                                };
                        } else {
                            entry.model = validate_model_id(trimmed_model)?;
                        }
                    }
                    if let Some(arr) = body["fallback_models"].as_array() {
                        entry.fallback_models = arr
                            .iter()
                            .filter_map(|v| v.as_str().map(str::trim))
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect();
                    }
                    if let Some(sort) = body["provider_sort"].as_str() {
                        entry.provider_sort = sort.trim().to_owned();
                    }
                    if let Some(tm) = body["thinking_mode"].as_str() {
                        let t = tm.trim();
                        entry.thinking_mode = if t.is_empty() || t == "disabled" {
                            String::new()
                        } else {
                            t.to_owned()
                        };
                    }
                    if let Some(arr) = body["provider_order"].as_array() {
                        entry.provider_order = arr
                            .iter()
                            .filter_map(|v| v.as_str().map(str::trim))
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect();
                    }
                    if let Some(arr) = body["saved_models"].as_array() {
                        entry.saved_models = arr
                            .iter()
                            .filter_map(|v| v.as_str().map(str::trim))
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect();
                    }

                    next.providers.insert(pid.to_owned(), entry);
                    if body["set_active"].as_bool().unwrap_or(true) {
                        next.engine.active_provider = pid.to_owned();
                    }
                    if body["enable_cloud"].as_bool() == Some(true) {
                        next.engine.mode = "cloud_llm".to_owned();
                    }
                    config_store::save_to_dir(&self.config_dir, &mut next)?;
                    guard.config = next;
                    guard.credentials.clone()
                };
                if let Some(k) = maybe_key {
                    deepseek::save_provider_key(store.as_ref(), pid, k)?;
                }
                self.sync_scoring_backend();
                dashboard::notify_update();
                self.bootstrap_state(active_rooms)
            }
            "delete_provider" => {
                let pid = body["provider_id"]
                    .as_str()
                    .context("缺少平台标识 provider_id")?
                    .trim();
                validate_provider_id(pid)?;
                let store = {
                    let mut guard = self
                        .inner
                        .lock()
                        .map_err(|_| anyhow::anyhow!("AI 状态不可用"))?;
                    let mut next = guard.config.clone();
                    next.providers.remove(pid);
                    if next.engine.active_provider == pid
                        && find_builtin_provider(pid).is_none()
                    {
                        next.engine.active_provider = "tokenplus".to_owned();
                    }
                    if next.scoring.provider_id == pid
                        && find_builtin_provider(pid).is_none()
                    {
                        next.scoring.provider_id = "tokenplus".to_owned();
                    }
                    config_store::save_to_dir(&self.config_dir, &mut next)?;
                    guard.config = next;
                    guard.credentials.clone()
                };
                if find_builtin_provider(pid).is_none()
                    || body["delete_key"].as_bool().unwrap_or(false)
                {
                    let _ = deepseek::delete_provider_key(store.as_ref(), pid);
                }
                self.sync_scoring_backend();
                dashboard::notify_update();
                self.bootstrap_state(active_rooms)
            }
            "fetch_models" | "test" => {
                let pid = body["provider_id"]
                    .as_str()
                    .context("缺少平台标识 provider_id")?
                    .trim();
                validate_provider_id(pid)?;
                let (store, mut resolved) = {
                    let guard = self
                        .inner
                        .lock()
                        .map_err(|_| anyhow::anyhow!("AI 状态不可用"))?;
                    let base = guard.config.resolve_provider(pid).or_else(|_| {
                        let name = body["name"]
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(pid);
                        let raw_url = body["base_url"].as_str().context("请填写接口地址")?;
                        let url = validate_base_url(raw_url)?;
                        let proto = body["protocol"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                            .map(ApiProtocol::parse)
                            .transpose()?
                            .unwrap_or(ApiProtocol::OpenaiChat);
                        let m = body["model"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                            .map(validate_model_id)
                            .transpose()?
                            .unwrap_or_else(|| "deepseek-chat".to_owned());
                        Ok::<_, anyhow::Error>(config_store::ResolvedProviderConfig {
                            id: pid.to_owned(),
                            name: name.to_owned(),
                            builtin: false,
                            custom: true,
                            protocol: proto,
                            requires_key: !config_store::is_loopback_url(&url),
                            resolved_endpoint: config_store::resolve_endpoint_url(&url, proto),
                            default_base_url: url.clone(),
                            base_url: url,
                            default_model: m.clone(),
                            model: m,
                            thinking_mode: "disabled".to_owned(),
                            preset_models: vec![],
                            saved_models: vec![],
                            fallback_models: vec![],
                            provider_sort: String::new(),
                            provider_order: vec![],
                            supports_unified_routing: true,
                            docs_url: String::new(),
                        })
                    })?;
                    (guard.credentials.clone(), base)
                };
                if let Some(raw_url) = body["base_url"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    resolved.base_url = validate_base_url(raw_url)?;
                    resolved.requires_key = !config_store::is_loopback_url(&resolved.base_url);
                }
                if let Some(raw_proto) = body["protocol"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    resolved.protocol = ApiProtocol::parse(raw_proto)?;
                }
                if let Some(raw_model) = body["model"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    resolved.model = validate_model_id(raw_model)?;
                }
                if let Some(raw_tm) = body["thinking_mode"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    resolved.thinking_mode = raw_tm.to_owned();
                }
                let api_key_override = body["api_key"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());

                if action == "fetch_models" {
                    let models =
                        deepseek::fetch_provider_models(store.as_ref(), &resolved, api_key_override)
                            .await?;
                    Ok(json!({ "models": models }))
                } else {
                    deepseek::test_provider_connection(store.as_ref(), &resolved, api_key_override)
                        .await
                }
            }
            _ => bail!("不支持的平台操作：{action}"),
        }
    }

    pub fn update_room_profile(&self, room_key: &str, patch: &Value) -> Result<RoomAiProfile> {
        if !config_store::valid_room_key(room_key) {
            bail!("直播间标识无效");
        }
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("AI 状态不可用"))?;
        let mut next = guard.config.clone();
        if !next.rooms.contains_key(room_key) && next.rooms.len() >= 64 {
            bail!("已保存的直播间配置数量已达上限");
        }
        let mut room = next.rooms.get(room_key).cloned().unwrap_or_default();
        if let Some(s) = patch["last_label"].as_str() {
            room.last_label = s.to_owned();
        }
        if let Some(s) = patch["host_nickname"].as_str() {
            room.host_nickname = s.to_owned();
        }
        if let Some(s) = patch["talent_type"].as_str() {
            room.talent_type = s.to_owned();
        }
        if let Some(s) = patch["audience_call"].as_str() {
            room.audience_call = s.to_owned();
        }
        if let Some(s) = patch["persona_notes"].as_str() {
            room.persona_notes = s.to_owned();
        }
        if let Some(s) = patch["periodic_mode"].as_str() {
            room.periodic_mode = s.to_owned();
        }
        if let Some(n) = patch["periodic_interval_seconds"].as_u64() {
            room.periodic_interval_seconds = n;
        }
        if let Some(n) = patch["periodic_min_comments"].as_u64() {
            room.periodic_min_comments = n;
        }
        if let Some(arr) = patch["favorite_emojis"].as_array() {
            room.favorite_emojis = arr
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
        }
        if let Some(arr) = patch["forbidden_words"].as_array() {
            room.forbidden_words = arr
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
        }
        if patch.get("vip_override").is_some() {
            if patch["vip_override"].is_null() {
                room.vip_override = None;
            } else {
                let ov: VipReplyOverride = serde_json::from_value(patch["vip_override"].clone())
                    .context("高牌阈值配置格式无效")?;
                room.vip_override = if ov.is_empty() { None } else { Some(ov) };
            }
        }
        next.rooms.insert(room_key.to_owned(), room);
        config_store::save_to_dir(&self.config_dir, &mut next)?;
        let saved = next.rooms[room_key].clone();
        guard.config = next;
        drop(guard);
        dashboard::notify_update();
        Ok(saved)
    }

    pub fn mutate_queue(
        &self,
        action: &str,
        draft_id: Option<&str>,
        text: Option<&str>,
        room_id: Option<&str>,
    ) -> Result<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| anyhow::anyhow!("AI 状态不可用"))?;
        match action {
            "edit" => {
                let id = draft_id.context("缺少候选 ID")?;
                let next_text = text.context("缺少修改后的文案")?.trim();
                crate::moderation::fill::validate_text(next_text)
                    .map_err(|_| anyhow::anyhow!("请输入 1 至 80 个字符，不能包含换行或控制字符"))?;
                let item = guard
                    .queue
                    .iter_mut()
                    .find(|i| i.id == id)
                    .context("候选文案不存在或已被清理")?;
                item.text = next_text.to_owned();
            }
            "dismiss" => {
                let id = draft_id.context("缺少候选 ID")?;
                if let Some(item) = guard.queue.iter_mut().find(|i| i.id == id) {
                    if let Some(rid) = room_id.map(str::trim).filter(|s| !s.is_empty()) {
                        item.dismissed_rooms.insert(rid.to_owned());
                        if !item.universal_multi_room {
                            item.dismissed = true;
                        }
                    } else {
                        item.dismissed = true;
                    }
                }
            }
            "clear_inactive" => {
                guard.queue.retain(|i| {
                    !i.dismissed
                        && (i.sent_count == 0
                            || i.deliveries.values().any(|d| d.error.is_some()))
                });
            }
            "clear_all" => {
                guard.queue.clear();
            }
            _ => bail!("未知的列表操作"),
        }
        drop(guard);
        dashboard::notify_update();
        Ok(())
    }

    pub fn prepare_text_for_room(
        &self,
        raw_text: &str,
        room_key: &str,
        fallback_anchor: Option<&str>,
        platform: &str,
    ) -> Result<String> {
        let host = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| anyhow::anyhow!("AI 状态不可用"))?;
            guard
                .config
                .rooms
                .get(room_key)
                .map(|r| r.host_nickname.trim().to_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    fallback_anchor
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "主播".to_owned())
        };
        let rendered = raw_text
            .replace("{主播}", &host)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        crate::moderation::fill::validate_text(&rendered)
            .map_err(|_| anyhow::anyhow!("文案需为 1 至 80 个单行字符，不含控制字符"))?;
        let units = measure_platform_units(&rendered, platform);
        let limit = platform_unit_limit(platform);
        if units > limit {
            bail!(
                "替换主播名后长度为 {units}，超出{}上限（{limit}），请精简后再发",
                if platform == "douyin" { "抖音" } else { "平台" }
            );
        }
        if !fits_platform(&rendered, platform) {
            bail!("文案格式不符合当前平台发送要求");
        }
        Ok(rendered)
    }

    pub fn record_delivery(
        &self,
        draft_id: Option<&str>,
        edited_text: &str,
        room_id: &str,
        room_key: &str,
        rendered_text: &str,
        status: RoomDeliveryStatus,
    ) {
        if let Ok(mut guard) = self.inner.lock() {
            if status.error.is_none() {
                let hist = guard.sent_history.entry(room_key.to_owned()).or_default();
                hist.retain(|t| t != rendered_text);
                hist.push_front(rendered_text.to_owned());
                hist.truncate(MAX_SENT_HISTORY_PER_ROOM);
            }
            if let Some(id) = draft_id {
                if let Some(item) = guard.queue.iter_mut().find(|i| i.id == id) {
                    if !edited_text.trim().is_empty() {
                        item.text = edited_text.trim().to_owned();
                    }
                    if status.error.is_none() {
                        item.sent_count = item.sent_count.saturating_add(1);
                    }
                    item.deliveries.insert(room_id.to_owned(), status);
                }
            }
        }
        dashboard::notify_update();
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn generate_manual(
        &self,
        skill_id: &str,
        universal_multi_room: bool,
        dashboard_room_id: Option<String>,
        room_key: Option<String>,
        platform: &str,
        room_label: Option<String>,
        fallback_anchor: Option<String>,
        talent_name: Option<String>,
        dedicate_to: Option<String>,
        user_hint: Option<String>,
        seed_messages: Vec<String>,
        timeline: Option<Timeline>,
    ) -> Result<Vec<ReviewItem>> {
        if skill_id == "talent-intro"
            && talent_name
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
        {
            bail!("请输入要报幕的才艺名称（例如：求佛）");
        }

        let (engine_mode, store, active_provider, ctx, trigger_summary) = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| anyhow::anyhow!("AI 状态不可用"))?;
            if !guard.enabled {
                bail!("调用模型生成文案当前已关闭，请先点击上方「开启模型生成」开关");
            }
            if !guard.config.features.is_skill_enabled(skill_id) {
                bail!("该功能分类开关当前已关闭，请先在上方开关栏启用");
            }
            if guard.config.engine.mode == "cloud_llm" && guard.circuit_tripped {
                bail!(
                    "本场云端 Token 已达软上限（{}），已自动熔断保护；可重置计数、调高上限或切至本地 StartLux 模式",
                    guard.config.engine.max_session_tokens
                );
            }
            let active_provider = guard.config.resolve_active_provider()?;
            let store = guard.credentials.clone();
            let skill = guard
                .skills
                .iter()
                .find(|s| s.id == skill_id)
                .cloned()
                .context("未找到指定的场控 Skill")?;
            let base_skill = guard
                .skills
                .iter()
                .find(|s| s.id == "live-stream-ops")
                .cloned()
                .unwrap_or_else(|| skill.clone());

            let profile = room_key
                .as_deref()
                .and_then(|k| guard.config.rooms.get(k).cloned())
                .unwrap_or_default();

            if skill_id == "talent-intro" {
                if let (Some(key), Some(talent)) = (room_key.as_deref(), talent_name.as_deref()) {
                    let mut next = guard.config.clone();
                    if next
                        .record_recent_talent(
                            key,
                            room_label.as_deref().unwrap_or(""),
                            talent,
                        )
                        .is_ok()
                        && config_store::save_to_dir(&self.config_dir, &mut next).is_ok()
                    {
                        guard.config = next;
                    }
                }
            }

            let include_context = skill_id != "talent-intro";
            let (recent_speech, recent_chat) = if include_context {
                extract_timeline_slice(timeline.as_ref(), &guard.config.context)
            } else {
                (vec![], vec![])
            };
            let recent_sent = room_key
                .as_deref()
                .and_then(|k| guard.sent_history.get(k))
                .map(|q| q.iter().cloned().collect())
                .unwrap_or_default();

            let summary = if skill_id == "talent-intro" {
                let formatted = skills::format_talent_title(
                    talent_name.as_deref().unwrap_or(""),
                    &profile.talent_type,
                );
                match dedicate_to.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(who) => Some(format!("才艺：{formatted} · 送给 {who}")),
                    None => Some(format!("才艺：{formatted}")),
                }
            } else {
                user_hint
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|h| format!("导播提示：{h}"))
            };

            (
                guard.config.engine.mode.clone(),
                store,
                active_provider,
                GenerationContext {
                    skill,
                    base_skill,
                    platform: platform.to_owned(),
                    universal_multi_room,
                    profile,
                    fallback_anchor,
                    talent_name,
                    dedicate_to,
                    user_hint,
                    target_comment: None,
                    seed_messages,
                    recent_speech,
                    recent_chat,
                    recent_sent,
                },
                summary,
            )
        };

        let out = if engine_mode == "cloud_llm" {
            generate_cloud_llm(&ctx, 3, store.as_ref(), &active_provider).await?
        } else {
            generate_local_startlux(&ctx, 3).await?
        };

        Ok(self.push_generated_items(
            &ctx.skill,
            out,
            false,
            universal_multi_room,
            dashboard_room_id,
            room_key,
            room_label,
            trigger_summary,
        ))
    }

    /// Event-driven VIP comment watcher with per-room configurable cooldown window (default 30s).
    /// Non-substantive greetings, emojis, and generic cheers are ignored immediately before consuming cooldown.
    pub fn observe_vip_chat(&self, candidate: VipChatCandidate) {
        if !skills::is_substantive_viewer_comment(&candidate.text) {
            return;
        }
        let maybe_fire_now = {
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            if !guard.enabled || !guard.config.features.vip_exclusive_reply {
                return;
            }
            if guard.config.engine.mode == "cloud_llm" && guard.circuit_tripped {
                return;
            }
            let vip_cfg = guard.config.effective_vip_for(&candidate.room_key);
            let eligible = match candidate.platform.as_str() {
                "douyin" => {
                    (vip_cfg.douyin_star_guardian && candidate.is_star_guardian)
                        || candidate
                            .fan_level
                            .is_some_and(|lv| lv >= vip_cfg.douyin_min_fan_level)
                }
                "wechat_channels" => candidate
                    .fan_level
                    .is_some_and(|lv| lv >= vip_cfg.wechat_min_fan_level),
                _ => false,
            };
            if !eligible {
                return;
            }
            let cooldown = Duration::from_secs(vip_cfg.cooldown_seconds.max(5));
            let win = guard
                .vip_windows
                .entry(candidate.room_key.clone())
                .or_insert_with(|| VipRoomWindow {
                    last_fired: None,
                    pending: None,
                    timer_running: false,
                    seen_entries: VecDeque::new(),
                });
            if win.seen_entries.contains(&candidate.entry_id) {
                return;
            }
            win.seen_entries.push_back(candidate.entry_id.clone());
            if win.seen_entries.len() > 256 {
                win.seen_entries.pop_front();
            }

            let now = Instant::now();
            if win.last_fired.is_none_or(|last| now.duration_since(last) >= cooldown) {
                win.last_fired = Some(now);
                Some((candidate, None))
            } else {
                let remaining = cooldown.saturating_sub(now.duration_since(win.last_fired.unwrap()));
                // Merge consecutive comments from the same VIP, or prefer Star Guardian / higher fan_level.
                match &mut win.pending {
                    Some(existing) if existing.user_id == candidate.user_id => {
                        let merged = format!("{} {}", existing.text, candidate.text);
                        existing.text = merged.chars().take(120).collect();
                        existing.at_ms = candidate.at_ms;
                    }
                    Some(existing) => {
                        let new_rank = (candidate.is_star_guardian, candidate.fan_level.unwrap_or(0));
                        let old_rank = (existing.is_star_guardian, existing.fan_level.unwrap_or(0));
                        if new_rank >= old_rank {
                            *existing = candidate;
                        }
                    }
                    None => win.pending = Some(candidate),
                }
                if !win.timer_running {
                    win.timer_running = true;
                    Some((
                        VipChatCandidate {
                            dashboard_room_id: String::new(),
                            room_key: win
                                .pending
                                .as_ref()
                                .map(|p| p.room_key.clone())
                                .unwrap_or_default(),
                            platform: String::new(),
                            room_label: String::new(),
                            anchor_name: None,
                            entry_id: String::new(),
                            user_id: String::new(),
                            viewer_name: String::new(),
                            fan_level: None,
                            is_star_guardian: false,
                            text: String::new(),
                            at_ms: 0,
                            timeline: Timeline::default(),
                        },
                        Some(remaining),
                    ))
                } else {
                    None
                }
            }
        };

        let Some((cand, delayed)) = maybe_fire_now else {
            return;
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let hub = self.clone();
        if let Some(wait_dur) = delayed {
            let room_key = cand.room_key;
            handle.spawn(async move {
                tokio::time::sleep(wait_dur).await;
                let next_cand = {
                    let Ok(mut guard) = hub.inner.lock() else {
                        return;
                    };
                    if !guard.enabled || !guard.config.features.vip_exclusive_reply {
                        if let Some(w) = guard.vip_windows.get_mut(&room_key) {
                            w.timer_running = false;
                            w.pending = None;
                        }
                        return;
                    }
                    let Some(w) = guard.vip_windows.get_mut(&room_key) else {
                        return;
                    };
                    w.timer_running = false;
                    let taken = w.pending.take();
                    if taken.is_some() {
                        w.last_fired = Some(Instant::now());
                    }
                    taken
                };
                if let Some(pending_cand) = next_cand {
                    let age_ms = chrono::Utc::now().timestamp_millis() - pending_cand.at_ms;
                    if age_ms <= 60_000 {
                        let _ = hub.execute_vip_generation(pending_cand).await;
                    }
                }
            });
        } else {
            handle.spawn(async move {
                let _ = hub.execute_vip_generation(cand).await;
            });
        }
    }

    async fn execute_vip_generation(&self, cand: VipChatCandidate) -> Result<()> {
        // Skip comments rated <= 55 by local StartLux (greetings, generic cheers, promo, spam, or abuse).
        if cand
            .timeline
            .entries()
            .iter()
            .find(|e| e.id == cand.entry_id)
            .and_then(|e| e.rating.as_ref())
            .and_then(|r| r.score)
            .is_some_and(|score| score <= 55)
        {
            return Ok(());
        }

        let badge_tag = match (cand.is_star_guardian, cand.fan_level) {
            (true, Some(lv)) => format!("🌟星守护·{lv}级"),
            (true, None) => "🌟星守护".to_owned(),
            (false, Some(lv)) => format!("🔶{lv}级灯牌"),
            (false, None) => "👑高牌观众".to_owned(),
        };

        let (engine_mode, store, active_provider, ctx) = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| anyhow::anyhow!("AI 状态不可用"))?;
            if !guard.enabled || !guard.config.features.vip_exclusive_reply {
                return Ok(());
            }
            if guard.config.engine.mode == "cloud_llm" && guard.circuit_tripped {
                return Ok(());
            }
            let active_provider = guard.config.resolve_active_provider()?;
            let store = guard.credentials.clone();
            let skill = guard
                .skills
                .iter()
                .find(|s| s.id == "vip-exclusive-reply")
                .cloned()
                .context("缺少 vip-exclusive-reply Skill")?;
            let base_skill = guard
                .skills
                .iter()
                .find(|s| s.id == "live-stream-ops")
                .cloned()
                .unwrap_or_else(|| skill.clone());
            let profile = guard
                .config
                .rooms
                .get(&cand.room_key)
                .cloned()
                .unwrap_or_default();
            let (recent_speech, _) =
                extract_timeline_slice(Some(&cand.timeline), &guard.config.context);
            let recent_sent = guard
                .sent_history
                .get(&cand.room_key)
                .map(|q| q.iter().cloned().collect())
                .unwrap_or_default();

            (
                guard.config.engine.mode.clone(),
                store,
                active_provider,
                GenerationContext {
                    skill,
                    base_skill,
                    platform: cand.platform.clone(),
                    universal_multi_room: false,
                    profile,
                    fallback_anchor: cand.anchor_name.clone(),
                    talent_name: None,
                    dedicate_to: None,
                    user_hint: None,
                    target_comment: Some(cand.text.clone()),
                    seed_messages: vec![],
                    recent_speech,
                    recent_chat: vec![],
                    recent_sent,
                },
            )
        };

        let out = if engine_mode == "cloud_llm" {
            match generate_cloud_llm(&ctx, 2, store.as_ref(), &active_provider).await {
                Ok(res) => res,
                Err(e) => {
                    self.set_notice(format!("高牌话题接话云端生成失败，已跳过：{e}"));
                    return Err(e);
                }
            }
        } else {
            generate_local_startlux(&ctx, 2).await?
        };

        if out.skipped || out.candidates.is_empty() {
            self.record_token_usage_only(out.prompt_tokens, out.completion_tokens, out.total_tokens);
            return Ok(());
        }

        let summary = format!(
            "[{badge_tag}] {}：“{}”",
            cand.viewer_name,
            cand.text.chars().take(36).collect::<String>()
        );
        self.push_generated_items(
            &ctx.skill,
            out,
            true,
            false,
            Some(cand.dashboard_room_id),
            Some(cand.room_key),
            Some(cand.room_label),
            Some(summary),
        );
        Ok(())
    }

    /// Fallback periodic `(X seconds + Y comments)` tracker when `TimedMessages` in YAML is inactive.
    pub fn observe_standalone_periodic_chat(&self, entry_id: &str, trigger: PeriodicTrigger) {
        let should_fire = {
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            if !guard.enabled
                || !guard.config.features.periodic_copy
                || (guard.config.engine.mode == "cloud_llm" && guard.circuit_tripped)
            {
                return;
            }
            let Some(room) = guard.config.rooms.get(&trigger.room_key) else {
                return;
            };
            if room.periodic_mode != "ai" {
                return;
            }
            let interval_secs = room.periodic_interval_seconds.max(10);
            let interval = Duration::from_secs(interval_secs);
            let min_comments = room.periodic_min_comments;
            let now = Instant::now();
            let win = guard
                .periodic_windows
                .entry(trigger.room_key.clone())
                .or_insert_with(|| StandalonePeriodicWindow {
                    due: now + interval,
                    comments: 0,
                    seen_entries: VecDeque::new(),
                });
            if win.seen_entries.iter().any(|id| id == entry_id) {
                return;
            }
            win.seen_entries.push_back(entry_id.to_owned());
            if win.seen_entries.len() > 256 {
                win.seen_entries.pop_front();
            }
            win.comments = win.comments.saturating_add(1);
            if now >= win.due && win.comments >= min_comments {
                win.due = now + interval;
                win.comments = 0;
                Some((interval_secs, min_comments))
            } else {
                None
            }
        };
        if let Some((interval_seconds, min_comments)) = should_fire {
            let mut trig = trigger;
            trig.interval_seconds = interval_seconds;
            trig.min_comments = min_comments;
            self.trigger_periodic(trig);
        }
    }

    /// Triggered when `TimedMessages` hits `(interval_seconds + min_comments)` in AI mode.
    pub fn trigger_periodic(&self, trigger: PeriodicTrigger) {
        if !self.is_enabled() {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let hub = self.clone();
        handle.spawn(async move {
            let _ = hub.execute_periodic_generation(trigger).await;
        });
    }

    async fn execute_periodic_generation(&self, trigger: PeriodicTrigger) -> Result<()> {
        let (engine_mode, store, active_provider, ctx) = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| anyhow::anyhow!("AI 状态不可用"))?;
            if !guard.enabled
                || !guard.config.features.periodic_copy
                || (guard.config.engine.mode == "cloud_llm" && guard.circuit_tripped)
            {
                return Ok(());
            }
            let active_provider = guard.config.resolve_active_provider()?;
            let store = guard.credentials.clone();
            let skill = guard
                .skills
                .iter()
                .find(|s| s.id == "periodic-ops")
                .cloned()
                .context("缺少 periodic-ops Skill")?;
            let base_skill = guard
                .skills
                .iter()
                .find(|s| s.id == "live-stream-ops")
                .cloned()
                .unwrap_or_else(|| skill.clone());
            let profile = guard
                .config
                .rooms
                .get(&trigger.room_key)
                .cloned()
                .unwrap_or_default();
            if profile.periodic_mode != "ai" {
                return Ok(());
            }
            let (recent_speech, recent_chat) =
                extract_timeline_slice(Some(&trigger.timeline), &guard.config.context);
            let recent_sent = guard
                .sent_history
                .get(&trigger.room_key)
                .map(|q| q.iter().cloned().collect())
                .unwrap_or_default();
            (
                guard.config.engine.mode.clone(),
                store,
                active_provider,
                GenerationContext {
                    skill,
                    base_skill,
                    platform: trigger.platform.clone(),
                    universal_multi_room: false,
                    profile,
                    fallback_anchor: trigger.anchor_name.clone(),
                    talent_name: None,
                    dedicate_to: None,
                    user_hint: None,
                    target_comment: None,
                    seed_messages: trigger.seed_messages.clone(),
                    recent_speech,
                    recent_chat,
                    recent_sent,
                },
            )
        };

        let out = if engine_mode == "cloud_llm" {
            match generate_cloud_llm(&ctx, 2, store.as_ref(), &active_provider).await {
                Ok(res) => res,
                Err(e) => {
                    self.set_notice(format!("周期 AI 文案生成失败：{e}"));
                    return Err(e);
                }
            }
        } else {
            generate_local_startlux(&ctx, 2).await?
        };

        let summary = if trigger.min_comments > 0 {
            format!(
                "满 {} 秒且满 {} 条公屏达标触发",
                trigger.interval_seconds, trigger.min_comments
            )
        } else {
            format!("满 {} 秒周期触发", trigger.interval_seconds)
        };
        self.push_generated_items(
            &ctx.skill,
            out,
            false,
            false,
            Some(trigger.dashboard_room_id),
            Some(trigger.room_key),
            Some(trigger.room_label),
            Some(summary),
        );
        Ok(())
    }

    fn set_notice(&self, msg: String) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.last_notice = Some(msg);
        }
        dashboard::notify_update();
    }

    fn record_token_usage_only(&self, prompt: u64, completion: u64, total: u64) {
        if total == 0 {
            return;
        }
        if let Ok(mut guard) = self.inner.lock() {
            guard.prompt_tokens = guard.prompt_tokens.saturating_add(prompt);
            guard.completion_tokens = guard.completion_tokens.saturating_add(completion);
            guard.total_tokens = guard.total_tokens.saturating_add(total);
            if guard.total_tokens >= guard.config.engine.max_session_tokens {
                guard.circuit_tripped = true;
            }
        }
        dashboard::notify_update();
    }

    #[allow(clippy::too_many_arguments)]
    fn push_generated_items(
        &self,
        skill: &Skill,
        out: generator::GenerationOutput,
        priority_vip: bool,
        universal_multi_room: bool,
        source_room_id: Option<String>,
        source_room_key: Option<String>,
        source_label: Option<String>,
        trigger_summary: Option<String>,
    ) -> Vec<ReviewItem> {
        let mut created = Vec::new();
        let now_ms = chrono::Utc::now().timestamp_millis();
        if let Ok(mut guard) = self.inner.lock() {
            guard.prompt_tokens = guard.prompt_tokens.saturating_add(out.prompt_tokens);
            guard.completion_tokens = guard
                .completion_tokens
                .saturating_add(out.completion_tokens);
            guard.total_tokens = guard.total_tokens.saturating_add(out.total_tokens);
            if out.total_tokens > 0 && guard.total_tokens >= guard.config.engine.max_session_tokens
            {
                guard.circuit_tripped = true;
                guard.last_notice = Some(format!(
                    "本场累计消耗 {} tokens，已达设定上限（{}），后台自动请求已暂停保护",
                    guard.total_tokens, guard.config.engine.max_session_tokens
                ));
            } else {
                guard.last_notice = None;
            }

            for cand in out.candidates.into_iter().rev() {
                let seq = guard.next_seq;
                guard.next_seq += 1;
                let item = ReviewItem {
                    id: format!("draft-{seq}-{}", uuid::Uuid::new_v4().simple()),
                    seq,
                    created_at_ms: now_ms,
                    skill_id: skill.id.clone(),
                    skill_name: skill.name.clone(),
                    angle: cand.angle,
                    engine_used: out.engine_used.clone(),
                    priority_vip,
                    universal_multi_room,
                    source_room_id: source_room_id.clone(),
                    source_room_key: source_room_key.clone(),
                    source_label: source_label.clone(),
                    trigger_summary: trigger_summary.clone(),
                    text: cand.text,
                    dismissed: false,
                    dismissed_rooms: BTreeSet::new(),
                    sent_count: 0,
                    deliveries: BTreeMap::new(),
                };
                created.push(item.clone());
                guard.queue.push_front(item);
            }
            while guard.queue.len() > MAX_REVIEW_ITEMS {
                guard.queue.pop_back();
            }
        }
        created.reverse();
        dashboard::notify_update();
        created
    }
}

fn extract_timeline_slice(
    timeline: Option<&Timeline>,
    ctx: &config_store::AiContextSettings,
) -> (Vec<String>, Vec<String>) {
    let Some(tl) = timeline else {
        return (vec![], vec![]);
    };
    let now = chrono::Utc::now().timestamp_millis();
    let entries = tl.entries();
    let speech = if ctx.include_speech {
        entries
            .iter()
            .rev()
            .filter(|e| e.kind == "speech" && now - e.end_ms <= 120_000)
            .take(ctx.max_speech_lines)
            .map(|e| e.text.chars().take(80).collect::<String>())
            .collect()
    } else {
        vec![]
    };
    let chat = if ctx.include_high_score_chat {
        entries
            .iter()
            .rev()
            .filter(|e| {
                e.kind == "chat"
                    && !e.own_sent
                    && now - e.at_ms <= 90_000
                    && match e.rating.as_ref().and_then(|r| r.score) {
                        Some(score) => score >= ctx.min_chat_score,
                        None => !crate::moderation::decision::is_noise_comment(&e.text),
                    }
            })
            .take(ctx.max_chat_lines)
            .map(|e| {
                format!(
                    "{}: {}",
                    e.nickname.chars().take(12).collect::<String>(),
                    e.text.chars().take(60).collect::<String>()
                )
            })
            .collect()
    } else {
        vec![]
    };
    (speech, chat)
}
