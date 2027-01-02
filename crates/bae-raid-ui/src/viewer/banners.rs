//! Top-left priority advisory banners, archived-round pill, and timed archived hint.

use std::time::Duration;

use bae_model::PrimPath;
use bae_raid::{PriorityBanner, ReadyVoteState};
use bae_ui::{PanelContext, tr};
use egui::{Color32, Rect, Sense, Stroke, pos2, vec2};

use crate::common::{AMBER_ACCENT, DANGER_ACCENT, LIVE_DOT_COLOR, SLATE_ACCENT};
use crate::resource::{RaidUi, RaidUiAction};
use crate::viewer::style::{
    LOCK_ALPHA, TEXT_PRIMARY, TOP_LEFT_MARGIN, TOP_MARGIN, TOP_RIGHT_MARGIN, alpha_mul,
    apply_hud_visuals, glass_popover_fill, hud_action_pill, hud_scale, paint_pill_left,
    tinted_fill,
};
use crate::viewer::{
    ArchivedHint, RepaintNeed, ViewerOverlayHitRects, archived_hint_id, rects_close,
};

pub(super) struct BannersResult {
    pub hit_union: Option<Rect>,
    pub visual_union: Option<Rect>,
    pub priority_banner_hit: Option<Rect>,
    pub archived_pill_hit: Option<Rect>,
    pub repaint: RepaintNeed,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_top_left_banners(
    ui: &mut egui::Ui,
    cx: &mut PanelContext<'_>,
    raid: &RaidUi,
    prefs: &bae_raid::RaidPrefs,
    area: Rect,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    follow_bar_height: f32,
    hud_bar: Option<Rect>,
    top_anchor_visual: Option<Rect>,
    active_round: u32,
    viewing_round: u32,
    is_archived: bool,
    now: i64,
    prev_hits: &ViewerOverlayHitRects,
) -> BannersResult {
    let s = hud_scale(prefs);
    let ms = s.min(1.35);
    let locked = prefs.hud_locked;
    let alpha_f = if locked { LOCK_ALPHA } else { 1.0 };
    let font_px = 11.0 * ms;
    let left = area.left() + TOP_LEFT_MARGIN;
    let (mut top, max_w) = if let Some(anchor_r) = top_anchor_visual {
        (
            anchor_r.bottom() + 6.0,
            (area.width() - 24.0).clamp(160.0, 440.0 * ms),
        )
    } else {
        let right_limit = hud_bar.map_or(area.right() - TOP_RIGHT_MARGIN, |r| r.left() - 8.0);
        if right_limit - left >= 160.0 {
            (
                area.top() + follow_bar_height + TOP_MARGIN,
                (right_limit - left).min(460.0 * ms),
            )
        } else {
            (
                hud_bar.map_or(area.top() + follow_bar_height + TOP_MARGIN, |r| {
                    r.bottom() + 6.0
                }),
                (area.width() - 24.0).max(140.0),
            )
        }
    };

    let mut hit_union: Option<Rect> = None;
    let mut visual_union: Option<Rect> = None;
    let mut priority_banner_hit: Option<Rect> = None;
    let mut archived_pill_hit: Option<Rect> = None;
    let mut repaint = RepaintNeed::None;

    if let Some(banner) = raid.read_state(|st| st.priority_banner(Some(comp), comp_ae_id))
        && !(matches!(banner, PriorityBanner::MissingPlugins { .. })
            && !prefs.show_plugin_check_banner)
    {
        let accent = match &banner {
            PriorityBanner::Summon { .. } => SLATE_ACCENT,
            PriorityBanner::ReadyCheck { .. } => LIVE_DOT_COLOR,
            PriorityBanner::MissingPlugins { .. } => DANGER_ACCENT,
            PriorityBanner::CompCaution { .. } => AMBER_ACCENT,
        };
        let banner_rect = Rect::from_min_size(pos2(left, top), vec2(max_w, 28.0 * ms));
        if banner_rect.bottom() <= area.bottom() {
            if !locked {
                let bg_rect = prev_hits.priority_banner.unwrap_or(banner_rect);
                let _ = ui.interact(
                    bg_rect,
                    ui.id().with("raid_priority_banner_bg"),
                    Sense::click_and_drag(),
                );
            }
            let actual = ui
                .scope_builder(egui::UiBuilder::new().max_rect(banner_rect), |ui| {
                    ui.set_clip_rect(area);
                    apply_hud_visuals(ui);
                    let mx = (9.0 * ms).round().clamp(6.0, 14.0) as i8;
                    let my = (4.0 * ms).round().clamp(2.0, 8.0) as i8;
                    egui::Frame::NONE
                        .fill(alpha_mul(glass_popover_fill(), alpha_f))
                        .stroke(Stroke::new(
                            1.0,
                            alpha_mul(tinted_fill(accent, 145), alpha_f),
                        ))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(mx, my))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(6.0 * ms, 4.0 * ms);
                                let (dot_r, _) = ui
                                    .allocate_exact_size(vec2(5.0 * ms, 14.0 * ms), Sense::hover());
                                ui.painter().rect_filled(
                                    Rect::from_center_size(
                                        dot_r.center(),
                                        vec2(3.5 * ms, 12.0 * ms),
                                    ),
                                    2.0,
                                    alpha_mul(accent, alpha_f),
                                );
                                paint_banner_body(
                                    ui, cx, raid, banner, accent, locked, alpha_f, font_px, ms,
                                );
                            });
                        })
                        .response
                        .rect
                })
                .inner;
            if !locked
                && prev_hits
                    .priority_banner
                    .is_none_or(|r| !rects_close(r, actual))
            {
                repaint.merge(RepaintNeed::Immediate);
            }
            if !locked {
                priority_banner_hit = Some(actual);
                hit_union = Some(actual);
            }
            visual_union = Some(actual);
            top = actual.bottom() + 6.0;
        }
    }

    if is_archived {
        let ro_rect = Rect::from_min_size(pos2(left, top), vec2(max_w, 24.0 * ms));
        if ro_rect.bottom() <= area.bottom() {
            if !locked {
                let bg_rect = prev_hits.archived_pill.unwrap_or(ro_rect);
                let _ = ui.interact(
                    bg_rect,
                    ui.id().with("raid_archived_pill_bg"),
                    Sense::click_and_drag(),
                );
            }
            let actual = ui
                .scope_builder(egui::UiBuilder::new().max_rect(ro_rect), |ui| {
                    ui.set_clip_rect(area);
                    apply_hud_visuals(ui);
                    egui::Frame::NONE
                        .fill(alpha_mul(tinted_fill(AMBER_ACCENT, 34), alpha_f))
                        .stroke(Stroke::new(
                            1.0,
                            alpha_mul(tinted_fill(AMBER_ACCENT, 150), alpha_f),
                        ))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(
                            (9.0 * ms).round().clamp(6.0, 14.0) as i8,
                            (3.0 * ms).round().clamp(2.0, 6.0) as i8,
                        ))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(
                                        tr("Read-only · V{n} archived")
                                            .replace("{n}", &viewing_round.to_string()),
                                    )
                                    .size(font_px)
                                    .color(alpha_mul(Color32::from_rgb(255, 224, 178), alpha_f)),
                                );
                                if !locked {
                                    let back = tr("Back to V{n}")
                                        .replace("{n}", &active_round.to_string());
                                    if hud_action_pill(
                                        ui,
                                        &back,
                                        true,
                                        AMBER_ACCENT,
                                        font_px - 0.5,
                                        ms,
                                    )
                                    .clicked()
                                    {
                                        raid.mutate_draft(|d| {
                                            d.set_viewing_round(comp, comp_ae_id, None);
                                        });
                                    }
                                }
                            });
                        })
                        .response
                        .rect
                })
                .inner;
            if !locked
                && prev_hits
                    .archived_pill
                    .is_none_or(|r| !rects_close(r, actual))
            {
                repaint.merge(RepaintNeed::Immediate);
            }
            if !locked {
                archived_pill_hit = Some(actual);
                hit_union = Some(hit_union.map_or(actual, |r| r.union(actual)));
            }
            visual_union = Some(visual_union.map_or(actual, |r| r.union(actual)));
            top = actual.bottom() + 6.0;
        }
    }

    let hint = ui
        .ctx()
        .data(|d| d.get_temp::<ArchivedHint>(archived_hint_id(cx.panel.as_str())));
    if let Some(hint) = hint
        && now < hint.until_ms
    {
        paint_pill_left(
            &ui.painter().with_clip_rect(area),
            pos2(left, top + 2.0),
            &hint.text,
            [240, 158, 68],
            0.95 * alpha_f,
            ms,
        );
        let remain_ms = hint.until_ms.saturating_sub(now).max(1) as u64;
        repaint.merge(RepaintNeed::After(Duration::from_millis(remain_ms)));
    }

    BannersResult {
        hit_union,
        visual_union,
        priority_banner_hit,
        archived_pill_hit,
        repaint,
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_banner_body(
    ui: &mut egui::Ui,
    cx: &mut PanelContext<'_>,
    raid: &RaidUi,
    banner: PriorityBanner,
    accent: Color32,
    locked: bool,
    alpha_f: f32,
    font_px: f32,
    ms: f32,
) {
    match banner {
        PriorityBanner::Summon {
            dismiss_key,
            summon,
        } => {
            let label = tr("Summon from {name}").replace("{name}", &summon.author_name);
            let text = if summon.message.is_empty() {
                label
            } else {
                format!("{label}: {}", summon.message)
            };
            ui.label(
                egui::RichText::new(text)
                    .color(alpha_mul(TEXT_PRIMARY, alpha_f))
                    .size(font_px),
            );
            if !locked {
                if hud_action_pill(ui, tr("Go & Follow"), true, accent, font_px - 0.5, ms).clicked()
                {
                    let mut target = summon.anchor.clone();
                    target.follow_peer = Some(summon.client_id);
                    let inv = target.to_goto_invocation();
                    cx.invoke_with(&inv.id, inv.params);
                    raid.push_action(RaidUiAction::DismissBanner { key: dismiss_key });
                } else if hud_action_pill(ui, tr("Dismiss"), false, SLATE_ACCENT, font_px - 0.5, ms)
                    .clicked()
                {
                    raid.push_action(RaidUiAction::DismissBanner { key: dismiss_key });
                }
            }
        }
        PriorityBanner::ReadyCheck { dismiss_key, check } => {
            let title = tr("Ready check from {name}").replace("{name}", &check.starter_name);
            let tally = tr("{ready} ready · {not_ready} not ready")
                .replace("{ready}", &check.ready_count().to_string())
                .replace("{not_ready}", &check.not_ready_count().to_string());
            let text = if check.prompt.is_empty() {
                format!("{title} · {tally}")
            } else {
                format!("{title}: {} · {tally}", check.prompt)
            };
            ui.label(
                egui::RichText::new(text)
                    .color(alpha_mul(TEXT_PRIMARY, alpha_f))
                    .size(font_px),
            );
            if !locked {
                if hud_action_pill(
                    ui,
                    tr("Vote ready"),
                    true,
                    LIVE_DOT_COLOR,
                    font_px - 0.5,
                    ms,
                )
                .clicked()
                {
                    raid.push_action(RaidUiAction::VoteReadyCheck {
                        check_id: check.check_id,
                        state: ReadyVoteState::Ready,
                        reason: None,
                    });
                } else if hud_action_pill(
                    ui,
                    tr("Not ready"),
                    false,
                    DANGER_ACCENT,
                    font_px - 0.5,
                    ms,
                )
                .clicked()
                {
                    raid.push_action(RaidUiAction::VoteReadyCheck {
                        check_id: check.check_id,
                        state: ReadyVoteState::NotReady,
                        reason: None,
                    });
                } else if hud_action_pill(ui, tr("Dismiss"), false, SLATE_ACCENT, font_px - 0.5, ms)
                    .clicked()
                {
                    raid.push_action(RaidUiAction::DismissBanner { key: dismiss_key });
                }
            }
        }
        PriorityBanner::MissingPlugins {
            dismiss_key,
            count,
            names,
            ..
        } => {
            let text = tr("Missing {n} required plugin(s)").replace("{n}", &count.to_string());
            let lbl = ui.label(
                egui::RichText::new(text)
                    .color(alpha_mul(TEXT_PRIMARY, alpha_f))
                    .size(font_px),
            );
            if !locked {
                lbl.on_hover_text(names.join("\n"));
                if hud_action_pill(
                    ui,
                    tr("View checklist"),
                    true,
                    DANGER_ACCENT,
                    font_px - 0.5,
                    ms,
                )
                .clicked()
                {
                    // Plugin checkup lives in the Project tab (index 0).
                    raid.set_active_tab(0);
                    raid.push_action(RaidUiAction::OpenBoardTab);
                    cx.open_panel("collaborators");
                }
                if hud_action_pill(ui, tr("Dismiss"), false, SLATE_ACCENT, font_px - 0.5, ms)
                    .clicked()
                {
                    raid.push_action(RaidUiAction::DismissBanner { key: dismiss_key });
                }
            }
        }
        PriorityBanner::CompCaution {
            dismiss_key,
            peer_name,
            status,
        } => {
            let title = tr("{name} is working on this comp").replace("{name}", &peer_name);
            let text = match status.note.as_deref().filter(|s| !s.is_empty()) {
                Some(note) => format!("{title}: {note}"),
                None => title,
            };
            ui.label(
                egui::RichText::new(text)
                    .color(alpha_mul(TEXT_PRIMARY, alpha_f))
                    .size(font_px),
            );
            if !locked
                && hud_action_pill(ui, tr("Dismiss"), false, AMBER_ACCENT, font_px - 0.5, ms)
                    .clicked()
            {
                raid.push_action(RaidUiAction::DismissBanner { key: dismiss_key });
            }
        }
    }
}
