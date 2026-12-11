//! Independent, opt-in page-side like scheduling configuration.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
fn default_initial() -> bool {
    true
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LikeClaim {
    pub v: u32,
    pub connection_id: String,
    pub binding_id: String,
    pub page_url: String,
    #[serde(default)]
    pub room_identity: Option<String>,
    #[serde(default)]
    pub input_ready: Option<bool>,
    #[serde(default = "default_initial")]
    pub initial: bool,
}

pub(crate) fn should_claim(
    initial: bool,
    previous_next: Option<i64>,
    now: i64,
    missed: &str,
) -> bool {
    initial
        || missed != "skip"
        || previous_next.is_none_or(|next| now.saturating_sub(next) <= 3_000)
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct LikeConfig {
    pub enabled: bool,
    pub mode: String,
    pub interval_ms: u64,
    pub every_minutes: u32,
    pub batch_count: u32,
    pub missed: String,
    pub target_selector: Option<String>,
}
impl Default for LikeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: "continuous".into(),
            interval_ms: 100,
            every_minutes: 10,
            batch_count: 200,
            missed: "catch_up_once".into(),
            target_selector: None,
        }
    }
}
impl LikeConfig {
    pub fn validate(&self, _platform: &str) -> Result<()> {
        if !matches!(self.mode.as_str(), "continuous" | "clock")
            || !(50..=60000).contains(&self.interval_ms)
            || self.every_minutes == 0
            || self.every_minutes > 60
            || 60 % self.every_minutes != 0
            || !(1..=10000).contains(&self.batch_count)
            || !matches!(self.missed.as_str(), "skip" | "catch_up_once")
            || self.target_selector.as_ref().is_some_and(|s| {
                s.trim().is_empty() || s.len() > 1024 || s.chars().any(char::is_control)
            })
        {
            bail!(
                "invalid likes config: mode=continuous/clock, interval_ms=50..60000, every_minutes must divide 60, batch_count=1..10000, missed=skip/catch_up_once"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backend_decides_whether_to_skip_missed_periods() {
        assert!(should_claim(true, Some(100_000), 110_000, "skip"));
        assert!(!should_claim(false, Some(100_000), 103_001, "skip"));
        assert!(should_claim(false, Some(100_000), 103_000, "skip"));
        assert!(should_claim(false, Some(100_000), 110_000, "catch_up_once"));
        assert!(should_claim(false, None, 110_000, "skip"));
    }
    #[test]
    fn validates_modes_clock_alignment_and_key_interval() {
        let mut c = LikeConfig::default();
        assert!(!c.enabled);
        c.enabled = true;
        c.mode = "clock".into();
        c.validate("douyin").unwrap();
        c.every_minutes = 7;
        assert!(c.validate("douyin").is_err());
        c.every_minutes = 10;
        c.interval_ms = 300;
        c.validate("douyin").unwrap();
        c.mode = "continuous".into();
        c.interval_ms = 50;
        c.validate("wechat_channels").unwrap();
        c.interval_ms = 49;
        assert!(c.validate("wechat_channels").is_err());
        c.interval_ms = 100;
        c.batch_count = 0;
        assert!(c.validate("wechat_channels").is_err());
    }
}
