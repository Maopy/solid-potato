//! Persistent configuration for AI Studio (`config/ai-studio.yml`).
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

const MAX_CONFIG_BYTES: usize = 65_536;
const MAX_ROOMS: usize = 64;
static SAVE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn default_version() -> u32 {
    1
}
fn default_true() -> bool {
    true
}
fn default_engine_mode() -> String {
    "local_startlux".to_owned()
}
fn default_scoring_mode() -> String {
    "local_startlux".to_owned()
}
fn default_active_provider() -> String {
    "tokenplus".to_owned()
}
fn default_thinking_mode() -> String {
    "disabled".to_owned()
}
fn default_max_tokens() -> u64 {
    30_000
}
fn default_douyin_level() -> u32 {
    12
}
fn default_wechat_level() -> u32 {
    7
}
fn default_vip_cooldown() -> u64 {
    30
}
fn default_max_lines() -> usize {
    3
}
fn default_min_score() -> u8 {
    70
}
fn default_talent_type() -> String {
    "唱歌".to_owned()
}
fn default_audience_call() -> String {
    "直播间家人们".to_owned()
}
fn default_emojis() -> Vec<String> {
    vec!["[抱拳]".to_owned(), "[玫瑰]".to_owned()]
}
fn default_periodic_mode() -> String {
    "fixed".to_owned()
}
fn default_periodic_interval() -> u64 {
    180
}
fn default_periodic_min_comments() -> u64 {
    5
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApiProtocol {
    #[default]
    OpenaiChat,
    AnthropicMessages,
    OpenaiResponses,
    GeminiDecisions,
}

impl ApiProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenaiChat => "openai_chat",
            Self::AnthropicMessages => "anthropic_messages",
            Self::OpenaiResponses => "openai_responses",
            Self::GeminiDecisions => "gemini_decisions",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "openai_chat" => Ok(Self::OpenaiChat),
            "anthropic_messages" => Ok(Self::AnthropicMessages),
            "openai_responses" => Ok(Self::OpenaiResponses),
            "gemini_decisions" => Ok(Self::GeminiDecisions),
            _ => bail!(
                "不支持的接口协议（可选 openai_chat、anthropic_messages、openai_responses 或 gemini_decisions）"
            ),
        }
    }
}

pub struct BuiltinProviderMeta {
    pub id: &'static str,
    pub name: &'static str,
    pub protocol: ApiProtocol,
    pub default_base_url: &'static str,
    pub default_model: &'static str,
    pub preset_models: &'static [&'static str],
    pub supports_unified_routing: bool,
    pub docs_url: &'static str,
}

pub const BUILTIN_PROVIDERS: &[BuiltinProviderMeta] = &[
    BuiltinProviderMeta {
        id: "tokenplus",
        name: "TokenPlus (词元优选 · 统一API)",
        protocol: ApiProtocol::OpenaiChat,
        default_base_url: "https://api.tokenplus.cn/v1",
        default_model: "deepseek-chat",
        preset_models: &[
            "deepseek-chat",
            "deepseek-reasoner",
            "qwen-plus",
            "glm-4-plus",
            "claude-sonnet-4-20250514",
            "gpt-4o-mini",
        ],
        supports_unified_routing: true,
        docs_url: "https://www.tokenplus.cn/docs/guides/unified-api",
    },
    BuiltinProviderMeta {
        id: "deepseek",
        name: "DeepSeek 官方",
        protocol: ApiProtocol::OpenaiChat,
        default_base_url: "https://api.deepseek.com/v1",
        default_model: "deepseek-chat",
        preset_models: &["deepseek-chat", "deepseek-flash", "deepseek-reasoner"],
        supports_unified_routing: false,
        docs_url: "https://platform.deepseek.com/",
    },
    BuiltinProviderMeta {
        id: "siliconflow",
        name: "硅基流动 (SiliconFlow)",
        protocol: ApiProtocol::OpenaiChat,
        default_base_url: "https://api.siliconflow.cn/v1",
        default_model: "deepseek-ai/DeepSeek-V3",
        preset_models: &[
            "deepseek-ai/DeepSeek-V3",
            "deepseek-ai/DeepSeek-R1",
            "Qwen/Qwen2.5-72B-Instruct",
            "THUDM/GLM-4-9B-Chat",
        ],
        supports_unified_routing: false,
        docs_url: "https://siliconflow.cn/",
    },
    BuiltinProviderMeta {
        id: "dashscope",
        name: "阿里云百炼 (DashScope)",
        protocol: ApiProtocol::OpenaiChat,
        default_base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
        default_model: "qwen-plus",
        preset_models: &["qwen-plus", "qwen-turbo", "qwen-max", "deepseek-v3"],
        supports_unified_routing: false,
        docs_url: "https://bailian.console.aliyun.com/",
    },
    BuiltinProviderMeta {
        id: "volcengine",
        name: "火山方舟 (豆包 / Ark)",
        protocol: ApiProtocol::OpenaiChat,
        default_base_url: "https://ark.cn-beijing.volces.com/api/v3",
        default_model: "doubao-1-5-pro-32k-250115",
        preset_models: &[
            "doubao-1-5-pro-32k-250115",
            "doubao-1-5-lite-32k-250115",
            "deepseek-v3-250324",
        ],
        supports_unified_routing: false,
        docs_url: "https://console.volcengine.com/ark",
    },
    BuiltinProviderMeta {
        id: "zhipu",
        name: "智谱清言 (BigModel GLM)",
        protocol: ApiProtocol::OpenaiChat,
        default_base_url: "https://open.bigmodel.cn/api/paas/v4",
        default_model: "glm-4-flash",
        preset_models: &["glm-4-flash", "glm-4-air", "glm-4-plus"],
        supports_unified_routing: false,
        docs_url: "https://open.bigmodel.cn/",
    },
    BuiltinProviderMeta {
        id: "moonshot",
        name: "月之暗面 (Moonshot / Kimi)",
        protocol: ApiProtocol::OpenaiChat,
        default_base_url: "https://api.moonshot.cn/v1",
        default_model: "kimi-k2-0711-preview",
        preset_models: &["kimi-k2-0711-preview", "moonshot-v1-8k", "moonshot-v1-32k"],
        supports_unified_routing: false,
        docs_url: "https://platform.moonshot.cn/",
    },
    BuiltinProviderMeta {
        id: "openrouter",
        name: "OpenRouter",
        protocol: ApiProtocol::OpenaiChat,
        default_base_url: "https://openrouter.ai/api/v1",
        default_model: "deepseek/deepseek-chat",
        preset_models: &[
            "deepseek/deepseek-chat",
            "anthropic/claude-sonnet-4",
            "openai/gpt-4o-mini",
            "google/gemini-2.5-flash",
        ],
        supports_unified_routing: true,
        docs_url: "https://openrouter.ai/docs",
    },
    BuiltinProviderMeta {
        id: "openai",
        name: "OpenAI 官方",
        protocol: ApiProtocol::OpenaiChat,
        default_base_url: "https://api.openai.com/v1",
        default_model: "gpt-4o-mini",
        preset_models: &["gpt-4o-mini", "gpt-4o", "gpt-4.1-mini"],
        supports_unified_routing: false,
        docs_url: "https://platform.openai.com/docs",
    },
    BuiltinProviderMeta {
        id: "anthropic",
        name: "Anthropic (Claude)",
        protocol: ApiProtocol::AnthropicMessages,
        default_base_url: "https://api.anthropic.com/v1",
        default_model: "claude-3-5-haiku-latest",
        preset_models: &["claude-3-5-haiku-latest", "claude-sonnet-4-20250514"],
        supports_unified_routing: false,
        docs_url: "https://docs.anthropic.com/",
    },
    BuiltinProviderMeta {
        id: "gemini_decisions",
        name: "Google Gemini Decisions",
        protocol: ApiProtocol::GeminiDecisions,
        default_base_url: "https://generativelanguage.googleapis.com/v1beta",
        default_model: "gemini-decision-1",
        preset_models: &["gemini-decision-1"],
        supports_unified_routing: false,
        docs_url: "https://ai.google.dev/gemini-api/docs",
    },
    BuiltinProviderMeta {
        id: "ollama",
        name: "本地 Ollama / LM Studio",
        protocol: ApiProtocol::OpenaiChat,
        default_base_url: "http://127.0.0.1:11434/v1",
        default_model: "qwen2.5:7b",
        preset_models: &["qwen2.5:7b", "qwen3:8b", "deepseek-r1:8b"],
        supports_unified_routing: false,
        docs_url: "https://ollama.com/",
    },
];

pub fn find_builtin_provider(id: &str) -> Option<&'static BuiltinProviderMeta> {
    BUILTIN_PROVIDERS.iter().find(|p| p.id == id)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ProviderProfileConfig {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ApiProtocol>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub base_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub thinking_mode: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_models: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub provider_sort: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provider_order: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saved_models: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub custom: bool,
}

impl ProviderProfileConfig {
    pub fn is_empty_for_builtin(&self) -> bool {
        !self.custom
            && self.name.is_empty()
            && self.protocol.is_none()
            && self.base_url.is_empty()
            && self.model.is_empty()
            && (self.thinking_mode.is_empty() || self.thinking_mode == "disabled")
            && self.fallback_models.is_empty()
            && self.provider_sort.is_empty()
            && self.provider_order.is_empty()
            && self.saved_models.is_empty()
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ResolvedProviderConfig {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    pub custom: bool,
    pub protocol: ApiProtocol,
    pub base_url: String,
    pub default_base_url: String,
    pub resolved_endpoint: String,
    pub model: String,
    pub default_model: String,
    pub thinking_mode: String,
    pub preset_models: Vec<String>,
    pub saved_models: Vec<String>,
    pub fallback_models: Vec<String>,
    pub provider_sort: String,
    pub provider_order: Vec<String>,
    pub supports_unified_routing: bool,
    pub docs_url: String,
    pub requires_key: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ScoringModelConfig {
    /// "local_startlux" | "follow_ai" | "cloud_llm"
    #[serde(default = "default_scoring_mode")]
    pub mode: String,
    #[serde(default = "default_active_provider")]
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
}
impl Default for ScoringModelConfig {
    fn default() -> Self {
        Self {
            mode: default_scoring_mode(),
            provider_id: default_active_provider(),
            model: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct AiEngineSettings {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub start_enabled: bool,
    pub mode: String,
    pub max_session_tokens: u64,
    #[serde(default = "default_active_provider")]
    pub active_provider: String,
}
impl Default for AiEngineSettings {
    fn default() -> Self {
        Self {
            start_enabled: false,
            mode: default_engine_mode(),
            max_session_tokens: default_max_tokens(),
            active_provider: default_active_provider(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct AiFeatureFlags {
    #[serde(default = "default_true")]
    pub periodic_copy: bool,
    #[serde(default = "default_true")]
    pub vip_exclusive_reply: bool,
    #[serde(default = "default_true")]
    pub talent_intro: bool,
    #[serde(default = "default_true")]
    pub talent_stage_mc: bool,
    #[serde(default = "default_true")]
    pub talent_encore: bool,
    pub lively_cohost: bool,
    pub invisible_wingman: bool,
}
impl Default for AiFeatureFlags {
    fn default() -> Self {
        Self {
            periodic_copy: true,
            vip_exclusive_reply: true,
            talent_intro: true,
            talent_stage_mc: true,
            talent_encore: true,
            lively_cohost: false,
            invisible_wingman: false,
        }
    }
}
impl AiFeatureFlags {
    pub fn is_skill_enabled(&self, skill_id: &str) -> bool {
        match skill_id {
            "periodic-ops" => self.periodic_copy,
            "vip-exclusive-reply" => self.vip_exclusive_reply,
            "talent-intro" => self.talent_intro,
            "talent-stage-mc" => self.talent_stage_mc,
            "talent-encore-host" => self.talent_encore,
            "lively-cohost" => self.lively_cohost,
            "invisible-wingman" => self.invisible_wingman,
            _ => true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct VipReplySettings {
    #[serde(default = "default_true")]
    pub douyin_star_guardian: bool,
    #[serde(default = "default_douyin_level")]
    pub douyin_min_fan_level: u32,
    #[serde(default = "default_wechat_level")]
    pub wechat_min_fan_level: u32,
    #[serde(default = "default_vip_cooldown")]
    pub cooldown_seconds: u64,
}
impl Default for VipReplySettings {
    fn default() -> Self {
        Self {
            douyin_star_guardian: true,
            douyin_min_fan_level: 12,
            wechat_min_fan_level: 7,
            cooldown_seconds: 30,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct VipReplyOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub douyin_star_guardian: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub douyin_min_fan_level: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wechat_min_fan_level: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cooldown_seconds: Option<u64>,
}
impl VipReplyOverride {
    pub fn is_empty(&self) -> bool {
        self.douyin_star_guardian.is_none()
            && self.douyin_min_fan_level.is_none()
            && self.wechat_min_fan_level.is_none()
            && self.cooldown_seconds.is_none()
    }
    pub fn resolve(&self, base: &VipReplySettings) -> VipReplySettings {
        VipReplySettings {
            douyin_star_guardian: self
                .douyin_star_guardian
                .unwrap_or(base.douyin_star_guardian),
            douyin_min_fan_level: self
                .douyin_min_fan_level
                .unwrap_or(base.douyin_min_fan_level),
            wechat_min_fan_level: self
                .wechat_min_fan_level
                .unwrap_or(base.wechat_min_fan_level),
            cooldown_seconds: self.cooldown_seconds.unwrap_or(base.cooldown_seconds),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct AiContextSettings {
    #[serde(default = "default_true")]
    pub include_speech: bool,
    #[serde(default = "default_max_lines")]
    pub max_speech_lines: usize,
    #[serde(default = "default_true")]
    pub include_high_score_chat: bool,
    #[serde(default = "default_min_score")]
    pub min_chat_score: u8,
    #[serde(default = "default_max_lines")]
    pub max_chat_lines: usize,
}
impl Default for AiContextSettings {
    fn default() -> Self {
        Self {
            include_speech: true,
            max_speech_lines: 3,
            include_high_score_chat: true,
            min_chat_score: 70,
            max_chat_lines: 3,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct RoomAiProfile {
    pub last_label: String,
    pub host_nickname: String,
    #[serde(default = "default_talent_type")]
    pub talent_type: String,
    #[serde(default = "default_audience_call")]
    pub audience_call: String,
    #[serde(default = "default_emojis")]
    pub favorite_emojis: Vec<String>,
    pub recent_talents: Vec<String>,
    pub persona_notes: String,
    pub forbidden_words: Vec<String>,
    #[serde(default = "default_periodic_mode")]
    pub periodic_mode: String,
    #[serde(default = "default_periodic_interval")]
    pub periodic_interval_seconds: u64,
    #[serde(default = "default_periodic_min_comments")]
    pub periodic_min_comments: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vip_override: Option<VipReplyOverride>,
}
impl Default for RoomAiProfile {
    fn default() -> Self {
        Self {
            last_label: String::new(),
            host_nickname: String::new(),
            talent_type: default_talent_type(),
            audience_call: default_audience_call(),
            favorite_emojis: default_emojis(),
            recent_talents: Vec::new(),
            persona_notes: String::new(),
            forbidden_words: Vec::new(),
            periodic_mode: default_periodic_mode(),
            periodic_interval_seconds: default_periodic_interval(),
            periodic_min_comments: default_periodic_min_comments(),
            vip_override: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct AiStudioConfig {
    #[serde(default = "default_version")]
    pub version: u32,
    pub engine: AiEngineSettings,
    pub scoring: ScoringModelConfig,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub providers: BTreeMap<String, ProviderProfileConfig>,
    pub features: AiFeatureFlags,
    pub vip_reply: VipReplySettings,
    pub context: AiContextSettings,
    pub rooms: BTreeMap<String, RoomAiProfile>,
}
impl Default for AiStudioConfig {
    fn default() -> Self {
        Self {
            version: 1,
            engine: Default::default(),
            scoring: Default::default(),
            providers: BTreeMap::new(),
            features: Default::default(),
            vip_reply: Default::default(),
            context: Default::default(),
            rooms: BTreeMap::new(),
        }
    }
}

pub fn validate_provider_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 48
        || !id.bytes().next().unwrap().is_ascii_alphanumeric()
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        bail!("平台标识仅支持 1-48 位小写字母、数字、连字符或下划线");
    }
    Ok(())
}

pub fn validate_model_id(model: &str) -> Result<String> {
    let trimmed = model.trim();
    if trimmed.is_empty()
        || trimmed.len() > 160
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        bail!("请输入有效的模型标识（1 至 160 个字符，不能包含空格或换行）");
    }
    if let Some((base, query)) = trimmed.split_once('?') {
        if base.is_empty() {
            bail!("模型标识问号前不能为空");
        }
        let Some(slugs) = query.strip_prefix("provider=") else {
            bail!("模型后缀参数仅支持 ?provider=服务商ID（多个用英文逗号分隔）");
        };
        if slugs.is_empty()
            || slugs.split(',').any(|part| {
                part.is_empty()
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
            })
        {
            bail!("?provider= 参数格式无效，请填写有效服务商 ID（多个用英文逗号分隔）");
        }
    }
    Ok(trimmed.to_owned())
}

pub fn is_loopback_host(host: &str) -> bool {
    let bare = host.trim_matches(['[', ']']);
    matches!(bare, "127.0.0.1" | "localhost" | "::1")
}

pub fn is_loopback_url(raw_url: &str) -> bool {
    url::Url::parse(raw_url.trim())
        .ok()
        .and_then(|u| u.host_str().map(is_loopback_host))
        .unwrap_or(false)
}

pub fn validate_base_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.len() > 512 {
        bail!("请输入有效的接口地址");
    }
    let parsed = url::Url::parse(trimmed).context("接口地址格式无效")?;
    let Some(host) = parsed.host_str() else {
        bail!("接口地址缺少域名或主机");
    };
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.fragment().is_some() {
        bail!("接口地址不能包含账号密码或锚点");
    }
    let scheme_ok =
        parsed.scheme() == "https" || (parsed.scheme() == "http" && is_loopback_host(host));
    if !scheme_ok {
        bail!("远程平台接口必须使用 HTTPS 地址（仅本机 127.0.0.1 / localhost 允许 HTTP）");
    }
    Ok(trimmed.to_owned())
}

pub fn resolve_endpoint_url(base_url: &str, protocol: ApiProtocol) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return trimmed.to_owned();
    };
    let path = parsed.path().trim_end_matches('/');
    match protocol {
        ApiProtocol::OpenaiChat => {
            if path.ends_with("/chat/completions") {
                trimmed.to_owned()
            } else if let Some(prefix) = trimmed
                .strip_suffix("/messages")
                .or_else(|| trimmed.strip_suffix("/responses"))
            {
                format!("{prefix}/chat/completions")
            } else if path.is_empty() {
                format!("{trimmed}/v1/chat/completions")
            } else {
                format!("{trimmed}/chat/completions")
            }
        }
        ApiProtocol::AnthropicMessages => {
            if path.ends_with("/messages") {
                trimmed.to_owned()
            } else if let Some(prefix) = trimmed
                .strip_suffix("/chat/completions")
                .or_else(|| trimmed.strip_suffix("/responses"))
            {
                format!("{prefix}/messages")
            } else if path.is_empty() {
                format!("{trimmed}/v1/messages")
            } else {
                format!("{trimmed}/messages")
            }
        }
        ApiProtocol::OpenaiResponses => {
            if path.ends_with("/responses") {
                trimmed.to_owned()
            } else if let Some(prefix) = trimmed
                .strip_suffix("/chat/completions")
                .or_else(|| trimmed.strip_suffix("/messages"))
            {
                format!("{prefix}/responses")
            } else if path.is_empty() {
                format!("{trimmed}/v1/responses")
            } else {
                format!("{trimmed}/responses")
            }
        }
        ApiProtocol::GeminiDecisions => {
            if path.ends_with("/decisions") {
                trimmed.to_owned()
            } else if path.is_empty() {
                format!("{trimmed}/v1beta/decisions")
            } else {
                format!("{trimmed}/decisions")
            }
        }
    }
}

pub fn resolve_models_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let stripped = trimmed
        .strip_suffix("/chat/completions")
        .or_else(|| trimmed.strip_suffix("/messages"))
        .or_else(|| trimmed.strip_suffix("/responses"))
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    let Ok(parsed) = url::Url::parse(stripped) else {
        return format!("{stripped}/models");
    };
    let path = parsed.path().trim_end_matches('/');
    let base_models = if path.ends_with("/models") {
        stripped.to_owned()
    } else if path.is_empty() {
        format!("{stripped}/v1/models")
    } else {
        format!("{stripped}/models")
    };
    if parsed.host_str() == Some("api.tokenplus.cn") && !base_models.contains('?') {
        format!("{base_models}?output_modalities=text&limit=500")
    } else {
        base_models
    }
}

fn clean_inline(text: &str, max_chars: usize) -> Result<String> {
    let trimmed = text.trim();
    if trimmed.chars().count() > max_chars || trimmed.chars().any(char::is_control) {
        bail!("文本长度超出上限或包含控制字符");
    }
    Ok(trimmed.to_owned())
}

pub fn valid_room_key(key: &str) -> bool {
    let Some((platform, id)) = key.split_once(':') else {
        return false;
    };
    matches!(platform, "douyin" | "wechat_channels" | "task")
        && !id.trim().is_empty()
        && id.trim() == id
        && id.chars().count() <= 256
        && !id.chars().any(char::is_control)
}

pub fn make_room_key(platform: &str, identity: Option<&str>, fallback_id: &str) -> String {
    match identity.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) if matches!(platform, "douyin" | "wechat_channels") => format!("{platform}:{id}"),
        _ => format!("task:{fallback_id}"),
    }
}

impl AiStudioConfig {
    pub fn sanitize_and_validate(&mut self) -> Result<()> {
        if self.version != 1 {
            bail!("ai-studio.yml 版本不受支持（需要 version: 1）");
        }
        if !matches!(self.engine.mode.as_str(), "local_startlux" | "cloud_llm") {
            bail!("推理引擎模式无效（需为 local_startlux 或 cloud_llm）");
        }
        if !(500..=10_000_000).contains(&self.engine.max_session_tokens) {
            bail!("单场 Token 上限需在 500 至 10,000,000 之间");
        }
        self.engine.active_provider = self.engine.active_provider.trim().to_owned();
        if self.engine.active_provider.is_empty() {
            self.engine.active_provider = default_active_provider();
        }
        validate_provider_id(&self.engine.active_provider)?;
        if self.providers.len() > 32 {
            bail!("最多保存 32 个 AI 平台配置");
        }
        for (pid, prof) in &mut self.providers {
            validate_provider_id(pid)?;
            let builtin = find_builtin_provider(pid);
            prof.custom = builtin.is_none();
            prof.name = clean_inline(&prof.name, 48)?;
            if prof.custom && prof.name.is_empty() {
                bail!("自定义平台「{pid}」必须填写显示名称");
            }
            if !prof.base_url.trim().is_empty() {
                prof.base_url = validate_base_url(&prof.base_url)?;
            } else if prof.custom {
                bail!("自定义平台「{}」必须填写接口地址", prof.name);
            }
            if !prof.model.trim().is_empty() {
                prof.model = validate_model_id(&prof.model)?;
            } else if prof.custom {
                bail!("自定义平台「{}」必须填写默认模型标识", prof.name);
            }
            let mut clean_fallbacks = Vec::new();
            for fb in &prof.fallback_models {
                let m = validate_model_id(fb)?;
                if m.contains('?') {
                    bail!("备选模型列表不支持带 ?provider= 后缀：{m}");
                }
                if !clean_fallbacks.contains(&m) && clean_fallbacks.len() < 8 {
                    clean_fallbacks.push(m);
                }
            }
            prof.fallback_models = clean_fallbacks;
            prof.provider_sort = prof.provider_sort.trim().to_owned();
            if !matches!(
                prof.provider_sort.as_str(),
                "" | "price" | "throughput" | "latency"
            ) {
                bail!("路由排序策略无效（可选默认、price、throughput 或 latency）");
            }
            prof.thinking_mode = prof.thinking_mode.trim().to_owned();
            if !matches!(
                prof.thinking_mode.as_str(),
                "" | "disabled" | "enabled" | "auto"
            ) {
                bail!("思考模式配置无效（可选 disabled、auto 或 enabled）");
            }
            let mut clean_order = Vec::new();
            for slug in &prof.provider_order {
                let s = slug.trim();
                if s.is_empty() {
                    continue;
                }
                if s.len() > 64
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
                {
                    bail!("服务商路由标识格式无效：{s}");
                }
                if !clean_order.iter().any(|x| x == s) && clean_order.len() < 8 {
                    clean_order.push(s.to_owned());
                }
            }
            prof.provider_order = clean_order;
            let mut clean_saved = Vec::new();
            for sm in &prof.saved_models {
                let m = validate_model_id(sm)?;
                if !clean_saved.contains(&m) && clean_saved.len() < 32 {
                    clean_saved.push(m);
                }
            }
            prof.saved_models = clean_saved;
        }
        self.providers.retain(|pid, prof| {
            find_builtin_provider(pid).is_none() || !prof.is_empty_for_builtin()
        });
        if find_builtin_provider(&self.engine.active_provider).is_none()
            && !self.providers.contains_key(&self.engine.active_provider)
        {
            bail!("所选的启用平台「{}」不存在", self.engine.active_provider);
        }
        self.scoring.mode = self.scoring.mode.trim().to_owned();
        if !matches!(
            self.scoring.mode.as_str(),
            "local_startlux" | "follow_ai" | "cloud_llm"
        ) {
            bail!("公屏评分模型模式无效（需为 local_startlux、follow_ai 或 cloud_llm）");
        }
        self.scoring.provider_id = self.scoring.provider_id.trim().to_owned();
        if self.scoring.provider_id.is_empty() {
            self.scoring.provider_id = default_active_provider();
        }
        if find_builtin_provider(&self.scoring.provider_id).is_none()
            && !self.providers.contains_key(&self.scoring.provider_id)
        {
            bail!("公屏评分所选平台「{}」不存在", self.scoring.provider_id);
        }
        self.scoring.model = self.scoring.model.trim().to_owned();
        if !self.scoring.model.is_empty() {
            self.scoring.model = validate_model_id(&self.scoring.model)?;
        }
        validate_vip(&self.vip_reply)?;
        if !(1..=8).contains(&self.context.max_speech_lines)
            || !(1..=8).contains(&self.context.max_chat_lines)
            || self.context.min_chat_score > 100
        {
            bail!("上下文条数需在 1..8 之间，最低评分需在 0..100 之间");
        }
        if self.rooms.len() > MAX_ROOMS {
            bail!("最多保存 {MAX_ROOMS} 个直播间 AI 配置");
        }
        for (key, room) in &mut self.rooms {
            if !valid_room_key(key) {
                bail!("直播间配置键格式无效：{key}");
            }
            room.last_label = clean_inline(&room.last_label, 80)?;
            room.host_nickname = clean_inline(&room.host_nickname, 24)?;
            room.talent_type = clean_inline(&room.talent_type, 24)?;
            if room.talent_type.is_empty() {
                room.talent_type = default_talent_type();
            }
            room.audience_call = clean_inline(&room.audience_call, 24)?;
            if room.audience_call.is_empty() {
                room.audience_call = default_audience_call();
            }
            room.persona_notes = clean_inline(&room.persona_notes, 300)?;
            if !matches!(room.periodic_mode.as_str(), "fixed" | "ai") {
                bail!("周期文案模式必须为 fixed 或 ai");
            }
            if !(10..=86400).contains(&room.periodic_interval_seconds)
                || room.periodic_min_comments > 10_000
            {
                bail!("周期 AI 间隔需在 10..86400 秒之间，评论门槛不超过 10000 条");
            }
            room.favorite_emojis = sanitize_list(&room.favorite_emojis, 8, 16)?;
            room.recent_talents = sanitize_list(&room.recent_talents, 10, 32)?;
            room.forbidden_words = sanitize_list(&room.forbidden_words, 32, 24)?;
            if let Some(ov) = &room.vip_override {
                let resolved = ov.resolve(&self.vip_reply);
                validate_vip(&resolved)?;
                if ov.is_empty() {
                    room.vip_override = None;
                }
            }
        }
        Ok(())
    }

    pub fn effective_vip_for(&self, room_key: &str) -> VipReplySettings {
        self.rooms
            .get(room_key)
            .and_then(|r| r.vip_override.as_ref())
            .map(|ov| ov.resolve(&self.vip_reply))
            .unwrap_or_else(|| self.vip_reply.clone())
    }

    pub fn record_recent_talent(&mut self, room_key: &str, label: &str, talent: &str) -> Result<()> {
        let cleaned = clean_inline(talent, 32)?;
        if cleaned.is_empty() {
            return Ok(());
        }
        if !self.rooms.contains_key(room_key) && self.rooms.len() >= MAX_ROOMS {
            return Ok(());
        }
        let room = self.rooms.entry(room_key.to_owned()).or_default();
        if room.last_label.is_empty() && !label.trim().is_empty() {
            room.last_label = clean_inline(label, 80).unwrap_or_default();
        }
        room.recent_talents.retain(|item| item != &cleaned);
        room.recent_talents.insert(0, cleaned);
        room.recent_talents.truncate(10);
        Ok(())
    }

    pub fn resolve_provider(&self, provider_id: &str) -> Result<ResolvedProviderConfig> {
        let override_cfg = self.providers.get(provider_id);
        if let Some(meta) = find_builtin_provider(provider_id) {
            let protocol = override_cfg
                .and_then(|o| o.protocol)
                .unwrap_or(meta.protocol);
            let base_url = override_cfg
                .map(|o| o.base_url.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or(meta.default_base_url)
                .to_owned();
            let model = override_cfg
                .map(|o| o.model.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or(meta.default_model)
                .to_owned();
            let name = override_cfg
                .map(|o| o.name.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or(meta.name)
                .to_owned();
            let thinking_mode = override_cfg
                .map(|o| o.thinking_mode.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("disabled")
                .to_owned();
            let resolved_endpoint = resolve_endpoint_url(&base_url, protocol);
            return Ok(ResolvedProviderConfig {
                id: meta.id.to_owned(),
                name,
                builtin: true,
                custom: false,
                protocol,
                requires_key: !is_loopback_url(&base_url),
                base_url,
                default_base_url: meta.default_base_url.to_owned(),
                resolved_endpoint,
                model,
                default_model: meta.default_model.to_owned(),
                thinking_mode,
                preset_models: meta.preset_models.iter().map(|s| (*s).to_owned()).collect(),
                saved_models: override_cfg.map(|o| o.saved_models.clone()).unwrap_or_default(),
                fallback_models: override_cfg
                    .map(|o| o.fallback_models.clone())
                    .unwrap_or_default(),
                provider_sort: override_cfg
                    .map(|o| o.provider_sort.clone())
                    .unwrap_or_default(),
                provider_order: override_cfg
                    .map(|o| o.provider_order.clone())
                    .unwrap_or_default(),
                supports_unified_routing: meta.supports_unified_routing,
                docs_url: meta.docs_url.to_owned(),
            });
        }
        let custom = override_cfg.with_context(|| format!("未找到平台配置：{provider_id}"))?;
        let protocol = custom.protocol.unwrap_or(ApiProtocol::OpenaiChat);
        let thinking_mode = if custom.thinking_mode.trim().is_empty() {
            default_thinking_mode()
        } else {
            custom.thinking_mode.trim().to_owned()
        };
        let resolved_endpoint = resolve_endpoint_url(&custom.base_url, protocol);
        Ok(ResolvedProviderConfig {
            id: provider_id.to_owned(),
            name: custom.name.clone(),
            builtin: false,
            custom: true,
            protocol,
            requires_key: !is_loopback_url(&custom.base_url),
            base_url: custom.base_url.clone(),
            default_base_url: custom.base_url.clone(),
            resolved_endpoint,
            model: custom.model.clone(),
            default_model: custom.model.clone(),
            thinking_mode,
            preset_models: vec![],
            saved_models: custom.saved_models.clone(),
            fallback_models: custom.fallback_models.clone(),
            provider_sort: custom.provider_sort.clone(),
            provider_order: custom.provider_order.clone(),
            supports_unified_routing: true,
            docs_url: String::new(),
        })
    }

    pub fn resolve_active_provider(&self) -> Result<ResolvedProviderConfig> {
        let pid = if self.engine.active_provider.trim().is_empty() {
            "tokenplus"
        } else {
            self.engine.active_provider.trim()
        };
        self.resolve_provider(pid)
            .or_else(|_| self.resolve_provider("tokenplus"))
    }

    pub fn resolve_scoring_provider(&self) -> Result<Option<ResolvedProviderConfig>> {
        match self.scoring.mode.as_str() {
            "local_startlux" => Ok(None),
            "follow_ai" => {
                if self.engine.mode == "cloud_llm" {
                    Ok(Some(self.resolve_active_provider()?))
                } else {
                    Ok(None)
                }
            }
            "cloud_llm" => {
                let mut resolved = self.resolve_provider(&self.scoring.provider_id)?;
                if !self.scoring.model.trim().is_empty() {
                    resolved.model = self.scoring.model.trim().to_owned();
                }
                Ok(Some(resolved))
            }
            _ => bail!("公屏评分模型模式无效"),
        }
    }

    pub fn all_resolved_providers(&self) -> Vec<ResolvedProviderConfig> {
        let mut out = Vec::with_capacity(BUILTIN_PROVIDERS.len() + self.providers.len());
        for meta in BUILTIN_PROVIDERS {
            if let Ok(resolved) = self.resolve_provider(meta.id) {
                out.push(resolved);
            }
        }
        for pid in self.providers.keys() {
            if find_builtin_provider(pid).is_none() {
                if let Ok(resolved) = self.resolve_provider(pid) {
                    out.push(resolved);
                }
            }
        }
        out
    }
}

fn validate_vip(vip: &VipReplySettings) -> Result<()> {
    if !(1..=100_000).contains(&vip.douyin_min_fan_level)
        || !(1..=100_000).contains(&vip.wechat_min_fan_level)
    {
        bail!("粉丝团灯牌等级阈值需在 1 至 100000 之间");
    }
    if !(5..=3600).contains(&vip.cooldown_seconds) {
        bail!("专属回复时间阈值需在 5 至 3600 秒之间");
    }
    Ok(())
}

fn sanitize_list(items: &[String], max_len: usize, max_item_chars: usize) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for item in items {
        let cleaned = clean_inline(item, max_item_chars)?;
        if !cleaned.is_empty() && !out.contains(&cleaned) {
            out.push(cleaned);
            if out.len() >= max_len {
                break;
            }
        }
    }
    Ok(out)
}

pub fn config_file_path(config_dir: &Path) -> PathBuf {
    config_dir.join("ai-studio.yml")
}

pub fn load_from_dir(config_dir: &Path) -> Result<AiStudioConfig> {
    let _guard = SAVE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| anyhow::anyhow!("AI 配置锁不可用"))?;
    let path = config_file_path(config_dir);
    if !path.exists() {
        return Ok(AiStudioConfig::default());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .context("打开 ai-studio.yml 失败")?
        .take((MAX_CONFIG_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_CONFIG_BYTES {
        bail!("ai-studio.yml 超过 64 KiB 上限");
    }
    let mut cfg: AiStudioConfig =
        serde_yaml_ng::from_slice(&bytes).context("解析 ai-studio.yml 失败")?;
    cfg.sanitize_and_validate()?;
    Ok(cfg)
}

pub fn save_to_dir(config_dir: &Path, config: &mut AiStudioConfig) -> Result<()> {
    let _guard = SAVE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| anyhow::anyhow!("AI 配置锁不可用"))?;
    config.sanitize_and_validate()?;
    std::fs::create_dir_all(config_dir).context("创建配置目录失败")?;
    let serialized = format!(
        "# 直播助手 · AI 场控台持久化配置（升级版本时自动继承）\n{}",
        serde_yaml_ng::to_string(config)?
    );
    if serialized.len() > MAX_CONFIG_BYTES {
        bail!("AI 配置文件内容超过 64 KiB 上限");
    }
    let target = config_file_path(config_dir);
    let mut tmp = tempfile::NamedTempFile::new_in(config_dir)?;
    tmp.write_all(serialized.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(target).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_room_profiles_and_resolves_vip_overrides_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = load_from_dir(dir.path()).unwrap();
        assert_eq!(cfg.engine.mode, "local_startlux");
        assert_eq!(cfg.vip_reply.douyin_min_fan_level, 12);
        assert_eq!(cfg.vip_reply.wechat_min_fan_level, 7);
        assert_eq!(cfg.vip_reply.cooldown_seconds, 30);

        let key = make_room_key("douyin", Some("7391829102"), "douyin-main");
        cfg.rooms.insert(
            key.clone(),
            RoomAiProfile {
                last_label: "小心怡直播间".into(),
                host_nickname: "小心怡".into(),
                talent_type: "唱歌".into(),
                audience_call: "直播间家人们".into(),
                favorite_emojis: vec!["[抱拳]".into(), "[玫瑰]".into()],
                recent_talents: vec![],
                persona_notes: "伤感情歌".into(),
                forbidden_words: vec!["违禁词".into()],
                periodic_mode: "ai".into(),
                periodic_interval_seconds: 180,
                periodic_min_comments: 6,
                vip_override: Some(VipReplyOverride {
                    douyin_star_guardian: Some(true),
                    douyin_min_fan_level: Some(15),
                    wechat_min_fan_level: None,
                    cooldown_seconds: Some(45),
                }),
            },
        );
        cfg.record_recent_talent(&key, "小心怡直播间", "求佛").unwrap();
        cfg.record_recent_talent(&key, "小心怡直播间", "后来").unwrap();
        cfg.record_recent_talent(&key, "小心怡直播间", "求佛").unwrap();
        save_to_dir(dir.path(), &mut cfg).unwrap();

        let reloaded = load_from_dir(dir.path()).unwrap();
        assert_eq!(
            reloaded.rooms[&key].recent_talents,
            vec!["求佛".to_owned(), "后来".to_owned()]
        );
        assert_eq!(reloaded.rooms[&key].periodic_mode, "ai");
        let vip = reloaded.effective_vip_for(&key);
        assert_eq!(vip.douyin_min_fan_level, 15);
        assert_eq!(vip.cooldown_seconds, 45);
        assert_eq!(vip.wechat_min_fan_level, 7);
    }

    #[test]
    fn resolves_tokenplus_unified_endpoints_routing_and_custom_providers() {
        assert_eq!(
            resolve_endpoint_url("https://api.tokenplus.cn/v1", ApiProtocol::OpenaiChat),
            "https://api.tokenplus.cn/v1/chat/completions"
        );
        assert_eq!(
            resolve_endpoint_url("https://api.tokenplus.cn", ApiProtocol::OpenaiChat),
            "https://api.tokenplus.cn/v1/chat/completions"
        );
        assert_eq!(
            resolve_endpoint_url(
                "https://api.tokenplus.cn/v1",
                ApiProtocol::AnthropicMessages
            ),
            "https://api.tokenplus.cn/v1/messages"
        );
        assert_eq!(
            resolve_endpoint_url("https://api.tokenplus.cn/v1", ApiProtocol::OpenaiResponses),
            "https://api.tokenplus.cn/v1/responses"
        );
        assert_eq!(
            resolve_models_url("https://api.tokenplus.cn/v1/chat/completions"),
            "https://api.tokenplus.cn/v1/models?output_modalities=text&limit=500"
        );
        assert_eq!(
            validate_model_id("deepseek-chat?provider=siliconflow,baidu").unwrap(),
            "deepseek-chat?provider=siliconflow,baidu"
        );
        assert!(validate_model_id("deepseek-chat?foo=bar").is_err());

        let dir = tempfile::tempdir().unwrap();
        let mut cfg = AiStudioConfig::default();
        cfg.engine.active_provider = "tokenplus".into();
        cfg.providers.insert(
            "tokenplus".into(),
            ProviderProfileConfig {
                model: "deepseek-chat?provider=siliconflow".into(),
                fallback_models: vec!["qwen-plus".into(), "glm-4-plus".into()],
                provider_sort: "latency".into(),
                provider_order: vec!["siliconflow".into()],
                saved_models: vec!["deepseek-chat".into(), "qwen-plus".into()],
                ..Default::default()
            },
        );
        cfg.providers.insert(
            "team-gw".into(),
            ProviderProfileConfig {
                name: "团队网关".into(),
                protocol: Some(ApiProtocol::AnthropicMessages),
                base_url: "https://gw.example.com/v1".into(),
                model: "claude-sonnet-4-20250514".into(),
                custom: true,
                ..Default::default()
            },
        );
        save_to_dir(dir.path(), &mut cfg).unwrap();

        let raw_yaml = std::fs::read_to_string(config_file_path(dir.path())).unwrap();
        assert!(!raw_yaml.contains("api_key"));

        let loaded = load_from_dir(dir.path()).unwrap();
        let tp = loaded.resolve_active_provider().unwrap();
        assert_eq!(tp.id, "tokenplus");
        assert_eq!(tp.model, "deepseek-chat?provider=siliconflow");
        assert_eq!(tp.fallback_models, vec!["qwen-plus", "glm-4-plus"]);
        assert_eq!(tp.provider_sort, "latency");
        let custom = loaded.resolve_provider("team-gw").unwrap();
        assert!(custom.custom);
        assert_eq!(
            custom.resolved_endpoint,
            "https://gw.example.com/v1/messages"
        );
    }

    #[test]
    fn scoring_model_config_resolves_local_follow_and_dedicated_cloud() {
        let mut cfg = AiStudioConfig::default();
        assert_eq!(cfg.scoring.mode, "local_startlux");
        assert!(cfg.resolve_scoring_provider().unwrap().is_none());

        cfg.engine.mode = "cloud_llm".into();
        cfg.engine.active_provider = "deepseek".into();
        cfg.scoring.mode = "follow_ai".into();
        let followed = cfg.resolve_scoring_provider().unwrap().unwrap();
        assert_eq!(followed.id, "deepseek");

        cfg.scoring.mode = "cloud_llm".into();
        cfg.scoring.provider_id = "openai".into();
        cfg.scoring.model = "gpt-4o-mini".into();
        let dedicated = cfg.resolve_scoring_provider().unwrap().unwrap();
        assert_eq!(dedicated.id, "openai");
        assert_eq!(dedicated.model, "gpt-4o-mini");

        cfg.scoring.provider_id = "gemini_decisions".into();
        cfg.scoring.model.clear();
        let gemini = cfg.resolve_scoring_provider().unwrap().unwrap();
        assert_eq!(gemini.protocol, ApiProtocol::GeminiDecisions);
        assert_eq!(gemini.model, "gemini-decision-1");
        assert_eq!(
            gemini.resolved_endpoint,
            "https://generativelanguage.googleapis.com/v1beta/decisions"
        );
    }
}
