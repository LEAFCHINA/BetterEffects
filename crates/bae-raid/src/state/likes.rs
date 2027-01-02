//! Floating-heart particle emission, combo tracking, and wire coalescing.

use bae_model::PrimPath;

use crate::wire::{EVENT_LIKE, LikePayload};

use super::RaidState;
use super::types::{
    FloatingHeart, HEART_VISUAL_MS, LIKE_COMBO_WINDOW_MS, LIKE_TTL_MS, LIKE_WIRE_COALESCE_MS,
    MAX_FLOATING_HEARTS,
};

impl RaidState {
    /// Record a local live-room like, spawn local heart particles, and batch wire sync.
    ///
    /// Returns the updated [`RaidState::local_like_combo`] count.
    pub fn emit_like(
        &mut self,
        comp_ae_id: Option<i32>,
        comp_path: Option<PrimPath>,
        now_ms: i64,
    ) -> u32 {
        self.session_likes = self.session_likes.saturating_add(1);
        let combo = if self.local_like_combo > 0
            && now_ms.saturating_sub(self.last_local_like_ms) <= LIKE_COMBO_WINDOW_MS
        {
            self.local_like_combo.saturating_add(1)
        } else {
            1
        };
        self.local_like_combo = combo;
        self.last_local_like_ms = now_ms;

        let seq = self.alloc_heart_seq();
        self.push_heart(FloatingHeart {
            id: format!("{}:heart:{seq}", self.local_client_id),
            sender_name: self.local_name.clone(),
            color: self.local_color,
            seed: mix_heart_seed(seq, now_ms, combo, 0),
            created_ms: now_ms,
            duration_ms: HEART_VISUAL_MS,
            combo,
        });
        if combo.is_multiple_of(5) {
            let bonus_seq = self.alloc_heart_seq();
            self.push_heart(FloatingHeart {
                id: format!("{}:heart:{bonus_seq}", self.local_client_id),
                sender_name: self.local_name.clone(),
                color: self.local_color,
                seed: mix_heart_seed(bonus_seq, now_ms, combo, 1),
                created_ms: now_ms,
                duration_ms: HEART_VISUAL_MS,
                combo,
            });
        }

        self.pending_like_count = self.pending_like_count.saturating_add(1);
        if let Some(path) = comp_path {
            self.pending_like_comp = Some((comp_ae_id, path));
        }
        if self.like_flush_due(now_ms) {
            self.flush_pending_likes(now_ms);
        }
        combo
    }

    pub(super) fn like_flush_due(&self, now_ms: i64) -> bool {
        self.last_like_flush_ms == i64::MIN
            || now_ms.saturating_sub(self.last_like_flush_ms) >= LIKE_WIRE_COALESCE_MS
    }

    pub(super) fn flush_pending_likes(&mut self, now_ms: i64) {
        if self.pending_like_count == 0 {
            return;
        }
        let count = std::mem::take(&mut self.pending_like_count);
        let (comp_ae_id, comp_path) = match self.pending_like_comp.take() {
            Some((ae_id, path)) => (ae_id, Some(path)),
            None => (None, None),
        };
        let payload = serde_json::to_value(LikePayload {
            count,
            comp_ae_id,
            comp_path,
        })
        .unwrap_or(serde_json::Value::Null);
        self.alloc_envelope(EVENT_LIKE, LIKE_TTL_MS, None, payload, now_ms);
        self.last_like_flush_ms = now_ms;
    }

    pub(super) fn alloc_heart_seq(&mut self) -> u64 {
        let seq = self.heart_seq;
        self.heart_seq = self.heart_seq.saturating_add(1);
        seq
    }

    pub(super) fn push_heart(&mut self, heart: FloatingHeart) {
        self.hearts.push_back(heart);
        while self.hearts.len() > MAX_FLOATING_HEARTS {
            self.hearts.pop_front();
        }
    }

    /// Return floating hearts whose visual window is active at `now_ms`.
    pub fn active_hearts(&self, now_ms: i64) -> Vec<&FloatingHeart> {
        self.hearts
            .iter()
            .filter(|h| {
                now_ms >= h.created_ms
                    && now_ms.saturating_sub(h.created_ms) <= i64::from(h.duration_ms)
            })
            .collect()
    }

    /// Return the active local like streak combo within [`LIKE_COMBO_WINDOW_MS`], else `0`.
    pub fn active_like_combo(&self, now_ms: i64) -> u32 {
        if self.local_like_combo > 0
            && now_ms.saturating_sub(self.last_local_like_ms) <= LIKE_COMBO_WINDOW_MS
        {
            self.local_like_combo
        } else {
            0
        }
    }
}

pub(super) fn mix_heart_seed(seq: u64, created_ms: i64, combo: u32, idx: u64) -> u64 {
    let mut z = seq
        ^ (created_ms as u64).rotate_left(13)
        ^ u64::from(combo).rotate_left(29)
        ^ idx.rotate_left(41)
        ^ 0x9e37_79b9_7f4a_7c15;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}
