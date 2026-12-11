//! Name-only drafts from unverified candidates. Never produces executable actions.
use super::{
    events::{valid_id, valid_user_id},
    protocol::ProbeEvent,
};
use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet, VecDeque};

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CandidatePreviewConfig {
    pub enabled: bool,
    pub recipient_user_id: Option<String>,
    /// Bind an empty target to the native room identity at page bootstrap.
    pub recipient_from_page: bool,
}
impl CandidatePreviewConfig {
    pub fn needs_page_identity(&self) -> bool {
        self.recipient_from_page && self.recipient_user_id.as_deref().is_none_or(str::is_empty)
    }

    pub fn validate(&self, platform: &str, injection: bool) -> Result<()> {
        if self.enabled && (platform != "wechat_channels" || !injection) {
            bail!("candidate_preview requires injected WeChat observation");
        }
        if self.enabled
            && !self.needs_page_identity()
            && !self
                .recipient_user_id
                .as_deref()
                .is_some_and(|id| valid_user_id(id) && !id.trim().is_empty())
        {
            bail!("candidate_preview requires an explicit valid recipient_user_id");
        }
        if self
            .recipient_user_id
            .as_deref()
            .is_some_and(|id| !valid_user_id(id))
            && !self.needs_page_identity()
        {
            bail!("invalid candidate_preview.recipient_user_id");
        }
        Ok(())
    }
}
#[derive(Default)]
struct ComboCount {
    messages: BTreeMap<String, (u64, Option<u64>)>,
}
impl ComboCount {
    fn observe(&mut self, id: &str, reward: u64, combo: Option<u64>) {
        let entry = self.messages.entry(id.into()).or_insert((reward, combo));
        entry.0 = entry.0.max(reward);
        entry.1 = match (entry.1, combo) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }
    fn total(&self) -> u64 {
        let max_combo = self
            .messages
            .values()
            .filter_map(|(_, c)| *c)
            .max()
            .unwrap_or(0);
        let max_reward = self.messages.values().map(|(r, _)| *r).max().unwrap_or(0);
        if max_combo > 0 {
            let without_combo = self
                .messages
                .values()
                .filter(|(_, c)| c.is_none())
                .map(|(r, _)| *r)
                .fold(0u64, u64::saturating_add);
            max_combo.max(max_reward).saturating_add(without_combo)
        } else {
            self.messages
                .values()
                .map(|(r, _)| *r)
                .fold(0u64, u64::saturating_add)
                .max(1)
        }
    }
}
#[derive(Default)]
struct CandidateGift {
    unit_value: Option<u64>,
    combos: BTreeMap<String, ComboCount>,
    standalone: Vec<(String, u64, Option<u64>)>,
}
impl CandidateGift {
    fn observe(
        &mut self,
        id: &str,
        combo_id: Option<&str>,
        unit_value: Option<u64>,
        reward: u64,
        combo: Option<u64>,
    ) {
        self.unit_value = self.unit_value.max(unit_value);
        if let Some(cid) = combo_id {
            let mut merged_reward = reward;
            let mut merged_combo = combo;
            if let Some(idx) = self.standalone.iter().position(|(mid, _, _)| mid == id) {
                let (_, prev_r, prev_c) = self.standalone.remove(idx);
                merged_reward = merged_reward.max(prev_r);
                merged_combo = match (prev_c, merged_combo) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
            }
            self.combos
                .entry(cid.into())
                .or_default()
                .observe(id, merged_reward, merged_combo);
        } else if let Some(group) = self
            .combos
            .values_mut()
            .find(|g| g.messages.contains_key(id))
        {
            group.observe(id, reward, combo);
        } else if let Some(existing) = self.standalone.iter_mut().find(|(mid, _, _)| mid == id) {
            existing.1 = existing.1.max(reward);
            existing.2 = match (existing.2, combo) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
        } else {
            self.standalone.push((id.into(), reward, combo));
        }
    }
    fn total_count(&self) -> u64 {
        let combo_total = self
            .combos
            .values()
            .map(ComboCount::total)
            .fold(0u64, u64::saturating_add);
        let mut reward_sum = 0u64;
        let mut max_combo = 0u64;
        let mut prev_positive_combo: Option<u64> = None;
        for (_, reward, combo) in &self.standalone {
            if *combo == Some(0) && prev_positive_combo == Some(*reward) {
                prev_positive_combo = None;
                continue;
            }
            reward_sum = reward_sum.saturating_add(*reward);
            if let Some(c) = combo.filter(|c| *c > 0) {
                max_combo = max_combo.max(c);
                prev_positive_combo = Some(c);
            } else {
                prev_positive_combo = None;
            }
        }
        combo_total.saturating_add(reward_sum.max(max_combo)).max(1)
    }
    fn total_value(&self) -> Option<u64> {
        self.unit_value
            .map(|v| v.saturating_mul(self.total_count()))
    }
}
struct Pending {
    unit_value: Option<u64>,
    gifts: BTreeMap<String, CandidateGift>,
    nickname: String,
    names: Vec<String>,
    ids: HashSet<String>,
    due: u64,
    overflow: bool,
    sources: Vec<Value>,
    last_at: u64,
}
pub struct CandidatePreview {
    target: String,
    gift_enabled: bool,
    upgrades: super::upgrade::CandidateUpgrades,
    welcomes: super::welcome::CandidateWelcomes,
    seen: HashSet<(String, String)>,
    pending: BTreeMap<String, Pending>,
    counters: BTreeMap<String, u64>,
    recent: VecDeque<Value>,
    paused: bool,
    gift_text: super::gift_text::GiftText,
    max_text_chars: usize,
}
impl CandidatePreview {
    pub fn new(target: String) -> Self {
        Self::with_format(
            target,
            &super::engine::RulesConfig {
                overflow_template: "感谢礼物飘屏".into(),
                ..Default::default()
            },
        )
        .expect("default format")
    }
    pub fn with_format(target: String, config: &super::engine::RulesConfig) -> Result<Self> {
        let max_text_chars = config.max_text_chars.min(80);
        Ok(Self {
            gift_enabled: config.gift_enabled,
            upgrades: super::upgrade::CandidateUpgrades::new(config)?,
            target,
            welcomes: super::welcome::CandidateWelcomes::new(config)?,
            seen: HashSet::new(),
            pending: BTreeMap::new(),
            counters: BTreeMap::new(),
            recent: VecDeque::new(),
            paused: false,
            gift_text: super::gift_text::GiftText::new(
                &config.gift_template,
                &config.overflow_template,
                &config.gift_emojis,
                max_text_chars,
            )?
            .with_variation(&config.gift_variation)?
            .with_nicknames(&config.gift_nicknames)?,
            max_text_chars,
        })
    }
    /// Keep the current recipient, deduplication and pending gift windows.
    pub fn update_rules(&mut self, config: &super::engine::RulesConfig) -> Result<()> {
        let next = Self::with_format(self.target.clone(), config)?;
        self.welcomes.update_rules(config)?;
        self.upgrades.update_rules(config)?;
        self.gift_text = next.gift_text;
        self.gift_enabled = next.gift_enabled;
        self.max_text_chars = next.max_text_chars;
        Ok(())
    }
    fn note(&mut self, reason: &str) {
        *self.counters.entry(reason.into()).or_default() += 1;
    }
    fn remember(&mut self, record: Value) -> Value {
        self.recent.push_back(record.clone());
        if self.recent.len() > 5 {
            self.recent.pop_front();
        }
        record
    }
    pub fn status(&self, now: u64) -> Value {
        json!({"enabled":true,"recipient_user_id":self.target,"paused":self.paused,
            "pending_users":self.pending.len(),"pending_welcome_users":self.welcomes.len(),"welcome_enabled":self.welcomes.enabled(),"welcome_remaining_ms":self.welcomes.remaining_ms(now),"pending_truncated":self.pending.len()>10,
            "pending":self.pending.iter().take(10).map(|(user,p)|json!({"user_id":user,"nickname":p.nickname,
                "remaining_ms":p.due.saturating_sub(now),"candidate_messages":p.ids.len()})).collect::<Vec<_>>(),
            "counters":self.counters,"recent":self.recent.iter().map(|r| {
                let mut record=r.clone(); record.as_object_mut().expect("record").remove("source_messages"); record
            }).collect::<Vec<_>>(),"send_chat":false,"fill_input":false,
            "room_verified":false,"quantity_mode":"unknown"})
    }
    fn cancel_user(&mut self, now: u64, user: &str, reason: &str) -> Option<Value> {
        let p = self.pending.remove(user)?;
        self.note(reason);
        Some(self.remember(json!({"kind":"gift_candidate_cancelled","at_ms":now,"reason":reason,
            "user_id":user,"recipient_user_id":self.target,"source_messages":p.sources,
            "candidate_messages":p.ids.len(),"send_chat":false,"fill_input":false,"live_eligible":false,"room_verified":false,"quantity_mode":"unknown","confidence":"candidate"})))
    }
    fn triggered(&mut self, mut records: Vec<Value>, event: &ProbeEvent) -> Vec<Value> {
        for record in &mut records {
            record["trigger_event"] = json!({"seq":event.seq,"event_id":event.event_id,"native_event_id":event.native_event_id});
            // Replace the matching recent summary with the enriched audit.
            if let Some(recent) = self.recent.iter_mut().rev().find(|r| {
                r["at_ms"] == record["at_ms"]
                    && r["user_id"] == record["user_id"]
                    && r["reason"] == record["reason"]
            }) {
                *recent = record.clone();
            }
        }
        records
    }
    pub fn cancel(&mut self, now: u64, reason: &str) -> Vec<Value> {
        let users: Vec<_> = self.pending.keys().cloned().collect();
        let mut logs: Vec<_> = users
            .into_iter()
            .filter_map(|u| self.cancel_user(now, &u, reason))
            .collect();
        logs.extend(self.welcomes.cancel(now, reason));
        logs
    }
    pub fn ingest(&mut self, now: u64, event: &ProbeEvent) -> Vec<Value> {
        if event.event_type == "probe.status"
            && event.payload["stage"] == "wechat_collection_started"
        {
            self.paused = false;
            return vec![];
        }
        if event.event_type == "probe.gap" {
            let records = self.cancel(now, "observation_gap");
            return self.triggered(records, event);
        }
        if event.event_type == "probe.status"
            && matches!(
                event.payload["stage"].as_str(),
                Some("wechat_collection_paused" | "document_stopped")
            )
        {
            self.paused = true;
            let records = self.cancel(now, "observation_paused");
            return self.triggered(records, event);
        }
        if event.event_type == "room.ended" {
            self.paused = true;
            return self.cancel(now, "room_ended");
        }
        if event.event_type == "level.candidate" {
            if self.paused {
                return vec![];
            }
            let records = self.upgrades.ingest(now, event, &self.target);
            return records
                .into_iter()
                .map(|record| self.remember(record))
                .collect();
        }
        if event.event_type == "member.candidate" {
            return if self.paused
                || event
                    .user_id
                    .as_ref()
                    .is_some_and(|u| self.pending.contains_key(u))
            {
                vec![]
            } else {
                let records = self.welcomes.ingest(now, event);
                records
                    .into_iter()
                    .map(|record| self.remember(record))
                    .collect()
            };
        }
        if !matches!(
            event.event_type.as_str(),
            "gift.candidate" | "gift.candidate_revision"
        ) {
            return vec![];
        }
        if !self.gift_enabled
            && (event.event_type == "gift.candidate"
                || !event
                    .user_id
                    .as_ref()
                    .is_some_and(|user| self.pending.contains_key(user)))
        {
            self.note("rule_disabled");
            return vec![];
        }
        let (Some(user), Some(id)) = (event.user_id.as_deref(), event.native_event_id.as_deref())
        else {
            self.note("invalid_candidate");
            return vec![];
        };
        if !valid_user_id(user) || !valid_id(id) || user.trim().is_empty() || id.trim().is_empty() {
            self.note("invalid_candidate");
            return vec![];
        }
        let mut growth_revision = false;
        if event.event_type == "gift.candidate_revision" {
            let p = &event.payload;
            if p["recipient_user_id"].as_str() != Some(self.target.as_str()) {
                self.note("revision_only");
                if self.pending.get(user).is_some_and(|p| p.ids.contains(id)) {
                    let records = self
                        .cancel_user(now, user, "target_changed")
                        .into_iter()
                        .collect();
                    return self.triggered(records, event);
                }
                return vec![];
            }
            let growth = p["previous_gift_id"] == p["gift_id"]
                && (p["reward_product_count"]
                    .as_u64()
                    .zip(p["previous_reward_product_count"].as_u64())
                    .is_some_and(|(a, b)| b > 0 && a > b)
                    || p["combo_product_count"]
                        .as_u64()
                        .zip(p["previous_combo_product_count"].as_u64())
                        .is_some_and(|(a, b)| b > 0 && a > b));
            if !growth {
                self.note("revision_only");
                return vec![];
            }
            if !self.seen.contains(&(user.into(), id.into())) {
                self.note("revision_unmatched");
                return vec![];
            }
            growth_revision = true;
            self.note("revision_activity");
        }
        let p = &event.payload;
        let Some(name) = p["gift_name"].as_str() else {
            self.note("invalid_candidate");
            return vec![];
        };
        if !matches!(
            event.event_type.as_str(),
            "gift.candidate" | "gift.candidate_revision"
        ) || event.source_kind != "network"
            || p["decoder"] != "wechat.app20009.reward.candidate.v1"
            || p["message_type"] != 20009
            || !p["gift_id"].as_str().is_some_and(valid_id)
            || !p["reward_product_count"]
                .as_u64()
                .is_some_and(|n| n > 0 && n <= 1_000_000)
            || name.trim().is_empty()
            || name.chars().count() > 64
            || name.chars().any(char::is_control)
        {
            self.note("invalid_candidate");
            return vec![];
        }
        if self.paused {
            self.note("observation_paused_candidate");
            return vec![];
        }
        let Some(target) = p["recipient_user_id"]
            .as_str()
            .filter(|id| valid_user_id(id) && !id.trim().is_empty())
        else {
            self.note("target_missing");
            return vec![];
        };
        if target != self.target {
            self.note("target_mismatch");
            return vec![];
        }
        if !growth_revision && self.seen.contains(&(user.into(), id.into())) {
            self.note("duplicate");
            return vec![];
        }
        if self.seen.len() >= 10_000 {
            self.note("dedupe_limit");
            return vec![];
        }
        if !self.pending.contains_key(user) && self.pending.len() >= 500 {
            self.note("user_limit");
            return vec![];
        }
        if self.pending.get(user).is_some_and(|p| p.ids.len() >= 100) {
            self.seen.insert((user.into(), id.into()));
            let records = self
                .cancel_user(now, user, "window_limit")
                .into_iter()
                .collect();
            return self.triggered(records, event);
        }
        // A delayed poll must not merge two windows separated by >5s.
        let logs = self.advance(now.saturating_sub(1));
        self.seen.insert((user.into(), id.into()));
        self.note("accepted");
        self.welcomes.remove(user);
        let pending = self.pending.entry(user.into()).or_insert_with(|| Pending {
            nickname: event
                .nickname
                .clone()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| "这位观众".into()),
            names: vec![],
            unit_value: None,
            gifts: BTreeMap::new(),
            ids: HashSet::new(),
            due: now,
            overflow: false,
            sources: vec![],
            last_at: now,
        });
        let unit_value = super::gift_text::valid_unit_value(p["unit_value"].as_u64());
        let gift_id = p["gift_id"].as_str().expect("validated gift_id");
        let combo_id = p["combo_id"].as_str().filter(|s| valid_id(s) && *s != "0");
        let reward_count = p["reward_product_count"].as_u64().expect("validated count");
        let combo_count = p
            .get("combo_product_count")
            .and_then(Value::as_u64)
            .filter(|n| *n <= 1_000_000);
        pending.unit_value = pending.unit_value.max(unit_value);
        pending.gifts.entry(gift_id.into()).or_default().observe(
            id,
            combo_id,
            unit_value,
            reward_count,
            combo_count,
        );
        pending.due = now.saturating_add(5000);
        pending.ids.insert(id.into());
        pending.last_at = now;
        pending
            .sources
            .push(json!({"seq":event.seq,"event_id":event.event_id,"native_event_id":id}));
        if p["gift_name_truncated"] == true {
            pending.overflow = true;
            pending.names.clear();
        }
        if !pending.names.iter().any(|n| n == name) && !pending.overflow {
            pending.names.push(name.into());
            pending.overflow = pending
                .names
                .iter()
                .map(|n| n.chars().count())
                .sum::<usize>()
                > 30
                || p["gift_name_truncated"] == true;
            if pending.overflow {
                pending.names.clear();
            }
        }
        logs
    }
    pub fn advance(&mut self, now: u64) -> Vec<Value> {
        let ready: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| p.due <= now)
            .map(|(u, _)| u.clone())
            .collect();
        let mut logs: Vec<_> = ready
            .into_iter()
            .map(|user| {
                let p = self.pending.remove(&user).expect("pending");
                let total_value = p
                    .gifts
                    .values()
                    .filter_map(CandidateGift::total_value)
                    .reduce(u64::saturating_add);
                let text = self.gift_text.render_for(&user,super::events::clean_text(&p.nickname,12),p.names.join("、"),p.overflow,total_value).expect("validated template values");
                if text.chars().count()>self.max_text_chars {
                    self.note("text_too_long");
                    return self.remember(json!({"kind":"gift_candidate_skipped","at_ms":now,"user_id":user,"recipient_user_id":self.target,"reason":"text_too_long","send_chat":false,"fill_input":false}));
                }
                self.note("draft_generated");
                self.remember(
                    json!({"kind":"gift_candidate_draft","at_ms":now,"user_id":user,
                "recipient_user_id":self.target,"text":text,"max_unit_value":p.unit_value,"total_value":total_value,"wording_basis":"total_gift_value","candidate_messages":p.ids.len(),
                "quantity_mode":"unknown","confidence":"candidate","live_eligible":false,
                "room_verified":false,"send_chat":false,"fill_input":false,
                "source_messages":p.sources,"last_candidate_at_ms":p.last_at,"due_at_ms":p.due}),
                )
            })
            .collect();
        for record in self.welcomes.advance(now) {
            logs.push(self.remember(record));
        }
        logs
    }
}
