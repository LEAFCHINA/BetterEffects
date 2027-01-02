//! Timeline ruler overlay for live tactical ping laser pulses and versioned pin/region ticks.

use bae_model::{PrimPath, Time};
use bae_raid::{EXTRA_PIN_NUMBER, RECORD_PIN, RECORD_REGION, RecordState};
use bae_ui::PanelContext;
use egui::{Align2, Color32, Rect, Stroke, pos2, vec2};

use crate::common::{PIN_COLOR, REGION_COLOR, anchor_matches_comp};
use crate::resource::{RaidUi, now_ms};

const PING_VISUAL_MS: f32 = 3_500.0;

/// Paint active 3.5s ping laser pulses and persistent pin/region ticks for the
/// selected review round on the timeline ruler `strip`. No-ops cleanly when [`RaidUi`] is absent.
pub fn timeline_overlay(
    ui: &egui::Ui,
    cx: &PanelContext<'_>,
    strip: Rect,
    time_to_x: impl Fn(Time) -> f32,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
) {
    let Some(raid) = cx.resources.get::<RaidUi>() else {
        return;
    };
    let show_pins = bae_raid::current_raid_prefs().show_pins_overlay;
    let now = now_ms();

    let collab_active = raid.effective_collab_active();
    let active_round = raid.read_state(|s| s.active_round_for(comp, comp_ae_id));
    let viewing_round = raid.read_draft(|d| d.viewing_round_for(comp, comp_ae_id, active_round));

    let (is_archived, ticks, pings) = raid.read_state(|s| {
        let is_archived = s.is_round_archived(comp, comp_ae_id, viewing_round);
        let ticks = if show_pins {
            s.records
                .iter()
                .filter(|r| {
                    (r.kind == RECORD_PIN || r.kind == RECORD_REGION)
                        && r.record_round() == viewing_round
                        && (is_archived
                            || !matches!(r.state, RecordState::Resolved | RecordState::Archived))
                })
                .filter_map(|r| {
                    let anchor = r.anchor.as_ref()?;
                    if !anchor_matches_comp(anchor, comp, comp_ae_id) {
                        return None;
                    }
                    let flicks = anchor.time_flicks?;
                    let number = r
                        .extra
                        .get(EXTRA_PIN_NUMBER)
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    let is_region = r.kind == RECORD_REGION;
                    Some((flicks, number, is_region, r.state))
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        let pings = if collab_active {
            s.active_pings
                .iter()
                .filter_map(|p| {
                    let age_ms = now.saturating_sub(p.ts_ms).max(0) as f32;
                    if age_ms > PING_VISUAL_MS {
                        return None;
                    }
                    if !anchor_matches_comp(&p.anchor, comp, comp_ae_id) {
                        return None;
                    }
                    let flicks = p.anchor.time_flicks?;
                    Some((flicks, p.color, age_ms / PING_VISUAL_MS))
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        (is_archived, ticks, pings)
    });

    if ticks.is_empty() && pings.is_empty() {
        return;
    }

    let painter = ui.painter().with_clip_rect(strip);

    // Persistent spatial pin and region box ticks along the ruler strip.
    for (flicks, number, is_region, state) in &ticks {
        let x = time_to_x(Time::from_flicks(*flicks));
        if x < strip.left() - 10.0 || x > strip.right() + 10.0 {
            continue;
        }
        let base_color = if *is_region { REGION_COLOR } else { PIN_COLOR };
        let color = if is_archived || matches!(state, RecordState::Resolved | RecordState::Archived)
        {
            Color32::from_rgba_unmultiplied(base_color.r(), base_color.g(), base_color.b(), 140)
        } else {
            base_color
        };
        painter.vline(
            x,
            strip.top()..=strip.bottom(),
            Stroke::new(if *is_region { 1.6 } else { 1.2 }, color),
        );
        let badge_size = if *is_region {
            vec2(14.0, 9.0)
        } else {
            vec2(11.0, 9.0)
        };
        let badge = Rect::from_center_size(pos2(x, strip.top() + 5.0), badge_size);
        painter.rect_filled(badge, if *is_region { 1.0 } else { 2.0 }, color);
        if *number > 0 {
            painter.text(
                badge.center(),
                Align2::CENTER_CENTER,
                number.to_string(),
                egui::FontId::proportional(7.5),
                Color32::from_rgb(22, 22, 24),
            );
        }
    }

    // Active 3.5s decaying vertical ping laser pulses.
    let mut animating = false;
    for (flicks, rgb, t) in pings {
        animating = true;
        let x = time_to_x(Time::from_flicks(flicks));
        if x < strip.left() - 16.0 || x > strip.right() + 16.0 {
            continue;
        }
        let fade = (1.0 - t).clamp(0.0, 1.0);
        let alpha = (fade * 235.0) as u8;
        let glow_alpha = (fade * 95.0) as u8;
        let pulse = (t * 6.0).sin().abs() * 0.4 + 0.6;
        let color = Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], alpha);
        let glow = Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], glow_alpha);
        let half_w = 2.0 + (1.0 - fade) * 5.0 * pulse;
        let glow_rect = Rect::from_x_y_ranges((x - half_w)..=(x + half_w), strip.y_range());
        painter.rect_filled(glow_rect, 0.0, glow);
        painter.vline(x, strip.top()..=strip.bottom(), Stroke::new(2.0, color));
    }

    if animating {
        ui.ctx().request_repaint();
    }
}
