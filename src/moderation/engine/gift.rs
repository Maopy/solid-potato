use super::{
    Audit, Engine, GiftBatch, GiftItem, Group, Room, SILENCE, Window, log,
};
use crate::moderation::events::*;
use anyhow::Result;

impl Engine {
    pub(super) fn observe_gift(
        &mut self,
        now: u64,
        e: &CoreEvent,
        g: &Gift,
        user: &str,
        nickname: &str,
        room: &mut Room,
        out: &mut Vec<Audit>,
    ) -> Result<()> {
        if g.recipient_user_id != e.scope.recipient_user_id {
            log(
                out,
                now,
                &e.scope,
                "suppressed",
                "wrong_gift_recipient",
                Some(&e.event_id),
                None,
            );
            return Ok(());
        }
        if g.combo_end && g.quantity_mode != QuantityMode::Cumulative {
            log(
                out,
                now,
                &e.scope,
                "suppressed",
                "combo_end_without_increment",
                Some(&e.event_id),
                None,
            );
            return Ok(());
        }
        if g.quantity_mode != QuantityMode::Cumulative {
            let Some(native) = &e.native_event_id else {
                log(
                    out,
                    now,
                    &e.scope,
                    "suppressed",
                    "missing_native_gift_id",
                    Some(&e.event_id),
                    None,
                );
                return Ok(());
            };
            let native_key = (user.to_owned(), g.gift_id.clone(), native.clone());
            if room.native_ids.contains_key(&native_key) {
                log(
                    out,
                    now,
                    &e.scope,
                    "suppressed",
                    "duplicate_native_gift",
                    Some(&e.event_id),
                    None,
                );
                return Ok(());
            }
            if room.dedupe.len() + room.native_ids.len() >= self.config.max_dedupe_entries {
                self.pause(now, &e.scope, room, "dedupe_capacity_gap", out);
                return Ok(());
            }
            room.native_ids.insert(native_key, now);
        }
        let key = (user.to_owned(), g.gift_id.clone(), g.combo_id.clone());
        if room
            .groups
            .get(&key)
            .is_some_and(|group| group.mode != g.quantity_mode)
        {
            self.pause(now, &e.scope, room, "mixed_quantity_semantics", out);
            return Ok(());
        }
        if room.groups.len() >= 10_000 && !room.groups.contains_key(&key) {
            self.pause(now, &e.scope, room, "gift_group_capacity_gap", out);
            return Ok(());
        }
        let group = room.groups.entry(key).or_insert(Group {
            mode: g.quantity_mode,
            count: 0,
            seen_at: now,
        });
        group.seen_at = now;
        let delta = match g.quantity_mode {
            QuantityMode::Cumulative => {
                let current = g.quantity.expect("validated count");
                let delta = current.saturating_sub(group.count);
                group.count = group.count.max(current);
                if delta == 0 {
                    log(
                        out,
                        now,
                        &e.scope,
                        "suppressed",
                        "no_new_gift",
                        Some(&e.event_id),
                        None,
                    );
                    return Ok(());
                }
                Some(delta)
            }
            QuantityMode::Incremental => g.quantity,
            QuantityMode::Unknown => None,
        };
        if !room.batches.contains_key(user) && room.batches.len() >= self.config.max_active_users {
            self.pause(now, &e.scope, room, "active_user_capacity_gap", out);
            return Ok(());
        }
        if let Some(window) = room.batches.get(user) {
            if window.batch.event_ids.len() >= 1_000
                || window.batch.items.len() >= self.config.max_gift_items
                    && !window.batch.items.iter().any(|i| i.gift_id == g.gift_id)
            {
                self.pause(now, &e.scope, room, "gift_window_capacity_gap", out);
                return Ok(());
            }
        }
        self.cancel_welcomes(now, &e.scope, user, room, out)?;
        if !room.batches.contains_key(user) {
            self.batch_seq += 1;
            room.batches.insert(
                user.into(),
                Window {
                    batch: GiftBatch {
                        batch_id: format!("batch-{}", self.batch_seq),
                        revision: 0,
                        user_id: user.into(),
                        nickname: nickname.into(),
                        recipient_user_id: g.recipient_user_id.clone(),
                        last_gift_at: now,
                        due_at: now + SILENCE,
                        items: Vec::new(),
                        event_ids: Vec::new(),
                    },
                    planned: None,
                },
            );
        }
        let window = room.batches.get_mut(user).expect("inserted batch");
        if let Some(action_id) = window.planned.take() {
            if let Some(action) = room.pending.remove(&action_id) {
                log(
                    out,
                    now,
                    &e.scope,
                    "cancelled",
                    "new_gift",
                    None,
                    Some(action),
                );
            }
        }
        if let Some(item) = window
            .batch
            .items
            .iter_mut()
            .find(|i| i.gift_id == g.gift_id)
        {
            item.unit_value = item
                .unit_value
                .max(crate::moderation::gift_text::valid_unit_value(g.unit_value));
            item.quantity = match (item.quantity, delta) {
                (Some(a), Some(b)) => match a.checked_add(b) {
                    Some(n) => Some(n),
                    None => {
                        self.pause(now, &e.scope, room, "gift_count_overflow", out);
                        return Ok(());
                    }
                },
                _ => None,
            };
        } else {
            window.batch.items.push(GiftItem {
                unit_value: crate::moderation::gift_text::valid_unit_value(g.unit_value),
                gift_id: g.gift_id.clone(),
                name: clean_text(&g.name, 128),
                quantity: delta,
            });
        }
        window.batch.revision += 1;
        window.batch.nickname = nickname.into();
        window.batch.last_gift_at = now;
        window.batch.due_at = now + SILENCE;
        window.batch.event_ids.push(e.event_id.clone());
        log(
            out,
            now,
            &e.scope,
            "accepted",
            "new_gift",
            Some(&e.event_id),
            None,
        );
        Ok(())
    }

    pub(super) fn gift_text(&self, batch: &GiftBatch) -> Result<String> {
        // At most 100 gift items: their u64 quantities fit exactly in u128.
        let mut names: Vec<(String, Option<u128>)> = Vec::new();
        for item in &batch.items {
            if let Some((_, count)) = names.iter_mut().find(|(name, _)| name == &item.name) {
                *count = match (*count, item.quantity) {
                    (Some(a), Some(b)) => Some(a + u128::from(b)),
                    _ => None,
                };
            } else {
                names.push((item.name.clone(), item.quantity.map(u128::from)));
            }
        }
        let total_value = batch
            .items
            .iter()
            .filter_map(|i| {
                crate::moderation::gift_text::valid_unit_value(i.unit_value)
                    .map(|v| v.saturating_mul(i.quantity.unwrap_or(1).max(1)))
            })
            .reduce(u64::saturating_add);
        let nickname = clean_text(
            &batch.nickname,
            if self.config.gift_show_quantity {
                80
            } else {
                12
            },
        );
        if names.iter().map(|(n, _)| n.chars().count()).sum::<usize>() > 30 {
            return self.gift_text.render_for(
                &batch.user_id,
                nickname,
                String::new(),
                true,
                total_value,
            );
        }
        let list = names
            .into_iter()
            .map(
                |(n, count)| match count.filter(|_| self.config.gift_show_quantity) {
                    Some(count) => format!("{n}×{count}"),
                    None => n,
                },
            )
            .collect::<Vec<_>>()
            .join("、");
        self.gift_text
            .render_for(&batch.user_id, nickname, list, false, total_value)
    }

}
