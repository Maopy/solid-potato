use super::ProbeBridge;
use crate::moderation::protocol::VERSION;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

impl ProbeBridge {
    pub fn claim_like_period(
        &mut self,
        bearer: &str,
        scope: crate::moderation::likes::LikeClaim,
    ) -> Result<Value> {
        use chrono::Timelike;
        if scope.v != VERSION || !self.scope.matches(&scope.page_url) {
            bail!("invalid like scope");
        }
        self.authorize(bearer, &scope.connection_id, &scope.binding_id)?;
        if self.scope.platform() != "douyin" {
            if let Some(reported) = scope.room_identity.as_deref() {
                if !crate::moderation::events::valid_user_id(reported)
                    || reported.trim().is_empty()
                    || reported.trim() != reported
                {
                    bail!("invalid room identity");
                }
                let profile_likes = self.room_profiles.get(reported).map(|p| p.likes.clone());
                let session = self
                    .sessions
                    .get_mut(&scope.connection_id)
                    .expect("authorized session");
                match session.room_identity.as_deref() {
                    Some(existing) if existing != reported => bail!("直播间已切换"),
                    None => {
                        session.room_identity = Some(reported.to_owned());
                        if let Some(likes) = profile_likes {
                            session.profile.likes = likes;
                        }
                    }
                    _ => {}
                }
            }
        }
        let likes = self.sessions[&scope.connection_id].profile.likes.clone();
        if self.draining || !likes.enabled {
            bail!("likes unavailable");
        }
        let session = &self.sessions[&scope.connection_id];
        let key = if self.scope.platform() == "douyin" {
            let client = session
                .client_id
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("stable tab client required"))?;
            format!("{}#{}", self.scope.room_url, client)
        } else {
            let room = session
                .room_identity
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("直播间身份未识别"))?;
            format!("wechat:{room}#{}", scope.connection_id)
        };
        if likes.mode == "continuous" {
            let now = Instant::now();
            let cadence = Duration::from_millis(likes.interval_ms);
            let session = self
                .sessions
                .get_mut(&scope.connection_id)
                .expect("authorized session");
            let claimed = scope.initial
                || session
                    .last_like_grant
                    .is_none_or(|last| now.saturating_duration_since(last) >= cadence);
            if claimed {
                session.last_like_grant = Some(now);
            }
            return Ok(
                json!({"claimed":claimed,"period_end_ms":chrono::Utc::now().timestamp_millis()+cadence.as_millis() as i64,"batch_count":1,"interval_ms":cadence.as_millis() as u64}),
            );
        }
        let now = chrono::Local::now();
        let start = now
            .with_minute(now.minute() / likes.every_minutes * likes.every_minutes)
            .and_then(|n| n.with_second(0))
            .and_then(|n| n.with_nanosecond(0))
            .ok_or_else(|| anyhow::anyhow!("invalid local clock period"))?
            .timestamp_millis();
        let end = start + likes.every_minutes as i64 * 60000;
        let session = self
            .sessions
            .get_mut(&scope.connection_id)
            .expect("authorized session");
        if scope.initial {
            session.clock_like_remaining = 0;
            session.clock_like_queued = None;
            session.clock_like_attempted = false;
            session.last_like_grant = None;
        }
        let should_claim = crate::moderation::likes::should_claim(
            scope.initial,
            session.next_like_period,
            now.timestamp_millis(),
            &likes.missed,
        );
        session.next_like_period = Some(end);
        let claimed = if should_claim {
            match self
                .journal
                .claim_like_period(&key, likes.every_minutes, start)
            {
                Ok(claimed) => claimed,
                Err(error) => {
                    self.record_storage_error(error)?;
                    false
                }
            }
        } else {
            false
        };
        if claimed {
            let session = self
                .sessions
                .get_mut(&scope.connection_id)
                .expect("authorized session");
            if session.clock_like_remaining == 0 {
                session.clock_like_remaining = likes.batch_count;
                session.clock_like_attempted = false;
            } else if session.clock_like_attempted {
                session.clock_like_queued = Some(likes.batch_count);
            }
        }
        Ok(
            json!({"claimed":claimed,"period_start_ms":start,"period_end_ms":end,"batch_count":likes.batch_count}),
        )
    }
    pub fn claim_like_action(
        &mut self,
        bearer: &str,
        scope: crate::moderation::likes::LikeClaim,
    ) -> Result<Value> {
        if scope.v != VERSION || !self.scope.matches(&scope.page_url) {
            bail!("invalid like scope");
        }
        self.authorize(bearer, &scope.connection_id, &scope.binding_id)?;
        let session = self
            .sessions
            .get_mut(&scope.connection_id)
            .expect("authorized session");
        if self.scope.platform() != "douyin"
            && scope
                .room_identity
                .as_deref()
                .is_some_and(|reported| session.room_identity.as_deref() != Some(reported))
        {
            bail!("直播间已切换");
        }
        let likes = &session.profile.likes;
        if self.draining || !likes.enabled || likes.mode != "clock" {
            bail!("clock likes unavailable");
        }
        let cadence = Duration::from_millis(likes.interval_ms);
        let now = Instant::now();
        let claimed = session.clock_like_remaining > 0
            && session
                .last_like_grant
                .is_none_or(|last| now.saturating_duration_since(last) >= cadence);
        if claimed {
            session.last_like_grant = Some(now);
            session.clock_like_remaining -= 1;
            session.clock_like_attempted = true;
            if session.clock_like_remaining == 0 {
                if let Some(next) = session.clock_like_queued.take() {
                    session.clock_like_remaining = next;
                    session.clock_like_attempted = false;
                }
            }
        }
        Ok(json!({"claimed":claimed,"batch_count":1}))
    }
}
