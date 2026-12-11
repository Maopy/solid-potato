//! Bounded, in-memory room history shared with the live speech worker.
use super::protocol::ProbeEvent;
use serde::Serialize;
use std::{
    collections::{HashSet, VecDeque},
    sync::{Arc, Mutex},
};

pub const RETENTION_MS: i64 = 30 * 60 * 1000;

#[derive(Clone, Serialize)]
pub struct Entry {
    pub id: String,
    pub kind: String,
    pub at_ms: i64,
    pub end_ms: i64,
    pub time_basis: String,
    pub text: String,
    pub nickname: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supporter_title: Option<super::events::SupporterTitle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fan_level: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<super::decision::Rating>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply: Option<super::replies::Advice>,
    #[serde(skip)]
    pub(crate) own_sent: bool,
}

impl Entry {
    fn time_ms(&self) -> i64 {
        if self.kind == "speech" {
            self.end_ms
        } else {
            self.at_ms
        }
    }
}

pub(crate) struct ScoringInput {
    pub state: serde_json::Value,
    pub raw_text: String,
    pub fan_level: Option<u32>,
    pub supporter: bool,
    pub crowd_users: usize,
}

fn normalize_repeat_key(text: &str) -> String {
    text.trim()
        .trim_matches(['~', '～', '!', '！', '。', '.', ',', '，'])
        .trim()
        .to_owned()
}

#[derive(Clone, Default)]
pub struct Timeline(
    Arc<Mutex<VecDeque<Entry>>>,
    Arc<Mutex<std::collections::HashMap<String, (super::events::SupporterTitle, i64)>>>,
);

impl Timeline {
    pub fn entries(&self) -> Vec<Entry> {
        self.entries_at(chrono::Utc::now().timestamp_millis())
    }

    fn entries_at(&self, now_ms: i64) -> Vec<Entry> {
        let mut history = self.0.lock().unwrap();
        Self::prune(&mut history, now_ms);
        let mut entries: Vec<_> = history.iter().cloned().collect();
        entries.sort_by_key(Entry::time_ms);
        let retry: Vec<_> = if super::decision::is_enabled() {
            history
                .iter_mut()
                .filter(|e| e.rating.as_ref().is_some_and(|r| r.state == "busy"))
                .map(|e| {
                    e.rating = Some(super::decision::Rating::state("pending"));
                    (e.id.clone(), e.text.clone(), e.at_ms, e.own_sent)
                })
                .collect()
        } else {
            Vec::new()
        };
        drop(history);
        for (id, text, at, own_sent) in retry {
            super::decision::submit(self.clone(), id, text, at, own_sent);
        }
        entries
    }

    fn prune(entries: &mut VecDeque<Entry>, now_ms: i64) {
        let cutoff = now_ms.saturating_sub(RETENTION_MS);
        // Recognition may arrive late, so expired entries need not form a prefix.
        entries.retain(|entry| entry.time_ms() >= cutoff);
    }

    pub fn push(&self, entry: Entry) -> bool {
        let now = chrono::Utc::now().timestamp_millis();
        let mut entries = self.0.lock().unwrap();
        Self::prune(&mut entries, now);
        if entry.time_ms() < now.saturating_sub(RETENTION_MS)
            || entries.iter().any(|e| e.id == entry.id)
        {
            return false;
        }
        let job = (entry.kind == "chat"
            && entry.rating.as_ref().is_some_and(|r| r.state == "pending"))
        .then(|| {
            (
                entry.id.clone(),
                entry.text.clone(),
                entry.at_ms,
                entry.own_sent,
            )
        });
        entries.push_back(entry);
        drop(entries);
        super::dashboard::notify_update();
        if let Some((id, text, at, own_sent)) = job {
            super::decision::submit(self.clone(), id, text, at, own_sent);
        }
        true
    }

    pub(crate) fn contains(&self, id: &str) -> bool {
        self.0.lock().unwrap().iter().any(|e| {
            e.id == id && e.time_ms() >= chrono::Utc::now().timestamp_millis() - RETENTION_MS
        })
    }

    pub(crate) fn rate(&self, id: &str, rating: super::decision::Rating) {
        if let Some(entry) = self.0.lock().unwrap().iter_mut().find(|e| e.id == id) {
            entry.rating = Some(rating);
            super::dashboard::notify_update();
        }
    }

    pub(crate) fn reply_advice(&self, id: &str) -> Option<super::replies::Advice> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .find(|e| e.id == id)
            .and_then(|e| e.reply.clone())
    }
    pub(crate) fn set_reply(&self, id: &str, advice: super::replies::Advice) {
        if let Some(entry) = self.0.lock().unwrap().iter_mut().find(|e| e.id == id) {
            entry.reply = Some(advice);
            super::dashboard::notify_update();
        }
    }
    pub(crate) fn reply_context(&self, id: &str) -> anyhow::Result<serde_json::Value> {
        let entries = self.entries();
        let target = entries
            .iter()
            .find(|e| e.id == id && e.kind == "chat")
            .ok_or_else(|| anyhow::anyhow!("留言已过期或不属于当前直播间"))?;
        let now = chrono::Utc::now().timestamp_millis();
        // Capture the click-time context: newer host answers can matter for an older comment.
        let recent = |kind: &str, limit| {
            entries
                .iter()
                .rev()
                .filter(|e| e.kind == kind && e.id != id && !e.own_sent && e.time_ms() <= now)
                .take(5)
                .map(|e| {
                    serde_json::json!({
                        "at_ms": e.time_ms(),
                        "text": e.text.chars().take(limit).collect::<String>()
                    })
                })
                .collect::<Vec<_>>()
        };
        Ok(serde_json::json!({
            "TARGET_COMMENT": target.text,
            "target_at_ms": target.time_ms(),
            "recent_chat": recent("chat", 60),
            "host_speech": recent("speech", 80)
        }))
    }

    // Reuse only a recent, exact low-priority result from this room. Normal
    // conversation remains context-sensitive and failures are never cached.
    pub(crate) fn recent_repeated_low_score(&self, id: &str, text: &str, at: i64) -> Option<u8> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let entries = self.0.lock().unwrap();
        entries
            .iter()
            .filter(|e| {
                e.kind == "chat"
                    && e.id != id
                    && e.at_ms <= at
                    && e.at_ms >= at.saturating_sub(120_000)
                    && e.text.trim() == text
            })
            .filter_map(|e| {
                let r = e.rating.as_ref()?;
                let score = r.score?;
                (r.state == "scored" && r.model == super::decision::current_model_name())
                    .then_some((e.at_ms, score))
            })
            .max_by_key(|(time, _)| *time)
            .and_then(|(_, score)| (score <= 55).then_some(score))
    }

    /// Count distinct viewers posting the same normalized phrase within a 90s room window.
    pub(crate) fn crowd_repeat_users(&self, id: &str, text: &str, at: i64) -> usize {
        let key = normalize_repeat_key(text);
        if key.is_empty() {
            return 0;
        }
        let entries = self.0.lock().unwrap();
        let mut authors = HashSet::new();
        for e in entries.iter() {
            if e.kind != "chat"
                || e.own_sent
                || e.at_ms < at.saturating_sub(90_000)
                || e.at_ms > at.saturating_add(5_000)
            {
                continue;
            }
            if normalize_repeat_key(&e.text) == key {
                let author = e
                    .user_id
                    .as_deref()
                    .or_else(|| (!e.nickname.is_empty()).then_some(e.nickname.as_str()))
                    .unwrap_or(e.id.as_str());
                authors.insert(author.to_owned());
            } else if e.id == id {
                let author = e
                    .user_id
                    .as_deref()
                    .or_else(|| (!e.nickname.is_empty()).then_some(e.nickname.as_str()))
                    .unwrap_or(e.id.as_str());
                authors.insert(author.to_owned());
            }
        }
        authors.len().max(1)
    }

    /// Count how many times the same viewer repeated the identical phrase within 45s.
    pub(crate) fn same_author_recent_repeats(&self, id: &str, text: &str, at: i64) -> usize {
        let key = normalize_repeat_key(text);
        if key.is_empty() {
            return 0;
        }
        let entries = self.0.lock().unwrap();
        let target_author = entries
            .iter()
            .find(|e| e.id == id)
            .and_then(|e| {
                e.user_id
                    .as_deref()
                    .or_else(|| (!e.nickname.is_empty()).then_some(e.nickname.as_str()))
            })
            .map(str::to_owned);
        let Some(author) = target_author else {
            return 1;
        };
        entries
            .iter()
            .filter(|e| {
                e.kind == "chat"
                    && !e.own_sent
                    && e.at_ms >= at.saturating_sub(45_000)
                    && e.at_ms <= at.saturating_add(2_000)
                    && e.user_id
                        .as_deref()
                        .or_else(|| (!e.nickname.is_empty()).then_some(e.nickname.as_str()))
                        == Some(author.as_str())
                    && normalize_repeat_key(&e.text) == key
            })
            .count()
            .max(1)
    }

    /// Once >= 3 distinct viewers post an identical lottery/crowd slogan, retroactively cap the
    /// earlier 1-2 occurrences in this 90s window so the whole burst stays consistently low.
    pub(crate) fn retroactively_cap_burst(&self, text: &str, at: i64, cap: u8) {
        let key = normalize_repeat_key(text);
        if key.is_empty() {
            return;
        }
        let mut changed = false;
        {
            let mut entries = self.0.lock().unwrap();
            for e in entries.iter_mut() {
                if e.kind == "chat"
                    && !e.own_sent
                    && e.at_ms >= at.saturating_sub(90_000)
                    && e.at_ms <= at.saturating_add(5_000)
                    && normalize_repeat_key(&e.text) == key
                    && let Some(r) = e.rating.as_mut()
                    && r.state == "scored"
                    && r.score.is_some_and(|s| s > cap)
                {
                    r.score = Some(cap);
                    changed = true;
                }
            }
        }
        if changed {
            super::dashboard::notify_update();
        }
    }

    pub(crate) fn scoring_input(&self, id: &str, text: &str, at: i64) -> ScoringInput {
        let entries = self.entries();
        let target = entries.iter().find(|e| e.id == id);
        let fan_level = target.and_then(|e| e.fan_level);
        let supporter = target.is_some_and(|e| e.supporter_title.is_some());
        let crowd_users = self.crowd_repeat_users(id, text, at);

        // Include speech segments that started up to +2.5s around `at` even if VAD finalized the
        // segment after the viewer typed their comment, and prefer substantive sentences over ASR filler.
        let matching_speech: Vec<&Entry> = entries
            .iter()
            .filter(|e| {
                e.kind == "speech"
                    && e.at_ms <= at.saturating_add(2_500)
                    && e.end_ms >= at.saturating_sub(90_000)
            })
            .rev()
            .collect();
        let substantive_speech: Vec<String> = matching_speech
            .iter()
            .filter(|e| !super::decision::is_filler_or_gift_speech(&e.text))
            .take(4)
            .map(|e| e.text.chars().take(160).collect::<String>())
            .collect();
        let host = if substantive_speech.is_empty() {
            matching_speech
                .iter()
                .take(3)
                .map(|e| e.text.chars().take(160).collect::<String>())
                .collect()
        } else {
            substantive_speech
        };

        let recent: Vec<String> = entries
            .iter()
            .filter(|e| {
                e.kind == "chat"
                    && e.id != id
                    && !e.own_sent
                    && e.at_ms <= at.saturating_add(500)
                    && e.at_ms >= at.saturating_sub(45_000)
                    && !super::decision::is_noise_comment(&e.text)
            })
            .rev()
            .take(3)
            .map(|e| {
                super::decision::clean_comment_for_model(&e.text)
                    .chars()
                    .take(100)
                    .collect::<String>()
            })
            .collect();

        ScoringInput {
            state: serde_json::json!({
                "评论内容": super::decision::clean_comment_for_model(text),
                "主播近期发言": host,
                "近期其他弹幕": recent,
            }),
            raw_text: text.to_owned(),
            fan_level,
            supporter,
            crowd_users,
        }
    }

    pub fn speech(&self, text: &str, start: i64, end: i64) {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if text.trim().is_empty() {
            return;
        }
        let _ = self.push(Entry {
            id: uuid::Uuid::new_v4().to_string(),
            kind: "speech".into(),
            at_ms: start,
            end_ms: end,
            time_basis: "audio_capture".into(),
            text,
            nickname: "主播".into(),
            user_id: None,
            supporter_title: None,
            fan_level: None,
            rating: None,
            reply: None,
            own_sent: false,
        });
    }

    pub fn note(&self, text: &str) {
        let at = chrono::Utc::now().timestamp_millis();
        let _ = self.push(Entry {
            id: uuid::Uuid::new_v4().to_string(),
            kind: "note".into(),
            at_ms: at,
            end_ms: at,
            time_basis: "received".into(),
            text: text.into(),
            nickname: String::new(),
            user_id: None,
            supporter_title: None,
            fan_level: None,
            rating: None,
            reply: None,
            own_sent: false,
        });
    }

    pub fn observe(&self, event: &ProbeEvent) {
        let _ = self.observe_entry(event);
    }

    pub fn observe_entry(&self, event: &ProbeEvent) -> Option<Entry> {
        self.observe_entry_with_own(event, false)
    }

    pub fn observe_entry_with_own(&self, event: &ProbeEvent, own_sent: bool) -> Option<Entry> {
        let now = chrono::Utc::now().timestamp_millis();
        if matches!(
            event.event_type.as_str(),
            "member.entered" | "supporter.entered"
        ) {
            if let (Some(uid), Some(title)) = (
                event
                    .user_id
                    .as_deref()
                    .filter(|u| super::events::valid_user_id(u)),
                event
                    .payload
                    .get("supporter_title")
                    .and_then(|v| {
                        serde_json::from_value::<super::events::SupporterTitle>(v.clone()).ok()
                    }),
            ) {
                let mut supporters = self.1.lock().unwrap();
                supporters.retain(|_, (_, seen)| now.saturating_sub(*seen) <= RETENTION_MS);
                if supporters.len() < 2048 || supporters.contains_key(uid) {
                    supporters.insert(uid.to_owned(), (title, now));
                }
            }
            return None;
        }
        if !matches!(
            event.event_type.as_str(),
            "chat.received"
                | "chat.observed"
                | "chat.activity"
                | "chat.keyword_candidate"
                | "chat.candidate"
        ) {
            return None;
        }
        let Some(text) = event.payload["content"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
        else {
            return None;
        };
        let mut at = event.payload["observed_at_ms"]
            .as_i64()
            .filter(|t| *t > 0 && *t <= now + 60_000)
            .unwrap_or(now);
        // Only Douyin's decoder supplies the native message time. WeChat uses receipt time.
        let message_time = event.payload["message_at_ms"]
            .as_i64()
            .filter(|t| *t > 0 && *t <= now + 60_000);
        let native = matches!(event.event_type.as_str(), "chat.received" | "chat.observed")
            && event.payload["decoder"] == "douyin.pb.v1"
            && message_time.is_some();
        if native {
            at = message_time.unwrap();
        }
        let direct_title = event
            .payload
            .get("supporter_title")
            .and_then(|v| serde_json::from_value::<super::events::SupporterTitle>(v.clone()).ok());
        let supporter_title = direct_title.or_else(|| {
            let uid = event.user_id.as_deref()?;
            let mut supporters = self.1.lock().unwrap();
            supporters.retain(|_, (_, seen)| now.saturating_sub(*seen) <= RETENTION_MS);
            supporters.get(uid).map(|(title, _)| *title)
        });
        let entry = Entry {
            id: format!(
                "chat:{}:{}",
                event.user_id.as_deref().unwrap_or(""),
                event.native_event_id.as_deref().unwrap_or(&event.event_id)
            ),
            kind: "chat".into(),
            at_ms: at,
            end_ms: at,
            time_basis: if native { "message" } else { "received" }.into(),
            text: text.to_owned(),
            nickname: event
                .nickname
                .clone()
                .or_else(|| event.user_id.clone())
                .unwrap_or_else(|| "观众".into()),
            user_id: event
                .user_id
                .clone()
                .filter(|u| super::events::valid_user_id(u)),
            supporter_title,
            fan_level: event.payload["fan_level"]
                .as_u64()
                .filter(|v| (1..=100000).contains(v))
                .map(|v| v as u32),
            rating: super::decision::initial(),
            reply: None,
            own_sent,
        };
        self.push(entry.clone()).then_some(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn repeated_low_score_is_room_local_exact_recent_and_successful() {
        let t = Timeline::default();
        let other = Timeline::default();
        let now = chrono::Utc::now().timestamp_millis();
        let make = |id: &str, text: &str, at: i64, state: &str, score: Option<u8>| Entry {
            id: id.into(),
            kind: "chat".into(),
            at_ms: at,
            end_ms: at,
            time_basis: "received".into(),
            text: text.into(),
            nickname: "viewer".into(),
            user_id: None,
            supporter_title: None,
            fan_level: None,
            rating: Some(super::super::decision::Rating {
                state: state.into(),
                score,
                model: super::super::decision::MODEL.into(),
            }),
            reply: None,
            own_sent: false,
        };
        t.push(make("old", "点点礼物墙～", now - 30_000, "scored", Some(26)));
        t.push(make("high", "正常聊天", now - 10_000, "scored", Some(70)));
        t.push(make("error", "失败", now - 10_000, "error", None));
        assert_eq!(
            t.recent_repeated_low_score("new", "点点礼物墙～", now),
            Some(26)
        );
        assert_eq!(
            other.recent_repeated_low_score("new", "点点礼物墙～", now),
            None
        );
        assert_eq!(
            t.recent_repeated_low_score("new", "点点礼物墙!", now),
            None
        );
        assert_eq!(t.recent_repeated_low_score("new", "正常聊天", now), None);
        assert_eq!(t.recent_repeated_low_score("new", "失败", now), None);
        assert_eq!(
            t.recent_repeated_low_score("new", "点点礼物墙～", now + 120_000),
            None
        );
        assert_eq!(
            t.recent_repeated_low_score("new", "点点礼物墙～", now - 60_000),
            None
        );
    }

    #[test]
    fn crowd_burst_distinguishes_multi_user_lottery_from_single_user_repeat_and_caps_retroactively() {
        let t = Timeline::default();
        let now = chrono::Utc::now().timestamp_millis();
        let make_user = |id: &str, uid: &str, text: &str, at: i64, score: u8| Entry {
            id: id.into(),
            kind: "chat".into(),
            at_ms: at,
            end_ms: at,
            time_basis: "received".into(),
            text: text.into(),
            nickname: uid.into(),
            user_id: Some(uid.into()),
            supporter_title: None,
            fan_level: None,
            rating: Some(super::super::decision::Rating::scored(score)),
            reply: None,
            own_sent: false,
        };
        // Same user asking twice is still 1 distinct author:
        t.push(make_user("q1", "u1", "推荐哪个工具呀", now - 15_000, 84));
        t.push(make_user("q2", "u1", "推荐哪个工具呀", now - 5_000, 84));
        assert_eq!(t.crowd_repeat_users("q2", "推荐哪个工具呀", now - 5_000), 1);
        assert_eq!(
            t.same_author_recent_repeats("q2", "推荐哪个工具呀", now - 5_000),
            2
        );

        // Three distinct users posting a lottery phrase:
        t.push(make_user("l1", "a", "听歌只听贝拉404", now - 20_000, 48));
        t.push(make_user("l2", "b", "听歌只听贝拉404", now - 10_000, 30));
        t.push(make_user("l3", "c", "听歌只听贝拉404～", now, 16));
        assert_eq!(t.crowd_repeat_users("l3", "听歌只听贝拉404", now), 3);
        t.retroactively_cap_burst("听歌只听贝拉404", now, 16);
        for id in ["l1", "l2", "l3"] {
            let s = t
                .entries()
                .into_iter()
                .find(|e| e.id == id)
                .unwrap()
                .rating
                .unwrap()
                .score
                .unwrap();
            assert_eq!(s, 16);
        }
    }

    #[test]
    fn scoring_input_includes_overlapping_speech_and_filters_filler_and_own_messages() {
        let t = Timeline::default();
        let now = chrono::Utc::now().timestamp_millis();
        // Substantive speech that started BEFORE the comment (`now - 4000`) but VAD finalized AFTER (`now + 3000`):
        t.speech("你们一般都几点起床啊？", now - 4_000, now + 3_000);
        // Filler / gift-thank ASR lines that shouldn't drown out topic speech:
        t.speech("嗯。", now - 2_000, now - 1_500);
        t.speech("谢谢老雷的灯牌。", now - 1_200, now - 500);

        let own_ev: ProbeEvent = serde_json::from_value(json!({
            "seq": 1, "event_id": "own1", "event_type": "chat.observed", "source_kind": "network",
            "user_id": "bot", "payload": {"content": "欢迎大家来到直播间", "observed_at_ms": now - 3_000}
        }))
        .unwrap();
        t.observe_entry_with_own(&own_ev, true);

        let spam_ev: ProbeEvent = serde_json::from_value(json!({
            "seq": 2, "event_id": "sp1", "event_type": "chat.observed", "source_kind": "network",
            "user_id": "s1", "payload": {"content": "[鼓掌][鼓掌][鼓掌]", "observed_at_ms": now - 2_000}
        }))
        .unwrap();
        t.observe(&spam_ev);

        let peer_ev: ProbeEvent = serde_json::from_value(json!({
            "seq": 3, "event_id": "p1", "event_type": "chat.observed", "source_kind": "network",
            "user_id": "v1", "payload": {"content": "我平时七点起", "observed_at_ms": now - 1_000}
        }))
        .unwrap();
        t.observe(&peer_ev);

        let target_ev: ProbeEvent = serde_json::from_value(json!({
            "seq": 4, "event_id": "t1", "event_type": "chat.observed", "source_kind": "network",
            "user_id": "v2", "payload": {"content": "我4点起[偷笑]", "fan_level": 12, "observed_at_ms": now}
        }))
        .unwrap();
        let entry = t.observe_entry(&target_ev).unwrap();
        let input = t.scoring_input(&entry.id, &entry.text, entry.at_ms);

        assert_eq!(input.state["评论内容"], "我4点起");
        assert_eq!(
            input.state["主播近期发言"],
            json!(["你们一般都几点起床啊？"])
        );
        assert_eq!(input.state["近期其他弹幕"], json!(["我平时七点起"]));
        assert_eq!(input.fan_level, Some(12));
    }

    #[test]
    fn fan_badge_survives_sanitization_and_invalid_levels_are_hidden() {
        for (level, expected) in [(json!(6), Some(6)), (json!(0), None), (json!("6"), None)] {
            let event: ProbeEvent = serde_json::from_value(json!({"seq":1,"event_id":"badge","event_type":"chat.observed","source_kind":"network","payload":{"content":"你好","fan_level":level}})).unwrap();
            let t = Timeline::default();
            t.observe(&super::super::protocol::sanitize(&event));
            assert_eq!(t.entries()[0].fan_level, expected);
        }
    }

    #[test]
    fn reply_context_uses_click_time_last_five_comments_and_speech_only_in_this_room() {
        let t = Timeline::default();
        let other = Timeline::default();
        let now = chrono::Utc::now().timestamp_millis();
        let target: ProbeEvent = serde_json::from_value(json!({"seq":1,"event_id":"target","event_type":"chat.observed","source_kind":"network","payload":{"content":"歌名？","observed_at_ms":now-3000}})).unwrap();
        t.observe(&target);
        for i in 0..7 {
            let e: ProbeEvent = serde_json::from_value(json!({"seq":1,"event_id":format!("c{i}"),"event_type":"chat.observed","source_kind":"network","payload":{"content":format!("留言{i}"),"observed_at_ms":now-2000+i*100}})).unwrap();
            t.observe(&e);
            t.speech(
                &format!("主播{i}"),
                now - 2000 + i * 100,
                now - 1900 + i * 100,
            );
        }
        other.speech("另一位主播不能泄漏", now - 1000, now - 900);
        let c = t.reply_context("chat::target").unwrap();
        assert_eq!(c["recent_chat"].as_array().unwrap().len(), 5);
        assert_eq!(c["host_speech"].as_array().unwrap().len(), 5);
        assert_eq!(c["recent_chat"][0]["text"], "留言6");
        assert_eq!(
            c["host_speech"][0]["text"], "主播6",
            "host answers after the target are available at click time"
        );
        assert!(other.reply_context("chat::target").is_err());
        assert!(t.reply_context("missing").is_err());
        assert!(!c.to_string().contains("另一位主播"));
    }

    #[test]
    fn retries_and_multiple_comment_sources_do_not_duplicate_messages() {
        let t = Timeline::default();
        let mut event: ProbeEvent = serde_json::from_value(json!({"seq":1,"event_id":"one","event_type":"chat.activity","source_kind":"network","native_event_id":"native","user_id":"user","nickname":"小雨","payload":{"content":"好听"}})).unwrap();
        t.observe(&event);
        event.event_type = "chat.keyword_candidate".into();
        event.event_id = "two".into();
        t.observe(&event);
        assert_eq!(t.entries().len(), 1);
        assert_eq!(t.entries()[0].time_basis, "received");
        let now = chrono::Utc::now().timestamp_millis();
        t.speech("晚到的识别", now - 13000, now - 1000);
        assert_eq!(t.entries()[0].at_ms, now - 13000);
    }

    #[test]
    fn thirty_minute_history_has_no_two_thousand_entry_cap_and_isolates_rooms() {
        let t = Timeline::default();
        let worker = t.clone();
        let now = chrono::Utc::now().timestamp_millis();
        for i in 0..2005 {
            worker.speech("一句话", now - 60_000 + i, now - 48_000 + i);
        }
        assert_eq!(t.entries().len(), 2005);
        assert!(Timeline::default().entries().is_empty());
    }

    #[test]
    fn history_expires_without_new_messages_and_late_results_use_speech_end_time() {
        let t = Timeline::default();
        let now = chrono::Utc::now().timestamp_millis();
        t.speech(
            "仍在窗口内",
            now - RETENTION_MS - 12_000,
            now - RETENTION_MS + 1000,
        );
        t.speech(
            "迟到且已过期",
            now - RETENTION_MS - 20_000,
            now - RETENTION_MS - 1000,
        );
        t.speech("最新一句", now - 12_000, now);
        assert_eq!(t.entries_at(now).len(), 2);
        assert_eq!(
            t.entries_at(now + RETENTION_MS).len(),
            1,
            "boundary is inclusive"
        );
        assert!(t.entries_at(now + RETENTION_MS + 1).is_empty());
        assert!(
            t.0.lock().unwrap().is_empty(),
            "reads physically remove expired history"
        );
    }

    #[test]
    fn native_message_time_is_distinct_from_receipt_time() {
        let t = Timeline::default();
        let event: ProbeEvent = serde_json::from_value(json!({"seq":1,"event_id":"native","event_type":"chat.received","source_kind":"network","payload":{"content":"消息","decoder":"douyin.pb.v1","observed_at_ms":chrono::Utc::now().timestamp_millis(),"message_at_ms":chrono::Utc::now().timestamp_millis()-1000}})).unwrap();
        t.observe(&event);
        assert_eq!(
            t.entries()[0].at_ms,
            event.payload["message_at_ms"].as_i64().unwrap()
        );
        assert_eq!(t.entries()[0].time_basis, "message");
    }
}
