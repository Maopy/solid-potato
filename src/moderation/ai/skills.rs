//! Built-in and user-customizable `SKILL.md` definitions, talent-aware lexicon, and template rendering.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

const BUILTIN_SKILLS: &[(&str, &str)] = &[
    (
        "live-stream-ops",
        include_str!("../../../assets/moderation/skills/live-stream-ops.md"),
    ),
    (
        "talent-intro",
        include_str!("../../../assets/moderation/skills/talent-intro.md"),
    ),
    (
        "vip-exclusive-reply",
        include_str!("../../../assets/moderation/skills/vip-exclusive-reply.md"),
    ),
    (
        "periodic-ops",
        include_str!("../../../assets/moderation/skills/periodic-ops.md"),
    ),
    (
        "talent-stage-mc",
        include_str!("../../../assets/moderation/skills/talent-stage-mc.md"),
    ),
    (
        "talent-encore-host",
        include_str!("../../../assets/moderation/skills/talent-encore-host.md"),
    ),
    (
        "lively-cohost",
        include_str!("../../../assets/moderation/skills/lively-cohost.md"),
    ),
    (
        "invisible-wingman",
        include_str!("../../../assets/moderation/skills/invisible-wingman.md"),
    ),
];

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frontmatter {
    id: String,
    name: String,
    category: String,
    summary: String,
    #[serde(default)]
    templates: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub category: String,
    pub summary: String,
    pub instructions: String,
    pub templates: Vec<String>,
    pub custom: bool,
}

pub fn parse_skill_markdown(raw: &str, custom: bool) -> Result<Skill> {
    let normalized = raw.trim_start_matches('\u{feff}');
    let rest = normalized
        .strip_prefix("---\n")
        .or_else(|| normalized.strip_prefix("---\r\n"))
        .context("SKILL.md 缺少 YAML Frontmatter 起始标记 `---`")?;
    let (yaml_part, body_part) = rest
        .split_once("\n---\n")
        .or_else(|| rest.split_once("\r\n---\r\n"))
        .context("SKILL.md 缺少 YAML Frontmatter 结束标记 `---`")?;
    let meta: Frontmatter =
        serde_yaml_ng::from_str(yaml_part).context("解析 SKILL.md 元数据失败")?;
    if meta.id.trim().is_empty()
        || meta.id.len() > 64
        || !meta
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!("Skill ID 无效：{}", meta.id);
    }
    let body = body_part.trim();
    if body.is_empty() || body.chars().count() > 4000 {
        bail!("Skill 正文不能为空且不能超过 4000 字");
    }
    if meta.templates.len() > 32 {
        bail!("Skill 模板数量不能超过 32 条");
    }
    Ok(Skill {
        id: meta.id,
        name: meta.name.trim().to_owned(),
        category: meta.category.trim().to_owned(),
        summary: meta.summary.trim().to_owned(),
        instructions: body.to_owned(),
        templates: meta
            .templates
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect(),
        custom,
    })
}

pub fn load_all_skills(config_dir: Option<&Path>) -> Vec<Skill> {
    let mut order = Vec::new();
    let mut map = BTreeMap::new();
    for (_, raw) in BUILTIN_SKILLS {
        if let Ok(skill) = parse_skill_markdown(raw, false) {
            order.push(skill.id.clone());
            map.insert(skill.id.clone(), skill);
        }
    }
    if let Some(dir) = config_dir.map(|d| d.join("skills")) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            let mut paths: Vec<_> = entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    p.extension().and_then(|s| s.to_str()) == Some("md")
                        || p.join("SKILL.md").is_file()
                })
                .collect();
            paths.sort();
            for path in paths.into_iter().take(24) {
                let file = if path.is_dir() {
                    path.join("SKILL.md")
                } else {
                    path
                };
                if let Ok(bytes) = std::fs::read(&file) {
                    if bytes.len() <= 32_768 {
                        if let Ok(text) = String::from_utf8(bytes) {
                            if let Ok(skill) = parse_skill_markdown(&text, true) {
                                if !order.contains(&skill.id) {
                                    order.push(skill.id.clone());
                                }
                                map.insert(skill.id.clone(), skill);
                            }
                        }
                    }
                }
            }
        }
    }
    order
        .into_iter()
        .filter_map(|id| map.remove(&id))
        .collect()
}

pub struct TemplateVars {
    pub host: String,
    pub audience_call: String,
    pub talent_type: String,
    pub talent_name: Option<String>,
    pub current_piece: Option<String>,
    pub dedicate_to: Option<String>,
    pub emojis: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TalentLexicon {
    pub is_pure_dance: bool,
    pub measure: &'static str,
    pub verb: &'static str,
    pub done: &'static str,
    pub sense: &'static str,
    pub praise: &'static str,
    pub craft: &'static str,
    pub hardship: &'static str,
    pub program_word: &'static str,
}

impl TalentLexicon {
    pub fn from_type(talent_type: &str) -> Self {
        let has_dance = talent_type.contains("舞")
            || talent_type.contains("爵士")
            || talent_type.contains("古典")
            || talent_type.contains("拉丁")
            || talent_type.contains("恰恰");
        let has_vocal = talent_type.contains("歌")
            || talent_type.contains("唱")
            || talent_type.contains("声乐");
        let has_inst = talent_type.contains("琴")
            || talent_type.contains("筝")
            || talent_type.contains("笛")
            || talent_type.contains("琵琶")
            || talent_type.contains("二胡")
            || talent_type.contains("器乐");

        if has_dance && !has_vocal {
            Self {
                is_pure_dance: true,
                measure: "一支",
                verb: "跳",
                done: "跳完",
                sense: "看",
                praise: "好看",
                craft: "舞姿和节奏",
                hardship: "连跳几支很耗体力",
                program_word: "舞曲",
            }
        } else if has_vocal {
            Self {
                is_pure_dance: false,
                measure: "一首",
                verb: "唱",
                done: "唱完",
                sense: "听",
                praise: "好听",
                craft: "现场唱腔",
                hardship: "连唱几首很费嗓子",
                program_word: "好歌",
            }
        } else if has_inst {
            Self {
                is_pure_dance: false,
                measure: "一曲",
                verb: "演奏",
                done: "演完",
                sense: "听",
                praise: "好听",
                craft: "现场演奏",
                hardship: "连续演奏很费心力",
                program_word: "曲目",
            }
        } else {
            Self {
                is_pure_dance: false,
                measure: "一段",
                verb: "演绎",
                done: "演完",
                sense: "看",
                praise: "精彩",
                craft: "现场表现",
                hardship: "连着表演确实辛苦",
                program_word: "节目",
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PieceMood {
    Guofeng,
    Nostalgic,
    Upbeat,
    General,
}

impl PieceMood {
    pub fn infer(raw_piece: &str) -> Self {
        let s = raw_piece.trim_matches(['《', '》', ' ', '"', '“', '”']);
        if s.is_empty() {
            return Self::General;
        }
        const GUOFENG_KEYS: &[&str] = &[
            "唐僧", "谣", "古风", "青花", "红昭", "寄明月", "芒种", "赤伶", "兰亭", "东风",
            "惊鸿", "霓裳", "长安", "洛阳", "江南", "琵琶", "风华", "佳人", "胭脂", "桃花",
            "寒江", "明月", "广寒", "落花", "折柳", "醉清风", "谪仙", "探窗", "游山恋", "半壶纱",
            "云水", "禅", "赋", "辞",
        ];
        if GUOFENG_KEYS.iter().any(|k| s.contains(k)) {
            return Self::Guofeng;
        }
        const UPBEAT_KEYS: &[&str] = &[
            "DJ", "dj", "摇", "嗨", "蹦", "火", "辣", "甜", "快乐", "派对", "卡点", "恰恰",
            "探戈", "迪斯科", "摇滚", "热烈", "阳光", "护花", "青苹果", "潇洒", "最炫", "苹果",
            "卡路里", "爱你", "蜜雪", "科目三",
        ];
        if UPBEAT_KEYS.iter().any(|k| s.contains(k)) {
            return Self::Upbeat;
        }
        const NOSTALGIC_KEYS: &[&str] = &[
            "求佛", "谢谢你的爱", "水手", "过火", "后来", "光辉", "海阔", "吻别", "忘情",
            "偏偏", "千千阙", "女人花", "伤心", "单身", "黄昏", "记事本", "传奇", "潮水",
            "月亮", "心太软", "朋友", "同桌", "童年", "凡人", "十年", "红豆", "爱", "情",
            "泪", "佛", "伤", "愁", "念", "忆", "昔", "旧", "醉", "一生", "岁月", "往事",
            "曾经", "执着", "诺言",
        ];
        if NOSTALGIC_KEYS.iter().any(|k| s.contains(k)) {
            return Self::Nostalgic;
        }
        Self::General
    }
}

const BANNED_FLUFF: &[&str] = &[
    // Empty passerby bot spam
    "看到你的留言",
    "列的留言啦",
    "的留言啦",
    "收到你说的",
    "说得太对了",
    "欢迎回家",
    "感谢陪伴",
    "一路陪伴",
    "一直都在",
    "不迷路",
    "路过也是缘分",
    "有你们老家人",
    "有你们真踏实",
    // Stiff customer-service / robot-admin AI phrasing
    "备选单",
    "当前这趴",
    "收到设备反馈",
    "说说经验",
    "平时也是这么看的吗",
    "偏爱怀旧老歌 还是",
    "不用刷屏",
];

pub fn contains_banned_fluff(text: &str) -> bool {
    BANNED_FLUFF.iter().any(|phrase| text.contains(phrase))
}

pub fn has_talent_mismatch(text: &str, talent_type: &str) -> bool {
    let lex = TalentLexicon::from_type(talent_type);
    if lex.is_pure_dance {
        ["唱完", "听歌", "全开麦", "费嗓", "快歌", "慢歌", "嗓音", "歌声"]
            .iter()
            .any(|bad| text.contains(bad))
    } else {
        false
    }
}

/// Filter out pure greetings, check-ins, bracket emojis, numbers, and generic cheers that have no concrete topic to reply to.
pub fn is_substantive_viewer_comment(text: &str) -> bool {
    let mut without_brackets = String::with_capacity(text.len());
    let mut in_bracket = false;
    let mut bracket_len = 0usize;
    for ch in text.chars() {
        if ch == '[' || ch == '【' {
            in_bracket = true;
            bracket_len = 0;
            continue;
        }
        if in_bracket {
            bracket_len += 1;
            if ch == ']' || ch == '】' || bracket_len > 8 {
                in_bracket = false;
            }
            continue;
        }
        without_brackets.push(ch);
    }
    let core: String = without_brackets
        .chars()
        .filter(|c| {
            c.is_alphanumeric()
                && !c.is_ascii_digit()
                || matches!(*c, '?' | '？' | '《' | '》')
        })
        .collect();
    let trimmed = core.trim_matches(['?', '？']);
    if trimmed.chars().count() < 2 {
        return false;
    }
    let first_char = trimmed.chars().next().unwrap();
    if trimmed.chars().all(|c| c == first_char)
        || trimmed
            .chars()
            .all(|c| matches!(c, '哈' | '嘿' | '嘻' | '呵' | '哦' | '嗯' | '啊' | '呀' | '哇'))
    {
        return false;
    }
    const TRIVIAL_PHRASES: &[&str] = &[
        "来了",
        "来啦",
        "来咯",
        "来喽",
        "我来了",
        "我来啦",
        "晚上好",
        "晚上好呀",
        "早上好",
        "早上好呀",
        "中午好",
        "下午好",
        "下午好呀",
        "大家晚上好",
        "主播晚上好",
        "主播好",
        "你好",
        "您好",
        "哈喽",
        "打卡",
        "签到",
        "报到",
        "报道",
        "加油",
        "支持",
        "支持一下",
        "支持主播",
        "好听",
        "真好听",
        "太好听了",
        "好看",
        "真好看",
        "好美",
        "真美",
        "真棒",
        "好棒",
        "厉害",
        "太厉害了",
        "牛逼",
        "优秀",
        "点点关注",
        "点个关注",
        "点亮粉丝灯牌",
        "点点粉丝灯牌",
        "点亮灯牌",
        "点点小红心",
        "飘波小红心",
    ];
    let deduped = collapse_repeated_phrase(trimmed);
    if !core.contains(['?', '？', '《', '》'])
        && (TRIVIAL_PHRASES.contains(&trimmed) || TRIVIAL_PHRASES.contains(&deduped))
    {
        return false;
    }
    true
}

fn collapse_repeated_phrase(s: &str) -> &str {
    for unit_bytes in 1..=s.len() / 2 {
        if s.len() % unit_bytes == 0 && s.is_char_boundary(unit_bytes) {
            let unit = &s[..unit_bytes];
            if unit.chars().count() >= 2 && s.as_bytes().chunks(unit_bytes).all(|c| c == unit.as_bytes()) {
                return unit;
            }
        }
    }
    s
}

pub fn format_talent_title(raw: &str, talent_type: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with('《') && trimmed.ends_with('》') {
        return trimmed.to_owned();
    }
    let stripped = trimmed.trim_matches(['《', '》', '"', '“', '”']);
    let no_book_marks = talent_type.contains("杂技")
        || talent_type.contains("体能")
        || talent_type.contains("互动");
    if no_book_marks {
        stripped.to_owned()
    } else {
        format!("《{stripped}》")
    }
}

pub fn talent_measure_word(talent_type: &str) -> &'static str {
    TalentLexicon::from_type(talent_type).measure
}

pub fn platform_unit_limit(platform: &str) -> usize {
    if platform == "douyin" { 50 } else { 80 }
}

pub fn measure_platform_units(text: &str, platform: &str) -> usize {
    if platform == "douyin" {
        text.encode_utf16().count()
    } else {
        text.chars().count()
    }
}

pub fn fits_platform(text: &str, platform: &str) -> bool {
    crate::moderation::fill::validate_text(text).is_ok()
        && measure_platform_units(text, platform) <= platform_unit_limit(platform)
}

/// Real operators repeat the SAME emoji at the end of a line (`[抱拳][抱拳][抱拳]` or `[玫瑰][玫瑰]`),
/// rotating across configured emojis between different candidate lines.
fn emoji_tail_indexed(emojis: &[String], count: usize, variant_idx: usize) -> String {
    if count == 0 || emojis.is_empty() {
        return String::new();
    }
    let chosen = &emojis[variant_idx % emojis.len()];
    let mut out = String::from(" ");
    for _ in 0..count {
        out.push_str(chosen);
    }
    out
}

pub fn render_template_fitting(
    template: &str,
    vars: &TemplateVars,
    platform: &str,
    forbidden: &[String],
) -> Option<String> {
    render_template_fitting_variant(template, vars, platform, forbidden, 0)
}

/// Render a template with talent-specific lexicon and step down trailing emoji count to fit platform limits.
pub fn render_template_fitting_variant(
    template: &str,
    vars: &TemplateVars,
    platform: &str,
    forbidden: &[String],
    variant_idx: usize,
) -> Option<String> {
    let lex = TalentLexicon::from_type(&vars.talent_type);
    let formatted_talent = vars
        .talent_name
        .as_deref()
        .map(|t| format_talent_title(t, &vars.talent_type))
        .unwrap_or_default();
    let current_piece = vars
        .current_piece
        .as_deref()
        .or(vars.talent_name.as_deref())
        .filter(|s| !s.trim().is_empty())
        .map(|t| format_talent_title(t, &vars.talent_type))
        .unwrap_or_else(|| format!("精彩{}", lex.program_word));
    let dedicate = match vars.dedicate_to.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(who) => format!("{who}和{}", vars.audience_call),
        None => vars.audience_call.clone(),
    };

    for max_emoji in (0..=3).rev() {
        let text = template
            .replace("{量词}", lex.measure)
            .replace("{动作}", lex.verb)
            .replace("{动作完}", lex.done)
            .replace("{感官}", lex.sense)
            .replace("{好感词}", lex.praise)
            .replace("{才艺看点}", lex.craft)
            .replace("{辛苦词}", lex.hardship)
            .replace("{节目单}", lex.program_word)
            .replace("{才艺}", &formatted_talent)
            .replace("{当前曲目}", &current_piece)
            .replace("{才艺类型}", &vars.talent_type)
            .replace("{送给对象}", &dedicate)
            .replace("{主播}", &vars.host)
            .replace("{观众称呼}", &vars.audience_call)
            .replace("{表情3}", &emoji_tail_indexed(&vars.emojis, max_emoji.min(3), variant_idx))
            .replace("{表情2}", &emoji_tail_indexed(&vars.emojis, max_emoji.min(2), variant_idx))
            .replace("{表情1}", &emoji_tail_indexed(&vars.emojis, max_emoji.min(1), variant_idx));
        let normalized = text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if normalized.is_empty() {
            continue;
        }
        if forbidden.iter().any(|w| !w.is_empty() && normalized.contains(w)) {
            return None;
        }
        if fits_platform(&normalized, platform) {
            return Some(normalized);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_skills_parse_and_render_within_douyin_50_utf16_limit() {
        let skills = load_all_skills(None);
        assert!(skills.len() >= 8);
        let intro = skills.iter().find(|s| s.id == "talent-intro").unwrap();
        let vars = TemplateVars {
            host: "小心怡".into(),
            audience_call: "直播间家人们".into(),
            talent_type: "舞蹈".into(),
            talent_name: Some("求佛".into()),
            current_piece: Some("唐僧谣".into()),
            dedicate_to: None,
            emojis: vec!["[抱拳]".into(), "[玫瑰]".into()],
        };
        let rendered =
            render_template_fitting_variant(&intro.templates[0], &vars, "douyin", &[], 0).unwrap();
        assert!(rendered.contains("一支《求佛》"));
        assert!(rendered.contains("小心怡"));
        assert!(rendered.contains("[抱拳][抱拳][抱拳]"), "got: {rendered}");
        assert!(fits_platform(&rendered, "douyin"));

        for skill in &skills {
            for (idx, tpl) in skill.templates.iter().enumerate() {
                let line =
                    render_template_fitting_variant(tpl, &vars, "douyin", &[], idx)
                        .unwrap_or_else(|| panic!("template failed 50-unit fit: {} -> {}", skill.id, tpl));
                assert!(
                    !has_talent_mismatch(&line, "舞蹈"),
                    "dance room template leaked vocal word in {}: {}",
                    skill.id,
                    line
                );
                assert!(
                    !contains_banned_fluff(&line),
                    "template contained banned fluff in {}: {}",
                    skill.id,
                    line
                );
            }
        }

        assert_eq!(PieceMood::infer("唐僧谣"), PieceMood::Guofeng);
        assert_eq!(PieceMood::infer("求佛"), PieceMood::Nostalgic);
        assert_eq!(PieceMood::infer("谢谢你的爱"), PieceMood::Nostalgic);
        assert!(!is_substantive_viewer_comment("晚上好 [玫瑰][玫瑰]"));
        assert!(!is_substantive_viewer_comment("来了来了"));
        assert!(!is_substantive_viewer_comment("66666"));
        assert!(!is_substantive_viewer_comment("点亮粉丝灯牌"));
        assert!(is_substantive_viewer_comment("唱首老歌听听"));
        assert!(is_substantive_viewer_comment("这首歌叫什么名字？"));
        assert!(is_substantive_viewer_comment("这段粤语咬字很标准"));
    }
}
