use crate::moderation::events::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug)]
pub struct RulesConfig {
    pub gift_enabled: bool,
    pub gift_show_quantity: bool,
    pub welcome_enabled: bool,
    pub supporter_welcome_enabled: bool,
    pub supporter_star_guardian: bool,
    pub supporter_min_fansclub_level: Option<u32>,
    pub fansclub_joined_enabled: bool,
    pub fansclub_upgrade_enabled: bool,
    pub honor_upgrade_enabled: bool,
    pub wealth_upgrade_enabled: bool,
    pub gift_template: String,
    pub gift_emojis: Vec<String>,
    pub gift_variation: crate::moderation::gift_text::GiftVariation,
    pub gift_nicknames: crate::moderation::nicknames::Nicknames,
    pub overflow_template: String,
    pub welcome_template: String,
    pub supporter_welcome_template: String,
    pub fansclub_joined_template: String,
    pub upgrade_template: String,
    pub allow_inferred_levels: bool,
    pub max_text_chars: usize,
    pub max_active_users: usize,
    pub max_gift_items: usize,
    pub max_pending_actions: usize,
    pub max_dedupe_entries: usize,
}

impl Default for RulesConfig {
    fn default() -> Self {
        Self {
            gift_enabled: true,
            gift_show_quantity: true,
            welcome_enabled: true,
            supporter_welcome_enabled: true,
            supporter_star_guardian: true,
            supporter_min_fansclub_level: None,
            fansclub_joined_enabled: true,
            fansclub_upgrade_enabled: true,
            honor_upgrade_enabled: true,
            wealth_upgrade_enabled: true,
            gift_template: "感谢{nickname}送来的{gift_list}".into(),
            // Offline/legacy planning remains deterministic. YAML defaults enable suffixes.
            gift_emojis: vec![],
            gift_variation: Default::default(),
            gift_nicknames: Default::default(),
            overflow_template: "感谢{nickname}，感谢礼物飘屏".into(),
            welcome_template: "欢迎{nickname}来到直播间".into(),
            supporter_welcome_template: "欢迎{title}{nickname}来到直播间，感谢支持！".into(),
            fansclub_joined_template: "欢迎{nickname}加入粉丝团".into(),
            upgrade_template: "恭喜{nickname}的{level_name}升级到{new_level}级".into(),
            allow_inferred_levels: false,
            max_text_chars: 120,
            max_active_users: 500,
            max_gift_items: 100,
            max_pending_actions: 20,
            max_dedupe_entries: 10_000,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    GiftThanks,
    Welcome,
    Upgrade,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GiftItem {
    #[serde(default)]
    pub unit_value: Option<u64>,
    pub gift_id: String,
    pub name: String,
    pub quantity: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GiftBatch {
    pub batch_id: String,
    pub revision: u64,
    pub user_id: String,
    pub nickname: String,
    pub recipient_user_id: String,
    pub last_gift_at: u64,
    pub due_at: u64,
    pub items: Vec<GiftItem>,
    pub event_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PreviewAction {
    pub action_id: String,
    pub mode: String,
    pub scope: Scope,
    pub user_id: String,
    pub kind: ActionKind,
    pub priority: u8,
    pub text: String,
    pub created_at: u64,
    pub expires_at: u64,
    pub evidence: Evidence,
    pub gift_batch: Option<GiftBatch>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Audit {
    pub at_ms: u64,
    pub scope: Scope,
    pub kind: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<PreviewAction>,
}

pub(super) fn log(
    out: &mut Vec<Audit>,
    at: u64,
    scope: &Scope,
    kind: &str,
    reason: &str,
    event: Option<&str>,
    action: Option<PreviewAction>,
) {
    out.push(Audit {
        at_ms: at,
        scope: scope.clone(),
        kind: kind.into(),
        reason: reason.into(),
        event_id: event.map(str::to_owned),
        action,
    });
}

pub(super) struct Window {
    pub(super) batch: GiftBatch,
    pub(super) planned: Option<String>,
}
pub(super) struct Group {
    pub(super) mode: QuantityMode,
    pub(super) count: u64,
    pub(super) seen_at: u64,
}
pub(super) struct Baseline {
    pub(super) value: u32,
    pub(super) source: String,
    pub(super) at: u64,
}
pub(super) struct WelcomeWindow {
    pub(super) due_at: u64,
    pub(super) users: Vec<(String, String)>,
}

#[derive(Default)]
pub(super) struct Room {
    pub(super) paused: bool,
    pub(super) dedupe: HashMap<String, (u64, String)>,
    pub(super) native_ids: HashMap<(String, String, String), u64>,
    pub(super) groups: HashMap<(String, String, Option<String>), Group>,
    pub(super) batches: HashMap<String, Window>,
    pub(super) pending: BTreeMap<String, PreviewAction>,
    pub(super) welcomes: HashMap<String, u64>,
    pub(super) welcome_window: Option<WelcomeWindow>,
    pub(super) welcome_actions: HashMap<String, Vec<(String, String)>>,
    pub(super) levels: HashMap<(String, String), Baseline>,
    pub(super) congratulated: HashMap<(String, String, u32), u64>,
}
