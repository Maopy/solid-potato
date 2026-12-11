use super::ProbeBridge;
use crate::moderation::engine::{Engine, RulesConfig};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn deserialize_double_option<'de, T, D>(
    deserializer: D,
) -> std::result::Result<Option<Option<T>>, D::Error>
where
    T: serde::Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    serde::Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Clone, Default, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RoomRulesPatch {
    pub gift_enabled: Option<bool>,
    pub gift_show_quantity: Option<bool>,
    pub gift_variation_enabled: Option<bool>,
    pub welcome_enabled: Option<bool>,
    pub supporter_welcome_enabled: Option<bool>,
    pub supporter_star_guardian: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub supporter_min_fansclub_level: Option<Option<u32>>,
    pub fansclub_joined_enabled: Option<bool>,
    pub gift_template: Option<String>,
    pub overflow_template: Option<String>,
    pub welcome_template: Option<String>,
    pub supporter_welcome_template: Option<String>,
    pub fansclub_joined_template: Option<String>,
    pub upgrade_template: Option<String>,
    pub timed_messages: Option<crate::moderation::timed::TimedConfig>,
    pub keyword_replies: Option<crate::moderation::keywords::KeywordConfig>,
    pub likes: Option<crate::moderation::likes::LikeConfig>,
}
impl RoomRulesPatch {
    pub fn apply(self, rules: &mut RulesConfig) {
        macro_rules! assign {
            ($field:ident, $value:expr) => {
                if let Some(value) = $value {
                    rules.$field = value;
                }
            };
        }
        assign!(gift_enabled, self.gift_enabled);
        assign!(gift_show_quantity, self.gift_show_quantity);
        if let Some(value) = self.gift_variation_enabled {
            rules.gift_variation.enabled = value;
        }
        assign!(welcome_enabled, self.welcome_enabled);
        assign!(supporter_welcome_enabled, self.supporter_welcome_enabled);
        assign!(supporter_star_guardian, self.supporter_star_guardian);
        assign!(
            supporter_min_fansclub_level,
            self.supporter_min_fansclub_level
        );
        assign!(fansclub_joined_enabled, self.fansclub_joined_enabled);
        assign!(gift_template, self.gift_template);
        assign!(overflow_template, self.overflow_template);
        assign!(welcome_template, self.welcome_template);
        assign!(supporter_welcome_template, self.supporter_welcome_template);
        assign!(fansclub_joined_template, self.fansclub_joined_template);
        assign!(upgrade_template, self.upgrade_template);
    }
}

impl ProbeBridge {
    pub fn configure_room_profiles(
        &mut self,
        profiles: std::collections::BTreeMap<String, crate::moderation::room_profiles::RoomProfile>,
    ) {
        self.room_profiles = profiles;
    }
    pub fn set_config_path(&mut self, path: std::path::PathBuf) {
        self.config_source = std::fs::read(&path).ok();
        self.config_path = Some(path);
    }
    pub(super) fn refresh_file_settings(&mut self) {
        if self.config_checked.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.config_checked = Instant::now();
        let Some(path) = self.config_path.clone() else {
            return;
        };
        let source = match std::fs::read(&path) {
            Ok(data) => data,
            Err(e) => {
                self.config_error = Some(format!("无法读取配置文件：{e}"));
                return;
            }
        };
        if self.config_source.as_ref() == Some(&source) && self.config_error.is_none() {
            return;
        }
        let loaded = match crate::moderation::room_profiles::load_synchronized(&path) {
            Ok(config) => config,
            Err(e) => {
                self.config_source = Some(source);
                self.config_error = Some(format!("配置未生效：{e:#}"));
                return;
            }
        };
        if std::fs::read(&path).ok().as_ref() != Some(&source) {
            return;
        }
        let expected_platform = self.scope.platform();
        if loaded.room.platform != expected_platform {
            self.config_source = Some(source);
            self.config_error = Some("配置平台不匹配，继续使用之前的设置".into());
            return;
        }
        let fallback = crate::moderation::room_profiles::RoomProfile::from_config(&loaded);
        let douyin = expected_platform == "douyin";
        let base = if douyin {
            loaded
                .resolved_room_profiles
                .get(&self.scope.room_key)
                .cloned()
                .unwrap_or_else(|| fallback.clone())
        } else {
            fallback.clone()
        };
        let mut rooms: std::collections::BTreeSet<String> = self
            .sessions
            .values()
            .filter_map(|session| {
                if douyin {
                    Some(self.scope.room_key.clone())
                } else {
                    session.room_identity.clone()
                }
            })
            .collect();
        for ticket in self.tickets.values() {
            if douyin {
                rooms.insert(self.scope.room_key.clone());
            } else if let Some(room) = &ticket.room_identity {
                rooms.insert(room.clone());
            }
        }
        let updates: Vec<_> = rooms
            .into_iter()
            .map(|room| {
                let profile = loaded
                    .resolved_room_profiles
                    .get(&room)
                    .cloned()
                    .unwrap_or_else(|| fallback.clone());
                (room, profile)
            })
            .collect();
        self.room_profiles = loaded.resolved_room_profiles;
        self.rules_config = base.rules;
        self.timed_config = base.timed;
        self.keyword_config = base.keywords;
        self.likes_config = base.likes;
        for (room, profile) in updates {
            if let Err(e) = self
                .update_room_rules(&room, profile.rules)
                .and_then(|_| self.update_room_messages(&room, profile.timed, profile.keywords))
                .and_then(|_| self.update_room_likes(&room, profile.likes))
            {
                self.config_error = Some(format!("配置未完全生效：{e:#}"));
                self.config_source = Some(source);
                return;
            }
        }
        self.config_source = Some(source);
        self.config_error = None;
    }
    /// Apply rule changes to one identified room while retaining live queues.
    pub fn update_room_rules(&mut self, room: &str, rules: RulesConfig) -> Result<usize> {
        if self.draining || self.storage_failed {
            bail!("service stopping or storage unavailable");
        }
        let douyin = self.scope.platform() == "douyin";
        if (douyin && self.scope.room_key != room)
            || (!douyin
                && (!crate::moderation::events::valid_user_id(room)
                    || room.trim().is_empty()
                    || room.trim() != room))
        {
            bail!("invalid room identity");
        }
        if !douyin && !self.room_profiles.contains_key(room) && self.room_profiles.len() >= 32 {
            bail!("room profile limit reached");
        }
        Engine::new(rules.clone())?;
        crate::moderation::candidate_preview::CandidatePreview::with_format(room.to_owned(), &rules)?;
        let fallback = (!douyin && !self.room_profiles.contains_key(room))
            .then(|| self.default_room_profile());
        let matches = |identity: Option<&str>| douyin || identity == Some(room);
        let mut changed = 0;
        for session in self
            .sessions
            .values_mut()
            .filter(|s| matches(s.room_identity.as_deref()))
        {
            if let Some(preview) = &mut session.preview {
                preview.update_rules(rules.clone())?;
            }
            if let Some(preview) = &mut session.candidate_preview {
                preview.update_rules(&rules)?;
            }
            session.profile.rules = rules.clone();
            changed += 1;
        }
        for ticket in self
            .tickets
            .values_mut()
            .filter(|t| matches(t.room_identity.as_deref()))
        {
            if let Some(profile) = &mut ticket.profile {
                profile.rules = rules.clone();
            }
        }
        if douyin {
            self.rules_config = rules;
        } else {
            if let Some(profile) = fallback {
                self.room_profiles.insert(room.to_owned(), profile);
            }
            self.room_profiles
                .get_mut(room)
                .expect("profile exists")
                .rules = rules;
        }
        Ok(changed)
    }
    pub fn patch_room_rules(
        &mut self,
        room: &str,
        patch: RoomRulesPatch,
        revision: Option<&str>,
    ) -> Result<Value> {
        let douyin = self.scope.platform() == "douyin";
        if self.draining || self.storage_failed {
            bail!("service stopping or storage unavailable");
        }
        if !douyin && !self.room_profiles.contains_key(room) && self.room_profiles.len() >= 32 {
            bail!("room profile limit reached");
        }
        let profile = self
            .sessions
            .values()
            .find(|s| {
                s.last_seen.elapsed() < Duration::from_secs(30)
                    && if douyin {
                        self.scope.room_key == room
                    } else {
                        s.room_identity.as_deref() == Some(room)
                    }
            })
            .ok_or_else(|| anyhow::anyhow!("直播间未连接或主播身份未识别"))?
            .profile
            .clone();
        let mut rules = profile.rules;
        patch.clone().apply(&mut rules);
        if rules
            .supporter_min_fansclub_level
            .is_some_and(|n| !(1..=100_000).contains(&n))
        {
            bail!("身份欢迎粉丝团最低等级需在 1 至 100000 之间");
        }
        Engine::new(rules.clone())?;
        crate::moderation::candidate_preview::CandidatePreview::with_format(room.to_owned(), &rules)?;
        let timed = patch.timed_messages.clone().unwrap_or(profile.timed);
        let keywords = patch.keyword_replies.clone().unwrap_or(profile.keywords);
        let likes = patch.likes.clone().unwrap_or(profile.likes);
        timed.validate(rules.max_text_chars)?;
        keywords.validate(rules.max_text_chars)?;
        likes.validate(self.scope.platform())?;
        if (timed.enabled || keywords.enabled)
            && (!self.automatic_send || !self.fill_preview || self.fill_test_text.is_some())
        {
            bail!("automatic sending is required");
        }
        if let Some(path) = &self.config_path {
            crate::moderation::room_profiles::save_rule_overlay(path, room, &patch, revision)?;
        }
        self.update_room_rules(room, rules)?;
        self.update_room_messages(room, timed, keywords)?;
        self.update_room_likes(room, likes)?;
        Ok(self.room_settings())
    }
    pub fn has_room_profiles(&self) -> bool {
        !self.room_profiles.is_empty()
    }
    pub fn update_room_messages(
        &mut self,
        room: &str,
        timed: crate::moderation::timed::TimedConfig,
        keywords: crate::moderation::keywords::KeywordConfig,
    ) -> Result<usize> {
        if self.draining || self.storage_failed {
            bail!("service stopping or storage unavailable");
        }
        let douyin = self.scope.platform() == "douyin";
        if (douyin && self.scope.room_key != room)
            || (!douyin
                && (!crate::moderation::events::valid_user_id(room)
                    || room.trim().is_empty()
                    || room.trim() != room))
        {
            bail!("invalid room identity");
        }
        if !douyin && !self.room_profiles.contains_key(room) && self.room_profiles.len() >= 32 {
            bail!("room profile limit reached");
        }
        if (timed.enabled || keywords.enabled)
            && (!self.automatic_send || !self.fill_preview || self.fill_test_text.is_some())
        {
            bail!("automatic sending is required");
        }
        let fallback = self.default_room_profile();
        let limit = if douyin {
            self.rules_config.max_text_chars
        } else {
            self.room_profiles
                .get(room)
                .unwrap_or(&fallback)
                .rules
                .max_text_chars
        };
        timed.validate(limit)?;
        keywords.validate(limit)?;
        let now = self.now();
        let matches = |identity: Option<&str>| douyin || identity == Some(room);
        let mut changed = 0;
        for session in self
            .sessions
            .values_mut()
            .filter(|s| matches(s.room_identity.as_deref()))
        {
            session.timed.update_config(timed.clone(), now, limit)?;
            session.keywords.update_config(keywords.clone(), limit)?;
            session.profile.timed = timed.clone();
            session.profile.keywords = keywords.clone();
            changed += 1;
        }
        for ticket in self
            .tickets
            .values_mut()
            .filter(|t| matches(t.room_identity.as_deref()))
        {
            if let Some(profile) = &mut ticket.profile {
                profile.timed = timed.clone();
                profile.keywords = keywords.clone();
            }
        }
        if douyin {
            self.timed_config = timed;
            self.keyword_config = keywords;
        } else {
            let profile = self
                .room_profiles
                .entry(room.to_owned())
                .or_insert(fallback);
            profile.timed = timed;
            profile.keywords = keywords;
        }
        Ok(changed)
    }
    pub fn waits_for_room_identity(&self) -> bool {
        (self.candidate_config.enabled && self.candidate_config.needs_page_identity())
            || (self.scope.platform() == "wechat_channels"
                && (self.unified_ui || self.likes_config.enabled))
    }
    pub fn update_room_likes(
        &mut self,
        room: &str,
        likes: crate::moderation::likes::LikeConfig,
    ) -> Result<usize> {
        if self.draining || self.storage_failed {
            bail!("service stopping or storage unavailable");
        }
        let douyin = self.scope.platform() == "douyin";
        if (douyin && self.scope.room_key != room)
            || (!douyin
                && (!crate::moderation::events::valid_user_id(room)
                    || room.trim().is_empty()
                    || room.trim() != room))
        {
            bail!("invalid room identity");
        }
        if !douyin && !self.room_profiles.contains_key(room) && self.room_profiles.len() >= 32 {
            bail!("room profile limit reached");
        }
        likes.validate(self.scope.platform())?;
        let fallback = self.default_room_profile();
        let matches = |identity: Option<&str>| douyin || identity == Some(room);
        let mut changed = 0;
        for session in self
            .sessions
            .values_mut()
            .filter(|s| matches(s.room_identity.as_deref()))
        {
            if session.profile.likes != likes {
                session.profile.likes = likes.clone();
                session.next_like_period = None;
                session.last_like_grant = None;
                session.clock_like_remaining = 0;
                session.clock_like_queued = None;
                session.clock_like_attempted = false;
            }
            changed += 1;
        }
        for ticket in self
            .tickets
            .values_mut()
            .filter(|t| matches(t.room_identity.as_deref()))
        {
            if let Some(profile) = &mut ticket.profile {
                profile.likes = likes.clone();
            }
        }
        if douyin {
            self.likes_config = likes;
        } else {
            self.room_profiles
                .entry(room.to_owned())
                .or_insert(fallback)
                .likes = likes;
        }
        Ok(changed)
    }
    pub fn room_settings(&mut self) -> Value {
        self.config_checked = Instant::now() - Duration::from_secs(1);
        self.refresh_file_settings();
        let douyin = self.scope.platform() == "douyin";
        let mut rooms = std::collections::BTreeMap::new();
        for session in self
            .sessions
            .values()
            .filter(|s| s.last_seen.elapsed() < Duration::from_secs(30))
        {
            let identity = if douyin {
                Some(self.scope.room_key.as_str())
            } else {
                session.room_identity.as_deref()
            };
            let Some(identity) = identity else { continue };
            let p = &session.profile;
            rooms.insert(identity.to_owned(), json!({"room_id":identity,
                "rules":{"gift":{"enabled":p.rules.gift_enabled,"show_quantity":p.rules.gift_show_quantity,"template":p.rules.gift_template,"overflow_template":p.rules.overflow_template,"variation_enabled":p.rules.gift_variation.enabled},
                "welcome":{"enabled":p.rules.welcome_enabled,"template":p.rules.welcome_template},
                "supporter_welcome":{"enabled":p.rules.supporter_welcome_enabled,"star_guardian":p.rules.supporter_star_guardian,"min_fansclub_level":p.rules.supporter_min_fansclub_level,"template":p.rules.supporter_welcome_template},
                "fansclub_joined":{"enabled":p.rules.fansclub_joined_enabled,"template":p.rules.fansclub_joined_template},
                "upgrade":{"fansclub":p.rules.fansclub_upgrade_enabled,"honor":p.rules.honor_upgrade_enabled,"wealth":p.rules.wealth_upgrade_enabled,"template":p.rules.upgrade_template}},
                "timed_messages":p.timed,"keyword_replies":p.keywords,"likes":p.likes}));
        }
        json!({"rooms":rooms.into_values().collect::<Vec<_>>(),"revision":if self.config_error.is_none(){self.config_source.as_deref().map(crate::moderation::room_profiles::config_revision)}else{None},"settings_error":self.config_error})
    }
    pub(super) fn default_room_profile(&self) -> crate::moderation::room_profiles::RoomProfile {
        crate::moderation::room_profiles::RoomProfile {
            rules: self.rules_config.clone(),
            timed: self.timed_config.clone(),
            keywords: self.keyword_config.clone(),
            likes: self.likes_config.clone(),
            candidate: self.candidate_config.clone(),
        }
    }
}
