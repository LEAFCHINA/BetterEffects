//! Viewer annotation triggers (`Shift+Middle`), freehand lasso drawing,
//! spatial pins/regions with 3s spotlight, formatted hover preview card,
//! pin popup with smooth Completed fade-out, ping ripples, and radial wheel.

use std::f32::consts::{PI, TAU};

use bae_model::{FrameRate, PrimPath};
use bae_raid::{
    Anchor, EXTRA_PIN_NUMBER, RECORD_PIN, RECORD_REGION, RaidRecord, RecordMention, RecordState,
    Reply, WheelSlice,
};
use bae_ui::{PanelContext, tr};
use egui::{
    Align2, Color32, Key, Modifiers, PointerButton, Pos2, Rect, Sense, Shape, Stroke, Vec2, pos2,
    vec2,
};

use crate::common::{
    DANGER_ACCENT, PIN_COLOR, REGION_COLOR, SLATE_ACCENT, SPOTLIGHT_MS, anchor_matches_comp,
    display_author, format_age, ime_active_or_consume_enter, is_unresolved_state,
    record_badge_label, record_state_label, state_accent_color,
};
use crate::i18n::is_zh;
use crate::resource::{
    PinPopupState, PingWheelState, RaidUi, RaidUiAction, RegionDragState, ViewMapping,
    anchor_for_record,
};
use crate::viewer::style::{
    LOCK_ALPHA, TEXT_MUTED, TEXT_PRIMARY, alpha_mul, apply_hud_visuals, glass_popover_fill,
    hud_action_pill, hud_icon_button, hud_scale, paint_close_x, paint_hairline_h, paint_pill,
    smoothstep, tinted_fill,
};
use crate::viewer::{
    RepaintNeed, ViewerOverlayHitRects, set_archived_hint, trigger_pressed, trigger_uses_secondary,
};

const PING_VISUAL_MS: f32 = 3_500.0;
const GHOST_FRAME_WINDOW: f64 = 12.0;
const WHEEL_OUTER_R: f32 = 88.0;
const WHEEL_INNER_R: f32 = 28.0;
const REGION_DRAG_MIN_PX: f32 = 6.0;
/// Auto-fade duration when marking a pin/region Completed inside its viewport popup.
pub(super) const POPUP_COMPLETE_FADE_MS: f32 = 450.0;
const LASSO_HIT_DIST_PX: f32 = 8.0;

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_viewer_triggers(
    ui: &egui::Ui,
    cx: &PanelContext<'_>,
    raid: &RaidUi,
    prefs: &bae_raid::RaidPrefs,
    area: Rect,
    mapping: &ViewMapping,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    time_flicks: i64,
    is_archived: bool,
    active_round: u32,
    now: i64,
    prev_hits: &ViewerOverlayHitRects,
) {
    if ui.ctx().text_edit_focused() || ui.ctx().egui_wants_keyboard_input() {
        return;
    }
    let (pin_or_region, primary_hit, laptop_hit, pointer_pos) = ui.input(|i| {
        let pos = i.pointer.interact_pos().or(i.pointer.hover_pos());
        let inside = pos.is_some_and(|p| area.contains(p) && !prev_hits.contains(p));
        if !inside {
            return (false, false, false, None);
        }
        let pin_or_region = i.modifiers.shift
            && i.modifiers.alt
            && !i.modifiers.ctrl
            && !i.modifiers.command
            && i.pointer.button_pressed(PointerButton::Middle);
        let p_hit = trigger_pressed(i, prefs.ping_trigger);
        let l_hit = trigger_pressed(i, prefs.laptop_trigger);
        (pin_or_region, p_hit, l_hit, pos)
    });
    let Some(pos) = pointer_pos else {
        return;
    };
    if !pin_or_region && !primary_hit && !laptop_hit {
        return;
    }
    if pin_or_region {
        if is_archived {
            set_archived_hint(ui, cx.panel.as_str(), active_round, now);
            return;
        }
        let comp_pos = mapping.to_comp(pos);
        raid.mutate_draft(|d| {
            d.ping_wheel = None;
            d.pin_popup = None;
            d.hud_status_menu_open = false;
            d.hud_support_open = false;
            d.hud_round_menu_open = false;
            d.hud_settings_menu_open = false;
            d.hud_reminders_open = false;
            d.hud_missing_plugins_open = false;
            d.region_drag = Some(RegionDragState::start(
                comp.clone(),
                comp_ae_id,
                pos,
                comp_pos,
                time_flicks,
            ));
        });
    } else {
        let comp_pos = mapping.to_comp(pos);
        let anchor = Anchor::from_stage_paths(
            cx.stage,
            comp.clone(),
            None,
            None,
            Some(time_flicks),
            Some(comp_pos),
            None,
            None,
        );
        let via_secondary = if primary_hit {
            trigger_uses_secondary(prefs.ping_trigger)
        } else {
            trigger_uses_secondary(prefs.laptop_trigger)
        };
        raid.mutate_draft(|d| {
            d.pin_popup = None;
            d.region_drag = None;
            d.hud_status_menu_open = false;
            d.hud_support_open = false;
            d.hud_round_menu_open = false;
            d.hud_settings_menu_open = false;
            d.hud_reminders_open = false;
            d.hud_missing_plugins_open = false;
            d.ping_wheel = Some(PingWheelState {
                center: pos,
                anchor,
                via_secondary,
                at_submenu_open: false,
            });
        });
    }
}

pub(super) fn paint_active_region_drag(
    ui: &egui::Ui,
    cx: &PanelContext<'_>,
    raid: &RaidUi,
    area: Rect,
    mapping: &ViewMapping,
    comp: &PrimPath,
    scale: f32,
) -> (RepaintNeed, bool) {
    let Some(mut drag) = raid.read_draft(|d| d.region_drag.clone()) else {
        return (RepaintNeed::None, false);
    };
    if &drag.comp_path != comp {
        raid.mutate_draft(|d| d.region_drag = None);
        return (RepaintNeed::None, false);
    }
    if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        raid.mutate_draft(|d| d.region_drag = None);
        return (RepaintNeed::None, true);
    }

    let (latest_pos, middle_down, middle_released) = ui.input(|i| {
        (
            i.pointer.latest_pos().or(i.pointer.hover_pos()),
            i.pointer.button_down(PointerButton::Middle),
            i.pointer.button_released(PointerButton::Middle),
        )
    });
    if let Some(pos) = latest_pos {
        let clamped = pos.clamp(area.min, area.max);
        drag.push_point(clamped, mapping.to_comp(clamped));
    }

    let max_dist = drag.max_excursion_px();
    let painter = ui.painter().with_clip_rect(area);

    // Instant position preview: crisp crosshair + glowing dot at current cursor.
    let cursor = drag.current_screen;
    let arm = 9.0 * scale;
    let ch_color = if max_dist >= REGION_DRAG_MIN_PX {
        REGION_COLOR
    } else {
        PIN_COLOR
    };
    painter.circle_filled(cursor, 6.0 * scale, tinted_fill(ch_color, 55));
    painter.circle_filled(cursor, 2.8 * scale, ch_color);
    let ch_stroke = Stroke::new(1.2, alpha_mul(ch_color, 0.90));
    painter.line_segment(
        [
            pos2(cursor.x - arm, cursor.y),
            pos2(cursor.x - 3.5, cursor.y),
        ],
        ch_stroke,
    );
    painter.line_segment(
        [
            pos2(cursor.x + 3.5, cursor.y),
            pos2(cursor.x + arm, cursor.y),
        ],
        ch_stroke,
    );
    painter.line_segment(
        [
            pos2(cursor.x, cursor.y - arm),
            pos2(cursor.x, cursor.y - 3.5),
        ],
        ch_stroke,
    );
    painter.line_segment(
        [
            pos2(cursor.x, cursor.y + 3.5),
            pos2(cursor.x, cursor.y + arm),
        ],
        ch_stroke,
    );

    if max_dist >= REGION_DRAG_MIN_PX {
        let mut live_pts = drag.points_screen.clone();
        if live_pts
            .last()
            .is_none_or(|last| (*last - drag.current_screen).length() >= 1.0)
        {
            live_pts.push(drag.current_screen);
        }
        if live_pts.len() >= 3 {
            paint_polygon_fill(&painter, &live_pts, tinted_fill(REGION_COLOR, 28));
        }
        if live_pts.len() >= 2 {
            // Soft glowing outer halo + crisp inner freehand stroke.
            painter.add(Shape::line(
                live_pts.clone(),
                Stroke::new(5.0, tinted_fill(REGION_COLOR, 60)),
            ));
            painter.add(Shape::line(live_pts, Stroke::new(2.0, REGION_COLOR)));
        }
        // Subtle dashed auto-close preview connecting cursor back to start point.
        paint_dashed_line(
            &painter,
            drag.current_screen,
            drag.start_screen,
            Stroke::new(1.3, tinted_fill(REGION_COLOR, 175)),
            6.0,
            4.0,
        );
        painter.circle_filled(drag.start_screen, 3.2 * scale, REGION_COLOR);
    } else {
        painter.circle_stroke(drag.start_screen, 8.0, Stroke::new(1.6, PIN_COLOR));
        paint_pill(
            &painter,
            pos2(drag.start_screen.x, drag.start_screen.y - 22.0 * scale),
            tr("Drag lasso for region, click for pin"),
            [245, 194, 72],
            0.92,
            scale,
        );
    }

    if middle_released || !middle_down {
        let is_region = max_dist >= REGION_DRAG_MIN_PX;
        let (anchor_pos, rect, points) = if is_region {
            let bbox = drag.comp_rect();
            let pts = (drag.points_comp.len() >= 3).then(|| drag.points_comp.clone());
            (drag.comp_centroid(), Some(bbox), pts)
        } else {
            (drag.start_comp, None, None)
        };
        let anchor = Anchor::from_stage_paths(
            cx.stage,
            drag.comp_path,
            None,
            None,
            Some(drag.time_flicks),
            Some(anchor_pos),
            None,
            None,
        );
        raid.mutate_draft(|d| {
            d.region_drag = None;
            d.pin_popup = Some(PinPopupState::Creating {
                anchor,
                rect,
                points,
                title: String::new(),
                body: String::new(),
                mentions: Vec::new(),
            });
        });
        return (RepaintNeed::None, false);
    }

    raid.mutate_draft(|d| d.region_drag = Some(drag));
    (RepaintNeed::Immediate, false)
}

/// Show a subtle cursor crosshair and hint pill while holding `Shift+Alt` on empty canvas.
pub(super) fn paint_shift_alt_hint(
    ui: &egui::Ui,
    area: Rect,
    raid: &RaidUi,
    prev_hits: &ViewerOverlayHitRects,
    scale: f32,
) {
    if ui.ctx().text_edit_focused() || ui.ctx().egui_wants_keyboard_input() {
        return;
    }
    let idle = raid
        .read_draft(|d| d.region_drag.is_none() && d.ping_wheel.is_none() && d.pin_popup.is_none());
    if !idle {
        return;
    }
    let pointer = ui.input(|i| {
        let held =
            i.modifiers.shift && i.modifiers.alt && !i.modifiers.ctrl && !i.modifiers.command;
        if !held {
            return None;
        }
        i.pointer
            .hover_pos()
            .filter(|p| area.contains(*p) && !prev_hits.contains(*p))
    });
    let Some(cursor) = pointer else {
        return;
    };

    let painter = ui.painter().with_clip_rect(area);
    let arm = 8.0 * scale;
    painter.circle_filled(cursor, 5.5 * scale, tinted_fill(PIN_COLOR, 48));
    painter.circle_filled(cursor, 2.5 * scale, PIN_COLOR);
    let ch_stroke = Stroke::new(1.2, alpha_mul(PIN_COLOR, 0.88));
    painter.line_segment(
        [
            pos2(cursor.x - arm, cursor.y),
            pos2(cursor.x - 3.0, cursor.y),
        ],
        ch_stroke,
    );
    painter.line_segment(
        [
            pos2(cursor.x + 3.0, cursor.y),
            pos2(cursor.x + arm, cursor.y),
        ],
        ch_stroke,
    );
    painter.line_segment(
        [
            pos2(cursor.x, cursor.y - arm),
            pos2(cursor.x, cursor.y - 3.0),
        ],
        ch_stroke,
    );
    painter.line_segment(
        [
            pos2(cursor.x, cursor.y + 3.0),
            pos2(cursor.x, cursor.y + arm),
        ],
        ch_stroke,
    );

    let hint = tr("Middle click: Pin · Drag: Lasso");
    let galley = painter.layout_no_wrap(
        hint.to_owned(),
        egui::FontId::proportional(10.5 * scale),
        TEXT_PRIMARY,
    );
    let pill_size = galley.size() + vec2(14.0 * scale, 6.0 * scale);
    let min_x = (cursor.x + 14.0 * scale).clamp(
        area.left() + 6.0,
        (area.right() - pill_size.x - 6.0).max(area.left() + 6.0),
    );
    let min_y = (cursor.y + 12.0 * scale).clamp(
        area.top() + 6.0,
        (area.bottom() - pill_size.y - 6.0).max(area.top() + 6.0),
    );
    let pill_rect = Rect::from_min_size(pos2(min_x, min_y), pill_size);
    painter.rect_filled(pill_rect, pill_size.y * 0.5, glass_popover_fill());
    painter.rect_stroke(
        pill_rect,
        pill_size.y * 0.5,
        Stroke::new(1.0, tinted_fill(PIN_COLOR, 145)),
        egui::StrokeKind::Inside,
    );
    painter.galley(
        pill_rect.center() - galley.size() * 0.5,
        galley,
        TEXT_PRIMARY,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_annotations(
    ui: &egui::Ui,
    cx: &mut PanelContext<'_>,
    raid: &RaidUi,
    area: Rect,
    mapping: &ViewMapping,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    time_flicks: i64,
    fps: f64,
    viewing_round: u32,
    is_archived: bool,
    now: i64,
    scale: f32,
    opacity: f32,
    locked: bool,
    suppress_hover: bool,
) -> (Vec<Rect>, bool, RepaintNeed) {
    let alpha_f = opacity.clamp(0.20, 1.0) * if locked { LOCK_ALPHA } else { 1.0 };
    let flicks_per_frame = if fps.is_finite() && fps > 0.0 {
        FrameRate::from_fps(fps).frame_duration().flicks().max(1) as f64
    } else {
        FrameRate::FPS_24.frame_duration().flicks().max(1) as f64
    };

    let (spotlight, active_popup_id) = raid.read_draft(|d| {
        let popup_id = match &d.pin_popup {
            Some(PinPopupState::Viewing { record_id, .. }) => Some(record_id.clone()),
            _ => None,
        };
        (d.spotlight_record.clone(), popup_id)
    });
    if let Some((_, expires_ms)) = &spotlight
        && *expires_ms <= now
    {
        raid.mutate_draft(|d| d.spotlight_record = None);
    }
    let active_spotlight = spotlight.filter(|(_, exp)| *exp > now);

    struct DrawAnnotation {
        record: RaidRecord,
        num: u64,
        is_region: bool,
        pos: [f64; 2],
        region_rect: Option<[f64; 4]>,
        region_points: Option<Vec<[f32; 2]>>,
        dt_frames: f64,
        anchor: Anchor,
        spotlight_frac: Option<f32>,
    }

    let items = raid.read_state(|s| {
        s.records
            .iter()
            .filter(|r| {
                if r.kind != RECORD_PIN && r.kind != RECORD_REGION {
                    return false;
                }
                if r.state == RecordState::Archived {
                    return false;
                }
                let is_spot = active_spotlight
                    .as_ref()
                    .is_some_and(|(sid, _)| sid == &r.id);
                if is_spot {
                    return true;
                }
                r.record_round() == viewing_round && (is_archived || is_unresolved_state(r.state))
            })
            .filter_map(|r| {
                let anchor = r.anchor.as_ref()?;
                if !anchor_matches_comp(anchor, comp, comp_ae_id) {
                    return None;
                }
                let is_spot = active_spotlight
                    .as_ref()
                    .is_some_and(|(sid, _)| sid == &r.id);
                let spotlight_frac = active_spotlight
                    .as_ref()
                    .filter(|(sid, _)| sid == &r.id)
                    .map(|(_, exp)| {
                        (exp.saturating_sub(now).max(0) as f32 / SPOTLIGHT_MS as f32)
                            .clamp(0.0, 1.0)
                    });
                let is_region = r.kind == RECORD_REGION;
                let region_points = if is_region { r.region_points() } else { None };
                let region_rect = if is_region { r.region_rect() } else { None };
                let pos = anchor
                    .viewport_pos
                    .or_else(|| region_rect.map(|rr| [rr[0], rr[1]]))?;
                let num = r
                    .extra
                    .get(EXTRA_PIN_NUMBER)
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                let dt_frames = anchor
                    .time_flicks
                    .map_or(0.0, |tf| (tf - time_flicks).abs() as f64 / flicks_per_frame);
                if !is_spot && dt_frames > GHOST_FRAME_WINDOW {
                    return None;
                }
                Some(DrawAnnotation {
                    record: r.clone(),
                    num,
                    is_region,
                    pos,
                    region_rect,
                    region_points,
                    dt_frames,
                    anchor: anchor_for_record(r).unwrap_or_else(|| anchor.clone()),
                    spotlight_frac,
                })
            })
            .collect::<Vec<_>>()
    });

    let mut hit_rects = Vec::with_capacity(items.len());
    let mut opened_popup_this_frame = false;
    let mut repaint = RepaintNeed::None;
    let pointer_pos = ui.input(|i| i.pointer.hover_pos().or(i.pointer.interact_pos()));
    let painter = ui.painter().with_clip_rect(area);
    let mut hovered_card: Option<(Pos2, RaidRecord)> = None;

    for item in items {
        let exact = item.dt_frames <= 0.5 || item.spotlight_frac.is_some();
        let base_color = state_accent_color(item.record.state, item.is_region);
        let label = if item.num > 0 {
            if item.is_region {
                format!("#{}", item.num)
            } else {
                item.num.to_string()
            }
        } else {
            "!".to_owned()
        };
        let spot_pulse = item.spotlight_frac.map(|frac| {
            repaint.merge(RepaintNeed::Immediate);
            let wave = (1.0 - frac) * TAU * 2.5;
            (frac, 0.5 + 0.5 * wave.sin())
        });

        if item.is_region && (item.region_points.is_some() || item.region_rect.is_some()) {
            let screen_pts: Vec<Pos2> = if let Some(ref pts) = item.region_points {
                pts.iter()
                    .map(|p| mapping.to_screen([f64::from(p[0]), f64::from(p[1])]))
                    .collect()
            } else if let Some([x0, y0, x1, y1]) = item.region_rect {
                vec![
                    mapping.to_screen([x0, y0]),
                    mapping.to_screen([x1, y0]),
                    mapping.to_screen([x1, y1]),
                    mapping.to_screen([x0, y1]),
                ]
            } else {
                continue;
            };
            if screen_pts.len() < 3 {
                continue;
            }
            let bounds = poly_bounds(&screen_pts);
            if !area.expand(24.0).intersects(bounds) {
                continue;
            }

            if let Some((frac, pulse)) = spot_pulse {
                let glow_a = ((frac * (110.0 + 95.0 * pulse)).round() as u8).min(220);
                painter.add(Shape::closed_line(
                    screen_pts.clone(),
                    Stroke::new(
                        7.0 + 5.0 * pulse,
                        Color32::from_rgba_unmultiplied(
                            base_color.r(),
                            base_color.g(),
                            base_color.b(),
                            glow_a,
                        ),
                    ),
                ));
            }
            if exact {
                let fill_alpha = if is_archived { 14 } else { 28 };
                paint_polygon_fill(
                    &painter,
                    &screen_pts,
                    alpha_mul(tinted_fill(base_color, fill_alpha), alpha_f),
                );
                painter.add(Shape::closed_line(
                    screen_pts.clone(),
                    Stroke::new(4.0, alpha_mul(tinted_fill(base_color, 52), alpha_f)),
                ));
                painter.add(Shape::closed_line(
                    screen_pts.clone(),
                    Stroke::new(2.0, alpha_mul(base_color, alpha_f)),
                ));
            } else {
                let fade = (1.0 - (item.dt_frames / GHOST_FRAME_WINDOW) as f32).clamp(0.22, 0.72);
                let ghost = Color32::from_rgba_unmultiplied(
                    base_color.r(),
                    base_color.g(),
                    base_color.b(),
                    (fade * 200.0 * alpha_f).round() as u8,
                );
                painter.add(Shape::closed_line(
                    screen_pts.clone(),
                    Stroke::new(1.4, ghost),
                ));
            }

            let badge_anchor = screen_pts
                .iter()
                .copied()
                .min_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)))
                .unwrap_or(bounds.left_top());
            let badge_w = (label.len() as f32 * 6.5 * scale + 10.0 * scale).max(22.0 * scale);
            let badge_h = 17.0 * scale;
            let badge_rect = Rect::from_min_size(
                pos2(
                    badge_anchor.x.clamp(
                        area.left() + 2.0,
                        (area.right() - badge_w - 2.0).max(area.left() + 2.0),
                    ),
                    (badge_anchor.y - badge_h - 2.0).clamp(
                        area.top() + 2.0,
                        (area.bottom() - badge_h - 2.0).max(area.top() + 2.0),
                    ),
                ),
                vec2(badge_w, badge_h),
            );
            let base_col = alpha_mul(base_color, alpha_f);
            let outline_hovered = !locked
                && pointer_pos
                    .is_some_and(|p| point_near_closed_polyline(p, &screen_pts, LASSO_HIT_DIST_PX));
            let interior_hovered = !locked
                && pointer_pos
                    .is_some_and(|p| bounds.contains(p) && point_in_polygon(p, &screen_pts));
            let body_hovered = outline_hovered || interior_hovered;
            let mut clicked = false;
            let mut hovered = false;
            if !locked {
                hit_rects.push(badge_rect);
                let resp = ui.interact(
                    badge_rect,
                    ui.id().with(("raid_region", item.record.id.as_str())),
                    Sense::click_and_drag(),
                );
                let body_clicked = if body_hovered && let Some(pos) = pointer_pos {
                    // Block canvas selection underneath when hovering/clicking the lasso outline or interior.
                    let blocker = Rect::from_center_size(pos, vec2(18.0, 18.0));
                    hit_rects.push(blocker);
                    ui.interact(
                        blocker,
                        ui.id().with(("raid_region_body", item.record.id.as_str())),
                        Sense::click_and_drag(),
                    )
                    .clicked()
                } else {
                    false
                };
                hovered = resp.hovered() || body_hovered;
                clicked = resp.clicked() || body_clicked;
                if !clicked
                    && body_hovered
                    && ui.input(|i| i.pointer.button_clicked(PointerButton::Primary))
                {
                    clicked = true;
                }
            }
            painter.rect_filled(badge_rect, 3.0, base_col);
            painter.rect_stroke(
                badge_rect,
                3.0,
                Stroke::new(1.0, alpha_mul(Color32::from_rgb(20, 22, 26), alpha_f)),
                egui::StrokeKind::Inside,
            );
            painter.text(
                badge_rect.center(),
                Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional(10.0 * scale),
                alpha_mul(Color32::from_rgb(20, 22, 26), alpha_f),
            );
            if clicked {
                if !exact {
                    let inv = item.anchor.to_goto_invocation();
                    cx.invoke_with(&inv.id, inv.params);
                }
                raid.mutate_draft(|d| {
                    d.ping_wheel = None;
                    d.pin_popup = Some(PinPopupState::Viewing {
                        record_id: item.record.id.clone(),
                        reply_draft: String::new(),
                        reply_mentions: Vec::new(),
                        closing_since_ms: None,
                    });
                });
                opened_popup_this_frame = true;
            } else if hovered
                && !suppress_hover
                && active_popup_id.as_deref() != Some(item.record.id.as_str())
            {
                hovered_card = Some((pointer_pos.unwrap_or(badge_rect.right_top()), item.record));
            }
        } else {
            let screen = mapping.to_screen(item.pos);
            if !area.expand(14.0 * scale).contains(screen) {
                continue;
            }
            let hit = Rect::from_center_size(screen, vec2(22.0 * scale, 22.0 * scale));
            let mut clicked = false;
            let mut hovered = false;
            if !locked {
                hit_rects.push(hit);
                let resp = ui.interact(
                    hit,
                    ui.id().with(("raid_pin", item.record.id.as_str())),
                    Sense::click_and_drag(),
                );
                hovered = resp.hovered();
                clicked = resp.clicked();
            }
            if let Some((frac, pulse)) = spot_pulse {
                let ring_r = (14.0 + 16.0 * pulse) * scale;
                let ring_a = ((frac * (170.0 + 80.0 * pulse)).round() as u8).min(245);
                painter.circle_stroke(
                    screen,
                    ring_r,
                    Stroke::new(
                        3.0,
                        Color32::from_rgba_unmultiplied(
                            base_color.r(),
                            base_color.g(),
                            base_color.b(),
                            ring_a,
                        ),
                    ),
                );
            }
            if exact {
                painter.circle_filled(screen, 10.0 * scale, alpha_mul(base_color, alpha_f));
                painter.circle_stroke(
                    screen,
                    10.0 * scale,
                    Stroke::new(1.5, alpha_mul(Color32::from_rgb(24, 24, 28), alpha_f)),
                );
                painter.text(
                    screen,
                    Align2::CENTER_CENTER,
                    label,
                    egui::FontId::proportional(10.5 * scale),
                    alpha_mul(Color32::from_rgb(24, 24, 28), alpha_f),
                );
            } else {
                let fade = (1.0 - (item.dt_frames / GHOST_FRAME_WINDOW) as f32).clamp(0.25, 0.75);
                let ghost = Color32::from_rgba_unmultiplied(
                    base_color.r(),
                    base_color.g(),
                    base_color.b(),
                    (fade * 220.0 * alpha_f) as u8,
                );
                painter.circle_stroke(screen, 9.0 * scale, Stroke::new(1.8, ghost));
                painter.text(
                    screen,
                    Align2::CENTER_CENTER,
                    label,
                    egui::FontId::proportional(9.5 * scale),
                    ghost,
                );
            }
            if clicked {
                if !exact {
                    let inv = item.anchor.to_goto_invocation();
                    cx.invoke_with(&inv.id, inv.params);
                }
                raid.mutate_draft(|d| {
                    d.ping_wheel = None;
                    d.pin_popup = Some(PinPopupState::Viewing {
                        record_id: item.record.id.clone(),
                        reply_draft: String::new(),
                        reply_mentions: Vec::new(),
                        closing_since_ms: None,
                    });
                });
                opened_popup_this_frame = true;
            } else if hovered
                && !suppress_hover
                && active_popup_id.as_deref() != Some(item.record.id.as_str())
            {
                hovered_card = Some((screen + vec2(14.0 * scale, -12.0 * scale), item.record));
            }
        }
    }

    paint_pending_creation_preview(&painter, raid, mapping, comp, comp_ae_id, scale, alpha_f);

    if let Some((anchor_pos, rec)) = hovered_card {
        let local_name = raid.read_state(|s| s.local_name().to_owned());
        paint_hover_preview_card(ui, area, anchor_pos, &rec, &local_name, now, scale);
    }

    (hit_rects, opened_popup_this_frame, repaint)
}

/// Keep a translucent preview of the drawn pin or freehand lasso visible while typing its title.
fn paint_pending_creation_preview(
    painter: &egui::Painter,
    raid: &RaidUi,
    mapping: &ViewMapping,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    scale: f32,
    alpha_f: f32,
) {
    let pending = raid.read_draft(|d| match &d.pin_popup {
        Some(PinPopupState::Creating {
            anchor,
            rect,
            points,
            ..
        }) if anchor_matches_comp(anchor, comp, comp_ae_id) => {
            Some((anchor.viewport_pos, *rect, points.clone()))
        }
        _ => None,
    });
    let Some((anchor_pos, rect, points)) = pending else {
        return;
    };

    if let Some(pts) = points.filter(|p| p.len() >= 3) {
        let screen_pts: Vec<Pos2> = pts.iter().map(|p| mapping.to_screen(*p)).collect();
        paint_polygon_fill(
            painter,
            &screen_pts,
            alpha_mul(tinted_fill(REGION_COLOR, 42), alpha_f),
        );
        painter.add(Shape::closed_line(
            screen_pts,
            Stroke::new(2.0, alpha_mul(tinted_fill(REGION_COLOR, 155), alpha_f)),
        ));
        if let Some(ap) = anchor_pos {
            let center = mapping.to_screen(ap);
            painter.circle_filled(
                center,
                4.0 * scale,
                alpha_mul(tinted_fill(REGION_COLOR, 165), alpha_f),
            );
        }
    } else if let Some([x0, y0, x1, y1]) = rect {
        let screen_pts = vec![
            mapping.to_screen([x0, y0]),
            mapping.to_screen([x1, y0]),
            mapping.to_screen([x1, y1]),
            mapping.to_screen([x0, y1]),
        ];
        paint_polygon_fill(
            painter,
            &screen_pts,
            alpha_mul(tinted_fill(REGION_COLOR, 42), alpha_f),
        );
        painter.add(Shape::closed_line(
            screen_pts,
            Stroke::new(2.0, alpha_mul(tinted_fill(REGION_COLOR, 155), alpha_f)),
        ));
    } else if let Some(ap) = anchor_pos {
        let screen = mapping.to_screen(ap);
        painter.circle_stroke(
            screen,
            13.0 * scale,
            Stroke::new(1.8, alpha_mul(PIN_COLOR, 0.50 * alpha_f)),
        );
        painter.circle_filled(screen, 8.5 * scale, alpha_mul(PIN_COLOR, 0.50 * alpha_f));
        painter.circle_stroke(
            screen,
            8.5 * scale,
            Stroke::new(
                1.2,
                alpha_mul(Color32::from_rgb(24, 24, 28), 0.55 * alpha_f),
            ),
        );
    }
}

/// Shared header + metadata + title + body + mentions + replies renderer used by both
/// the hover preview card and the clicked `Viewing` popup so their top layout matches exactly.
#[allow(clippy::too_many_arguments)]
fn render_annotation_card_body(
    ui: &mut egui::Ui,
    rec: &RaidRecord,
    local_name: &str,
    rec_round: u32,
    now: i64,
    ps: f32,
    show_close: bool,
    show_all_replies: bool,
    max_replies_height: f32,
) -> bool {
    let is_region = rec.kind == RECORD_REGION;
    let state_col = state_accent_color(rec.state, is_region);
    let badge = format!("[V{rec_round} · {}]", record_badge_label(rec));
    let author = display_author(&rec.author, local_name);
    let meta = tr("Marked by {author} · {age}")
        .replace("{author}", &author)
        .replace("{age}", &format_age(now, rec.created_ms));
    let mentions = unique_mention_names(&rec.mentions());
    let mut close_clicked = false;

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(badge)
                .size(9.5 * ps)
                .strong()
                .color(state_col),
        );
        let st_text = record_state_label(rec.state);
        let sg = ui.painter().layout_no_wrap(
            st_text.to_owned(),
            egui::FontId::proportional(8.4 * ps),
            Color32::from_rgb(20, 22, 26),
        );
        let (pill_r, _) =
            ui.allocate_exact_size(sg.size() + vec2(10.0 * ps, 3.0 * ps), Sense::hover());
        ui.painter()
            .rect_filled(pill_r, pill_r.height() * 0.5, tinted_fill(state_col, 215));
        ui.painter().galley(
            pill_r.center() - sg.size() * 0.5,
            sg,
            Color32::from_rgb(20, 22, 26),
        );
        if show_close {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if hud_icon_button(
                    ui,
                    vec2(18.0 * ps, 18.0 * ps),
                    false,
                    DANGER_ACCENT,
                    tr("Cancel"),
                    |painter, rect, color| paint_close_x(painter, rect.center(), 9.0 * ps, color),
                )
                .clicked()
                {
                    close_clicked = true;
                }
            });
        }
    });
    ui.label(egui::RichText::new(meta).size(9.6 * ps).color(TEXT_MUTED));
    ui.label(
        egui::RichText::new(&rec.title)
            .size(14.0 * ps)
            .strong()
            .color(Color32::WHITE),
    );
    if !rec.body.trim().is_empty() {
        ui.label(
            egui::RichText::new(rec.body.trim())
                .size(10.3 * ps)
                .color(Color32::from_gray(220)),
        );
    }
    if !mentions.is_empty() {
        let names = mentions
            .iter()
            .map(|n| format!("@{n}"))
            .collect::<Vec<_>>()
            .join(" ");
        let line = tr("Notified: {names}").replace("{names}", &names);
        ui.label(
            egui::RichText::new(line)
                .size(9.2 * ps)
                .color(Color32::from_rgb(138, 178, 232)),
        );
    }
    if !rec.replies.is_empty() {
        ui.add_space(2.0 * ps);
        if show_all_replies {
            egui::ScrollArea::vertical()
                .id_salt(("raid_pin_replies", rec.id.as_str()))
                .max_height(max_replies_height.max(40.0))
                .show(ui, |ui| {
                    for r in &rec.replies {
                        let r_author = display_author(&r.author, local_name);
                        ui.label(
                            egui::RichText::new(format!("{r_author}: {}", r.body))
                                .size(9.8 * ps)
                                .color(Color32::from_gray(204)),
                        );
                    }
                });
        } else {
            let recent_replies: &[Reply] = if rec.replies.len() > 2 {
                &rec.replies[rec.replies.len() - 2..]
            } else {
                &rec.replies
            };
            for r in recent_replies {
                let r_author = display_author(&r.author, local_name);
                ui.label(
                    egui::RichText::new(format!("{r_author}: {}", r.body))
                        .size(9.8 * ps)
                        .color(Color32::from_gray(196)),
                );
            }
        }
    }
    close_clicked
}

/// Paint a non-blocking formatted glass preview card for the hovered pin or lasso region.
fn paint_hover_preview_card(
    ui: &egui::Ui,
    area: Rect,
    anchor_pos: Pos2,
    rec: &RaidRecord,
    local_name: &str,
    now: i64,
    scale: f32,
) {
    let ps = scale.min(1.25);
    let card_w = (284.0 * ps).min((area.width() - 16.0).max(160.0));
    let min_x = (anchor_pos.x + 12.0).clamp(
        area.left() + 8.0,
        (area.right() - card_w - 8.0).max(area.left() + 8.0),
    );
    let est_h = (180.0 * ps).min((area.height() - 16.0).max(80.0));
    let min_y = anchor_pos.y.clamp(
        area.top() + 8.0,
        (area.bottom() - est_h - 8.0).max(area.top() + 8.0),
    );
    let bounds = Rect::from_min_size(pos2(min_x, min_y), vec2(card_w, est_h));
    let is_region = rec.kind == RECORD_REGION;
    let state_col = state_accent_color(rec.state, is_region);

    // Draw on a foreground overlay layer via Area(interactable=false) so it floats cleanly
    // above pins and never blocks pointer clicks to the underlying marker.
    egui::Area::new(ui.id().with("raid_annotation_hover_card"))
        .order(egui::Order::Tooltip)
        .interactable(false)
        .fixed_pos(bounds.min)
        .show(ui.ctx(), |ui| {
            ui.set_max_width(card_w);
            ui.set_clip_rect(area);
            egui::Frame::NONE
                .fill(glass_popover_fill())
                .stroke(Stroke::new(1.0, tinted_fill(state_col, 155)))
                .corner_radius(9.0 * ps)
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_min_width((card_w - 20.0).max(120.0));
                    ui.spacing_mut().item_spacing.y = 4.0 * ps;
                    let _ = render_annotation_card_body(
                        ui,
                        rec,
                        local_name,
                        rec.record_round(),
                        now,
                        ps,
                        false,
                        false,
                        0.0,
                    );
                    ui.label(
                        egui::RichText::new(tr("Click to edit or reply"))
                            .size(9.4 * ps)
                            .color(TEXT_MUTED),
                    );
                });
        });
}

fn mention_candidates(raid: &RaidUi) -> (String, Vec<(String, String)>) {
    raid.read_state(|s| {
        let local_name = s.local_name().to_owned();
        let mut out: Vec<(String, String)> = s
            .peers
            .values()
            .map(|p| (p.client_id.clone(), p.name.clone()))
            .collect();
        out.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        if out.is_empty() {
            out.push((s.local_client_id().to_owned(), local_name.clone()));
        }
        (local_name, out)
    })
}

fn unique_mention_names(mentions: &[RecordMention]) -> Vec<String> {
    let mut seen = Vec::new();
    for m in mentions {
        let key = m.client_id.as_str();
        if !seen.iter().any(|(id, _): &(String, String)| id == key) {
            seen.push((m.client_id.clone(), m.name.clone()));
        }
    }
    seen.into_iter().map(|(_, name)| name).collect()
}

fn paint_mention_picker(
    ui: &mut egui::Ui,
    candidates: &[(String, String)],
    selected: &mut Vec<(String, String)>,
    ps: f32,
) {
    if candidates.is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0 * ps, 3.0 * ps);
        ui.label(
            egui::RichText::new(tr("@Mention"))
                .size(9.6 * ps)
                .color(TEXT_MUTED),
        );
        for (cid, cname) in candidates {
            let active = selected.iter().any(|(id, _)| id == cid);
            let fg = if active {
                Color32::from_rgb(20, 22, 26)
            } else {
                Color32::from_rgb(176, 208, 250)
            };
            let bg = if active {
                SLATE_ACCENT
            } else {
                tinted_fill(SLATE_ACCENT, 30)
            };
            let btn = egui::Button::new(
                egui::RichText::new(format!("@{cname}"))
                    .size(9.4 * ps)
                    .color(fg),
            )
            .fill(bg)
            .stroke(Stroke::new(
                0.9,
                tinted_fill(SLATE_ACCENT, if active { 220 } else { 110 }),
            ))
            .corner_radius(10.0 * ps);
            if ui.add(btn).clicked() {
                if active {
                    selected.retain(|(id, _)| id != cid);
                } else {
                    selected.push((cid.clone(), cname.clone()));
                }
            }
        }
    });
}

fn apply_mentions(
    rec: &mut RaidRecord,
    candidates: &[(String, String)],
    selected: &[(String, String)],
    texts: &[&str],
    by_name: &str,
    now: i64,
) {
    let mut targets: Vec<(String, String)> = Vec::new();
    for (cid, cname) in selected {
        if !targets.iter().any(|(id, _)| id == cid) {
            targets.push((cid.clone(), cname.clone()));
        }
    }
    let lowered_texts: Vec<String> = texts.iter().map(|t| t.to_lowercase()).collect();
    for (cid, cname) in candidates {
        let trimmed = cname.trim();
        if trimmed.is_empty() {
            continue;
        }
        let needle = format!("@{}", trimmed.to_lowercase());
        if lowered_texts.iter().any(|t| t.contains(&needle))
            && !targets.iter().any(|(id, _)| id == cid)
        {
            targets.push((cid.clone(), cname.clone()));
        }
    }
    for (client_id, name) in targets {
        rec.add_mention(RecordMention {
            client_id,
            name,
            by: by_name.to_owned(),
            ts_ms: now,
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_ping_ripples(
    ui: &egui::Ui,
    raid: &RaidUi,
    area: Rect,
    mapping: &ViewMapping,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    now: i64,
    scale: f32,
) -> RepaintNeed {
    let pings = raid.read_state(|s| {
        s.active_pings
            .iter()
            .filter_map(|p| {
                let age = now.saturating_sub(p.ts_ms).max(0) as f32;
                if age > PING_VISUAL_MS || !anchor_matches_comp(&p.anchor, comp, comp_ae_id) {
                    return None;
                }
                let pos = p.anchor.viewport_pos?;
                Some((
                    p.author_name.clone(),
                    p.label.clone(),
                    p.color,
                    pos,
                    age / PING_VISUAL_MS,
                ))
            })
            .collect::<Vec<_>>()
    });
    if pings.is_empty() {
        return RepaintNeed::None;
    }

    let painter = ui.painter().with_clip_rect(area);
    for (author, label, rgb, comp_pos, t) in pings {
        let screen = mapping.to_screen(comp_pos);
        let fade = smoothstep(1.0 - t);
        if fade <= 0.01 {
            continue;
        }
        let alpha = (fade * 240.0).round() as u8;
        let ring_color = Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], alpha);
        let pill_text = if label.is_empty() {
            author
        } else {
            format!("{author}: {label}")
        };

        if area.contains(screen) {
            for phase in [0.0_f32, 0.35_f32] {
                let wave = (t + phase) % 1.0;
                let r = (8.0 + wave * 42.0) * scale;
                let wa = ((1.0 - wave) * fade * 220.0).round() as u8;
                if wa == 0 {
                    continue;
                }
                painter.circle_stroke(
                    screen,
                    r,
                    Stroke::new(
                        2.2,
                        Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], wa),
                    ),
                );
            }
            painter.circle_filled(screen, 4.5 * scale, ring_color);
            paint_pill(
                &painter,
                pos2(screen.x, screen.y - 22.0 * scale),
                &pill_text,
                rgb,
                fade,
                scale,
            );
        } else {
            let safe = area.shrink(18.0);
            if safe.is_positive() {
                let dir = (screen - safe.center()).normalized();
                let edge = clamp_ray_to_rect(safe, dir);
                let perp = vec2(-dir.y, dir.x);
                let tip = edge + dir * 6.0;
                let base_l = edge - dir * 8.0 + perp * 6.0;
                let base_r = edge - dir * 8.0 - perp * 6.0;
                painter.add(Shape::convex_polygon(
                    vec![tip, base_l, base_r],
                    ring_color,
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(20, 20, 24, alpha)),
                ));
                let pill_pos = (edge - dir * (24.0 * scale)).clamp(
                    pos2(area.left() + 48.0, area.top() + 20.0),
                    pos2(area.right() - 48.0, area.bottom() - 20.0),
                );
                paint_pill(&painter, pill_pos, &pill_text, rgb, fade, scale);
            }
        }
    }
    RepaintNeed::Immediate
}

fn clamp_ray_to_rect(rect: Rect, dir: Vec2) -> Pos2 {
    let center = rect.center();
    let tx = if dir.x.abs() > 1e-4 {
        (rect.width() * 0.5) / dir.x.abs()
    } else {
        f32::INFINITY
    };
    let ty = if dir.y.abs() > 1e-4 {
        (rect.height() * 0.5) / dir.y.abs()
    } else {
        f32::INFINITY
    };
    center + dir * tx.min(ty)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_pin_popup(
    ui: &mut egui::Ui,
    cx: &mut PanelContext<'_>,
    raid: &RaidUi,
    area: Rect,
    mapping: &ViewMapping,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    fps: f64,
    active_round: u32,
    is_archived: bool,
    now: i64,
    scale: f32,
    prev_popup_rect: Option<Rect>,
    popup_opened_this_frame: bool,
) -> (Option<Rect>, bool, RepaintNeed) {
    let ps = scale.min(1.35);
    let Some(popup) = raid.read_draft(|d| d.pin_popup.clone()) else {
        return (None, false, RepaintNeed::None);
    };
    if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        raid.mutate_draft(|d| d.pin_popup = None);
        return (None, true, RepaintNeed::None);
    }

    match popup {
        PinPopupState::Creating {
            anchor,
            rect: region_rect,
            points: region_points,
            title: orig_title,
            body: orig_body,
            mentions: orig_mentions,
        } => {
            let (local_name, candidates) = mention_candidates(raid);
            let next_num =
                raid.read_state(|s| s.next_annotation_number_for(comp, comp_ae_id, active_round));
            let mut title = orig_title.clone();
            let mut body = orig_body.clone();
            let mut mentions = orig_mentions.clone();
            let screen = anchor
                .viewport_pos
                .map_or(area.center(), |p| mapping.to_screen(p));
            let card_w = (288.0 * ps).min((area.width() - 16.0).max(180.0));
            let size = vec2(card_w, 238.0 * ps);
            let min = pos2(
                (screen.x + 12.0).clamp(
                    area.left() + 8.0,
                    (area.right() - card_w - 8.0).max(area.left() + 8.0),
                ),
                (screen.y - 16.0).clamp(
                    area.top() + 8.0,
                    (area.bottom() - size.y - 8.0).max(area.top() + 8.0),
                ),
            );
            let popup_rect = Rect::from_min_size(min, size);
            if let Some(prev) = prev_popup_rect {
                let _ = ui.interact(
                    prev,
                    ui.id().with("raid_pin_popup_create_bg"),
                    Sense::click_and_drag(),
                );
            }
            let is_region = region_rect.is_some() || region_points.is_some();
            let accent = if is_region { REGION_COLOR } else { PIN_COLOR };
            let badge = if region_points.is_some() {
                tr("Lasso #{n}").replace("{n}", &next_num.to_string())
            } else if is_region {
                tr("Region #{n}").replace("{n}", &next_num.to_string())
            } else {
                tr("Pin #{n}").replace("{n}", &next_num.to_string())
            };
            let meta = tr("Marked by {author} · {age}")
                .replace("{author}", &local_name)
                .replace("{age}", tr("just now"));
            let mut close = false;
            let mut save = false;
            let actual_rect = ui
                .scope_builder(egui::UiBuilder::new().max_rect(popup_rect), |ui| {
                    ui.set_clip_rect(area);
                    apply_hud_visuals(ui);
                    egui::Frame::NONE
                        .fill(glass_popover_fill())
                        .stroke(Stroke::new(1.0, tinted_fill(accent, 155)))
                        .corner_radius(9.0 * ps)
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_min_width((card_w - 20.0).max(160.0));
                            ui.set_max_width((card_w - 20.0).max(160.0));
                            ui.spacing_mut().item_spacing.y = 4.0 * ps;
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(format!("[V{active_round} · {badge}]"))
                                        .size(9.5 * ps)
                                        .strong()
                                        .color(accent),
                                );
                                let st_text = record_state_label(RecordState::Open);
                                let sg = ui.painter().layout_no_wrap(
                                    st_text.to_owned(),
                                    egui::FontId::proportional(8.4 * ps),
                                    Color32::from_rgb(20, 22, 26),
                                );
                                let (pill_r, _) = ui.allocate_exact_size(
                                    sg.size() + vec2(10.0 * ps, 3.0 * ps),
                                    Sense::hover(),
                                );
                                ui.painter().rect_filled(
                                    pill_r,
                                    pill_r.height() * 0.5,
                                    tinted_fill(accent, 215),
                                );
                                ui.painter().galley(
                                    pill_r.center() - sg.size() * 0.5,
                                    sg,
                                    Color32::from_rgb(20, 22, 26),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if hud_icon_button(
                                            ui,
                                            vec2(18.0 * ps, 18.0 * ps),
                                            false,
                                            DANGER_ACCENT,
                                            tr("Cancel"),
                                            |painter, rect, color| {
                                                paint_close_x(
                                                    painter,
                                                    rect.center(),
                                                    9.0 * ps,
                                                    color,
                                                )
                                            },
                                        )
                                        .clicked()
                                        {
                                            close = true;
                                        }
                                    },
                                );
                            });
                            ui.label(egui::RichText::new(meta).size(9.6 * ps).color(TEXT_MUTED));
                            let hint = if is_region {
                                tr("Region title...")
                            } else {
                                tr("Pin title...")
                            };
                            let title_resp = ui.add(
                                egui::TextEdit::singleline(&mut title)
                                    .font(egui::FontId::proportional(14.0 * ps))
                                    .text_color(Color32::WHITE)
                                    .hint_text(hint)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut body)
                                    .font(egui::FontId::proportional(10.5 * ps))
                                    .hint_text(tr("Details (optional)..."))
                                    .desired_width(f32::INFINITY),
                            );
                            paint_mention_picker(ui, &candidates, &mut mentions, ps);
                            let can_save = !title.trim().is_empty();
                            let enter_submit =
                                ime_active_or_consume_enter(ui, &title_resp, false) && can_save;
                            let save_label = if is_region {
                                tr("Add region")
                            } else {
                                tr("Add pin")
                            };
                            paint_hairline_h(ui, 0.85);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0 * ps;
                                if hud_action_pill(ui, save_label, can_save, accent, 10.2 * ps, ps)
                                    .clicked()
                                    && can_save
                                    || enter_submit
                                {
                                    save = true;
                                }
                                if hud_action_pill(
                                    ui,
                                    tr("Cancel"),
                                    false,
                                    SLATE_ACCENT,
                                    10.2 * ps,
                                    ps,
                                )
                                .clicked()
                                {
                                    close = true;
                                }
                            });
                        })
                        .response
                        .rect
                })
                .inner;

            // Auto-close empty Creating card when clicking outside; preserve non-empty drafts.
            if !save
                && !close
                && !popup_opened_this_frame
                && title.trim().is_empty()
                && body.trim().is_empty()
                && ui.input(|i| i.pointer.button_clicked(PointerButton::Primary))
                && let Some(pos) = ui.input(|i| {
                    i.pointer
                        .interact_pos()
                        .or_else(|| i.pointer.hover_pos())
                        .or_else(|| i.pointer.latest_pos())
                })
                && !actual_rect.contains(pos)
            {
                close = true;
            }
            if save {
                let next_num = raid
                    .read_state(|s| s.next_annotation_number_for(comp, comp_ae_id, active_round));
                let mut rec = if let Some(pts) = region_points.filter(|p| p.len() >= 3) {
                    let pts_f32: Vec<[f32; 2]> = pts
                        .into_iter()
                        .map(|p| [p[0] as f32, p[1] as f32])
                        .collect();
                    RaidRecord::new_freehand_region_in_round(
                        anchor,
                        &pts_f32,
                        title.trim(),
                        body.trim(),
                        &local_name,
                        next_num,
                        active_round,
                        now,
                    )
                } else if let Some(rr) = region_rect {
                    RaidRecord::new_region_in_round(
                        anchor,
                        rr,
                        title.trim(),
                        body.trim(),
                        &local_name,
                        active_round,
                        next_num,
                        now,
                    )
                } else {
                    RaidRecord::new_pin_in_round(
                        anchor,
                        title.trim(),
                        body.trim(),
                        &local_name,
                        active_round,
                        next_num,
                        now,
                    )
                };
                apply_mentions(
                    &mut rec,
                    &candidates,
                    &mentions,
                    &[title.trim(), body.trim()],
                    &local_name,
                    now,
                );
                raid.push_action(RaidUiAction::UpsertRecord(rec));
                raid.mutate_draft(|d| d.pin_popup = None);
                (None, false, RepaintNeed::None)
            } else if close {
                raid.mutate_draft(|d| d.pin_popup = None);
                (None, false, RepaintNeed::None)
            } else {
                if title != orig_title || body != orig_body || mentions != orig_mentions {
                    raid.mutate_draft(|d| {
                        d.pin_popup = Some(PinPopupState::Creating {
                            anchor,
                            rect: region_rect,
                            points: region_points,
                            title,
                            body,
                            mentions,
                        });
                    });
                }
                (Some(actual_rect), false, RepaintNeed::None)
            }
        }
        PinPopupState::Viewing {
            record_id,
            reply_draft: orig_reply,
            reply_mentions: orig_reply_mentions,
            closing_since_ms,
        } => {
            let fade_rect_id = ui
                .id()
                .with(("raid_pin_popup_fade_rect", record_id.as_str()));
            // Auto-fade-out once Completed was clicked; clear and emit zero repaints once done.
            let mut fade = 1.0_f32;
            let mut fade_repaint = RepaintNeed::None;
            if let Some(since_ms) = closing_since_ms {
                let age = now.saturating_sub(since_ms).max(0) as f32;
                let remain_frac = (1.0 - age / POPUP_COMPLETE_FADE_MS).clamp(0.0, 1.0);
                fade = smoothstep(remain_frac);
                if age >= POPUP_COMPLETE_FADE_MS || fade <= 0.01 {
                    ui.ctx().data_mut(|d| d.remove::<Rect>(fade_rect_id));
                    raid.mutate_draft(|d| d.pin_popup = None);
                    return (None, false, RepaintNeed::None);
                }
                fade_repaint = RepaintNeed::Immediate;
            }
            let fading = closing_since_ms.is_some();

            let (local_name, candidates) = mention_candidates(raid);
            let mut reply_draft = orig_reply.clone();
            let mut reply_mentions = orig_reply_mentions.clone();
            let record = raid.read_state(|s| s.records.iter().find(|r| r.id == record_id).cloned());
            let Some(record) = record else {
                ui.ctx().data_mut(|d| d.remove::<Rect>(fade_rect_id));
                raid.mutate_draft(|d| d.pin_popup = None);
                return (None, false, RepaintNeed::None);
            };
            if record.state == RecordState::Archived {
                ui.ctx().data_mut(|d| d.remove::<Rect>(fade_rect_id));
                raid.mutate_draft(|d| d.pin_popup = None);
                return (None, false, RepaintNeed::None);
            }
            if let Some(anchor) = &record.anchor
                && !anchor_matches_comp(anchor, comp, comp_ae_id)
            {
                ui.ctx().data_mut(|d| d.remove::<Rect>(fade_rect_id));
                raid.mutate_draft(|d| d.pin_popup = None);
                return (None, false, RepaintNeed::None);
            }
            let is_region = record.kind == RECORD_REGION;
            let rec_round = record.record_round();
            let rec_readonly = is_archived
                || record.state == RecordState::Archived
                || raid.read_state(|s| s.is_round_archived(comp, comp_ae_id, rec_round));
            let frozen_fade_rect = fading
                .then(|| ui.ctx().data(|d| d.get_temp::<Rect>(fade_rect_id)))
                .flatten();
            let screen = record
                .anchor
                .as_ref()
                .and_then(|a| a.viewport_pos)
                .map_or(area.center(), |p| mapping.to_screen(p));
            let card_w = frozen_fade_rect
                .map_or(288.0 * ps, |r| r.width())
                .min((area.width() - 16.0).max(180.0));
            let est_h = frozen_fade_rect
                .or(prev_popup_rect)
                .map_or(210.0 * ps, |r| r.height())
                .clamp(120.0 * ps, 340.0 * ps);
            let popup_rect = if let Some(fr) = frozen_fade_rect {
                fr
            } else {
                let min = pos2(
                    (screen.x + 14.0).clamp(
                        area.left() + 8.0,
                        (area.right() - card_w - 8.0).max(area.left() + 8.0),
                    ),
                    (screen.y - 18.0).clamp(
                        area.top() + 8.0,
                        (area.bottom() - est_h - 8.0).max(area.top() + 8.0),
                    ),
                );
                let max_h = (area.bottom() - min.y - 8.0).clamp(160.0, 340.0 * ps);
                Rect::from_min_size(min, vec2(card_w, max_h))
            };
            if !fading && let Some(prev) = prev_popup_rect {
                let _ = ui.interact(
                    prev,
                    ui.id().with("raid_pin_popup_view_bg"),
                    Sense::click_and_drag(),
                );
            }
            let accent = state_accent_color(record.state, is_region);
            let mut close = false;
            let mut send_reply = false;
            let mut next_state: Option<RecordState> = None;
            // Apply opacity once at the scope level so frame fill, stroke, hairlines,
            // and text all fade uniformly without double-multiplying alpha.
            // Keep child widgets present while fading so dialog height never collapses.
            let actual_rect = ui
                .scope_builder(egui::UiBuilder::new().max_rect(popup_rect), |ui| {
                    ui.set_clip_rect(area);
                    ui.set_opacity(fade);
                    apply_hud_visuals(ui);
                    egui::Frame::NONE
                        .fill(glass_popover_fill())
                        .stroke(Stroke::new(1.0, tinted_fill(accent, 155)))
                        .corner_radius(9.0 * ps)
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_min_width((card_w - 20.0).max(160.0));
                            ui.set_max_width((card_w - 20.0).max(160.0));
                            ui.spacing_mut().item_spacing.y = 4.0 * ps;
                            if render_annotation_card_body(
                                ui,
                                &record,
                                &local_name,
                                rec_round,
                                now,
                                ps,
                                true,
                                true,
                                68.0 * ps,
                            ) && !fading
                            {
                                close = true;
                            }
                            if let Some(anchor) = anchor_for_record(&record)
                                && ui.small_button(anchor.format_chip(cx.stage, fps)).clicked()
                                && !fading
                            {
                                let inv = anchor.to_goto_invocation();
                                cx.invoke_with(&inv.id, inv.params);
                            }
                            paint_hairline_h(ui, 0.85);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(4.0 * ps, 3.0 * ps);
                                for st in [
                                    RecordState::Open,
                                    RecordState::InProgress,
                                    RecordState::Review,
                                    RecordState::Resolved,
                                ] {
                                    let active = record.state == st;
                                    let st_col = state_accent_color(st, is_region);
                                    let (fg, bg, border) = if active {
                                        (
                                            TEXT_PRIMARY,
                                            tinted_fill(st_col, 42),
                                            Stroke::new(1.0, tinted_fill(st_col, 155)),
                                        )
                                    } else {
                                        (
                                            if rec_readonly {
                                                TEXT_MUTED
                                            } else {
                                                Color32::from_gray(196)
                                            },
                                            Color32::from_rgba_unmultiplied(255, 255, 255, 8),
                                            Stroke::new(
                                                1.0,
                                                Color32::from_rgba_unmultiplied(255, 255, 255, 16),
                                            ),
                                        )
                                    };
                                    let btn = egui::Button::new(
                                        egui::RichText::new(record_state_label(st))
                                            .size(9.5 * ps)
                                            .color(fg),
                                    )
                                    .fill(bg)
                                    .stroke(border)
                                    .corner_radius(6.0 * ps);
                                    let resp = ui.add_enabled(!rec_readonly, btn);
                                    if !fading && resp.clicked() && !active {
                                        next_state = Some(st);
                                    }
                                }
                            });
                            if let Some(last) = record.status_history().last() {
                                let by = display_author(&last.by, &local_name);
                                let line = tr("{by} -> {state} · {age}")
                                    .replace("{by}", &by)
                                    .replace("{state}", record_state_label(last.state))
                                    .replace("{age}", &format_age(now, last.ts_ms));
                                ui.label(
                                    egui::RichText::new(line)
                                        .size(9.0 * ps)
                                        .color(Color32::from_gray(165)),
                                );
                            }
                            if !rec_readonly {
                                paint_mention_picker(ui, &candidates, &mut reply_mentions, ps);
                                ui.add_space(2.0 * ps);
                                let row_w = ui.available_width().max(120.0);
                                let row_h = (22.0 * ps).max(ui.spacing().interact_size.y);
                                ui.allocate_ui_with_layout(
                                    vec2(row_w, row_h),
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0 * ps;
                                        let can_reply = !reply_draft.trim().is_empty();
                                        let clicked = hud_action_pill(
                                            ui,
                                            tr("Reply"),
                                            can_reply,
                                            accent,
                                            10.0 * ps,
                                            ps,
                                        )
                                        .clicked()
                                            && can_reply;
                                        let input_w = ui.available_width().max(60.0);
                                        let r = ui.add(
                                            egui::TextEdit::singleline(&mut reply_draft)
                                                .font(egui::FontId::proportional(10.2 * ps))
                                                .hint_text(tr("Reply..."))
                                                .desired_width(input_w),
                                        );
                                        let enter =
                                            ime_active_or_consume_enter(ui, &r, false) && can_reply;
                                        if !fading && (clicked || enter) {
                                            send_reply = true;
                                        }
                                    },
                                );
                            }
                        })
                        .response
                        .rect
                })
                .inner;

            if !fading {
                ui.ctx()
                    .data_mut(|d| d.insert_temp(fade_rect_id, actual_rect));
                if prev_popup_rect.is_none_or(|r| !crate::viewer::rects_close(r, actual_rect)) {
                    fade_repaint.merge(RepaintNeed::Immediate);
                }
            }

            // Auto-close when clicking outside the rendered Viewing card (skip on opening frame).
            if !fading
                && !popup_opened_this_frame
                && !close
                && next_state.is_none()
                && !send_reply
                && ui.input(|i| i.pointer.button_clicked(PointerButton::Primary))
                && let Some(pos) = ui.input(|i| {
                    i.pointer
                        .interact_pos()
                        .or_else(|| i.pointer.hover_pos())
                        .or_else(|| i.pointer.latest_pos())
                })
                && !actual_rect.contains(pos)
            {
                close = true;
            }

            if let Some(target_state) = next_state {
                let mut updated = record;
                updated.transition_state(target_state, &local_name, now);
                raid.push_action(RaidUiAction::UpsertRecord(updated));
                let next_closing = (target_state == RecordState::Resolved).then_some(now);
                let out_repaint = if next_closing.is_some() {
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(fade_rect_id, actual_rect));
                    RepaintNeed::Immediate
                } else {
                    RepaintNeed::None
                };
                raid.mutate_draft(|d| {
                    d.pin_popup = Some(PinPopupState::Viewing {
                        record_id,
                        reply_draft,
                        reply_mentions,
                        closing_since_ms: next_closing,
                    });
                });
                (
                    if next_closing.is_some() {
                        None
                    } else {
                        Some(actual_rect)
                    },
                    false,
                    out_repaint,
                )
            } else if send_reply {
                let mut updated = record;
                let reply_text = reply_draft.trim().to_owned();
                updated.replies.push(Reply {
                    id: format!("{now}:{}", updated.replies.len()),
                    author: local_name.clone(),
                    ts_ms: now,
                    body: reply_text.clone(),
                });
                apply_mentions(
                    &mut updated,
                    &candidates,
                    &reply_mentions,
                    &[&reply_text],
                    &local_name,
                    now,
                );
                updated.updated_ms = now;
                raid.push_action(RaidUiAction::UpsertRecord(updated));
                raid.mutate_draft(|d| {
                    d.pin_popup = Some(PinPopupState::Viewing {
                        record_id,
                        reply_draft: String::new(),
                        reply_mentions: Vec::new(),
                        closing_since_ms: None,
                    });
                });
                (Some(actual_rect), false, RepaintNeed::None)
            } else if close {
                ui.ctx().data_mut(|d| d.remove::<Rect>(fade_rect_id));
                raid.mutate_draft(|d| d.pin_popup = None);
                (None, false, RepaintNeed::None)
            } else {
                if reply_draft != orig_reply || reply_mentions != orig_reply_mentions {
                    raid.mutate_draft(|d| {
                        d.pin_popup = Some(PinPopupState::Viewing {
                            record_id,
                            reply_draft,
                            reply_mentions,
                            closing_since_ms,
                        });
                    });
                }
                (
                    if fading { None } else { Some(actual_rect) },
                    false,
                    fade_repaint,
                )
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_ping_wheel(
    ui: &egui::Ui,
    raid: &RaidUi,
    prefs: &bae_raid::RaidPrefs,
    area: Rect,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
) -> (RepaintNeed, bool) {
    let Some(wheel) = raid.read_draft(|d| d.ping_wheel.clone()) else {
        return (RepaintNeed::None, false);
    };
    if !anchor_matches_comp(&wheel.anchor, comp, comp_ae_id) || !ui.input(|i| i.focused) {
        raid.mutate_draft(|d| d.ping_wheel = None);
        return (RepaintNeed::None, false);
    }
    if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        raid.mutate_draft(|d| d.ping_wheel = None);
        return (RepaintNeed::None, true);
    }

    let count = prefs.radial_slices.len().min(bae_raid::MAX_RADIAL_SLICES);
    let slices = &prefs.radial_slices[..count];
    if slices.is_empty() {
        raid.mutate_draft(|d| d.ping_wheel = None);
        return (RepaintNeed::None, false);
    }

    let _ = ui.interact(
        area,
        ui.id().with("raid_ping_wheel_bg"),
        Sense::click_and_drag(),
    );

    let s = hud_scale(prefs);
    let outer_r = (if count >= 7 {
        WHEEL_OUTER_R + 14.0
    } else {
        WHEEL_OUTER_R
    }) * s;
    let inner_r = WHEEL_INNER_R * s;
    let label_font_px = (if count >= 7 {
        9.2
    } else if count >= 5 {
        10.0
    } else {
        11.0
    }) * s;
    let label_r_frac = if count >= 7 { 0.58 } else { 0.52 };
    let painter = ui.painter().with_clip_rect(area);
    let pointer = ui.input(|i| i.pointer.hover_pos().or(i.pointer.interact_pos()));
    let delta = pointer.map_or(Vec2::ZERO, |p| p - wheel.center);
    let dist = delta.length();
    let step = TAU / count as f32;
    let start_offset = -PI * 0.5 - step * 0.5;
    let hovered_center = dist < inner_r;

    // Gather online targets for the `@` member strip (fallback to self in solo mode).
    let members: Vec<(String, String, [u8; 3])> = raid.read_state(|st| {
        let mut out: Vec<(String, String, [u8; 3])> = st
            .peers
            .values()
            .map(|p| (p.client_id.clone(), p.name.clone(), p.color))
            .collect();
        out.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        if out.is_empty() {
            out.push((
                st.local_client_id().to_owned(),
                st.local_name().to_owned(),
                st.local_color(),
            ));
        }
        out
    });

    // Layout horizontal member strip directly above the wheel.
    let chip_font = egui::FontId::proportional(10.5 * s);
    let chip_h = (22.0 * s).max(20.0);
    let chip_gap = 5.0 * s;
    let strip_pad = 6.0 * s;
    let mut chip_sizes = Vec::with_capacity(members.len());
    let mut total_w = strip_pad * 2.0;
    for (idx, (_, name, _)) in members.iter().enumerate() {
        let g = painter.layout_no_wrap(format!("@{name}"), chip_font.clone(), TEXT_PRIMARY);
        let cw = g.size().x + 22.0 * s;
        chip_sizes.push((cw, g));
        total_w += cw;
        if idx + 1 < members.len() {
            total_w += chip_gap;
        }
    }
    let strip_h = chip_h + strip_pad * 2.0;
    let strip_bottom = (wheel.center.y - outer_r - 10.0 * s).max(area.top() + strip_h + 4.0);
    let strip_left = (wheel.center.x - total_w * 0.5).clamp(
        area.left() + 6.0,
        (area.right() - total_w - 6.0).max(area.left() + 6.0),
    );
    let strip_rect = Rect::from_min_size(
        pos2(strip_left, (strip_bottom - strip_h).max(area.top() + 4.0)),
        vec2(total_w.min((area.width() - 12.0).max(60.0)), strip_h),
    );
    let mut member_rects = Vec::with_capacity(members.len());
    let mut cx_chip = strip_rect.left() + strip_pad;
    for (cw, _) in &chip_sizes {
        member_rects.push(Rect::from_min_size(
            pos2(cx_chip, strip_rect.top() + strip_pad),
            vec2(*cw, chip_h),
        ));
        cx_chip += *cw + chip_gap;
    }

    let in_corridor_or_strip = pointer.is_some_and(|p| {
        strip_rect.expand(6.0 * s).contains(p)
            || point_in_upward_corridor(p, wheel.center, inner_r, strip_rect)
    });
    let orig_at_open = wheel.at_submenu_open;
    let at_submenu_open = hovered_center || (orig_at_open && in_corridor_or_strip);
    let hovered_member = if at_submenu_open {
        pointer.and_then(|p| member_rects.iter().position(|r| r.contains(p)))
    } else {
        None
    };

    // Suppress outer-slice selection whenever moving up through the `@` corridor or member strip.
    let suppress_slice = at_submenu_open && in_corridor_or_strip;
    let hovered_slice = if !suppress_slice && (inner_r..=outer_r + 40.0 * s).contains(&dist) {
        if count == 1 {
            Some(0)
        } else {
            let mut angle = delta.y.atan2(delta.x) - start_offset;
            while angle < 0.0 {
                angle += TAU;
            }
            Some(((angle / step).floor() as usize) % count)
        }
    } else {
        None
    };

    painter.circle_filled(
        wheel.center,
        outer_r + 4.0 * s,
        Color32::from_rgba_unmultiplied(16, 16, 20, 210),
    );
    if count == 1 {
        let slice = &slices[0];
        let active = hovered_slice == Some(0);
        let fill = Color32::from_rgba_unmultiplied(
            slice.color[0],
            slice.color[1],
            slice.color[2],
            if active { 235 } else { 160 },
        );
        painter.circle_filled(wheel.center, outer_r, fill);
        painter.circle_stroke(
            wheel.center,
            outer_r,
            Stroke::new(
                if active { 2.0 } else { 1.0 },
                Color32::from_rgb(20, 20, 24),
            ),
        );
        let label_pos = pos2(
            wheel.center.x,
            wheel.center.y - (inner_r + outer_r) * label_r_frac * 0.55,
        );
        painter.text(
            label_pos,
            Align2::CENTER_CENTER,
            slice_label(slice),
            egui::FontId::proportional(label_font_px),
            Color32::from_rgb(18, 18, 22),
        );
    } else {
        for (idx, slice) in slices.iter().enumerate() {
            let a0 = start_offset + idx as f32 * step;
            let a1 = a0 + step;
            let active = hovered_slice == Some(idx);
            let fill_a = if active { 235 } else { 150 };
            let fill = Color32::from_rgba_unmultiplied(
                slice.color[0],
                slice.color[1],
                slice.color[2],
                fill_a,
            );
            let poly = wedge_points(wheel.center, inner_r, outer_r, a0, a1, 10);
            painter.add(Shape::convex_polygon(
                poly,
                fill,
                Stroke::new(
                    if active { 2.0 } else { 1.0 },
                    Color32::from_rgb(20, 20, 24),
                ),
            ));
            let mid = a0 + step * 0.5;
            let label_r = (inner_r + outer_r) * label_r_frac;
            let label_pos = wheel.center + vec2(mid.cos(), mid.sin()) * label_r;
            painter.text(
                label_pos,
                Align2::CENTER_CENTER,
                slice_label(slice),
                egui::FontId::proportional(label_font_px),
                Color32::from_rgb(18, 18, 22),
            );
        }
    }

    // Center circle displays fixed `@` trigger; hovering pops up the online members strip above.
    let at_active = hovered_center || at_submenu_open;
    painter.circle_filled(
        wheel.center,
        inner_r - 2.0,
        if at_active {
            Color32::from_rgb(38, 52, 74)
        } else {
            Color32::from_rgb(36, 38, 44)
        },
    );
    painter.circle_stroke(
        wheel.center,
        inner_r - 2.0,
        Stroke::new(
            if at_active { 1.4 } else { 1.0 },
            if at_active {
                SLATE_ACCENT
            } else {
                Color32::from_rgba_unmultiplied(255, 255, 255, 32)
            },
        ),
    );
    painter.text(
        wheel.center,
        Align2::CENTER_CENTER,
        "@",
        egui::FontId::proportional(19.0 * s),
        if at_active {
            Color32::from_rgb(168, 210, 255)
        } else {
            Color32::from_gray(220)
        },
    );

    if at_submenu_open {
        painter.rect_filled(strip_rect, strip_h * 0.5, glass_popover_fill());
        painter.rect_stroke(
            strip_rect,
            strip_h * 0.5,
            Stroke::new(1.0, tinted_fill(SLATE_ACCENT, 165)),
            egui::StrokeKind::Inside,
        );
        for (idx, ((_, _, rgb), (_, galley))) in members.iter().zip(chip_sizes).enumerate() {
            let m_rect = member_rects[idx];
            let m_active = hovered_member == Some(idx);
            let m_col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
            painter.rect_filled(
                m_rect,
                chip_h * 0.5,
                if m_active {
                    tinted_fill(m_col, 72)
                } else {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 10)
                },
            );
            painter.rect_stroke(
                m_rect,
                chip_h * 0.5,
                Stroke::new(
                    1.0,
                    if m_active {
                        m_col
                    } else {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 22)
                    },
                ),
                egui::StrokeKind::Inside,
            );
            painter.circle_filled(
                pos2(m_rect.left() + 9.0 * s, m_rect.center().y),
                3.0 * s,
                m_col,
            );
            painter.galley(
                pos2(
                    m_rect.left() + 16.0 * s,
                    m_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                if m_active {
                    Color32::WHITE
                } else {
                    TEXT_PRIMARY
                },
            );
        }
    }
    paint_pill(
        &painter,
        pos2(wheel.center.x, wheel.center.y + outer_r + 18.0 * s),
        tr("Release on a slice · Esc cancels"),
        [180, 180, 190],
        0.95,
        s,
    );

    let (button_down, trigger_released, primary_click) = ui.input(|i| {
        let btn = if wheel.via_secondary {
            PointerButton::Secondary
        } else {
            PointerButton::Middle
        };
        (
            i.pointer.button_down(btn),
            i.pointer.button_released(btn),
            i.pointer.button_pressed(PointerButton::Primary),
        )
    });

    if trigger_released || primary_click || !button_down {
        if trigger_released || primary_click {
            if let Some(m_idx) = hovered_member {
                let (target_client_id, target_name, color) = members[m_idx].clone();
                raid.push_action(RaidUiAction::SendMentionPing {
                    target_client_id,
                    target_name,
                    color,
                    anchor: wheel.anchor,
                });
            } else if let Some(idx) = hovered_slice {
                let slice = &slices[idx];
                raid.push_action(RaidUiAction::SendPing {
                    slice_id: slice.id.clone(),
                    label: slice_label(slice).to_owned(),
                    anchor: wheel.anchor,
                });
            }
        }
        raid.mutate_draft(|d| d.ping_wheel = None);
        return (RepaintNeed::None, false);
    }
    if at_submenu_open != orig_at_open {
        raid.mutate_draft(|d| {
            d.ping_wheel = Some(PingWheelState {
                at_submenu_open,
                ..wheel
            });
        });
    }
    (RepaintNeed::Immediate, false)
}

/// Trapezoid corridor connecting the center `@` circle upward to the online member strip
/// so sweeping up to pick a member never accidentally fires the top wheel slice.
fn point_in_upward_corridor(p: Pos2, center: Pos2, inner_r: f32, strip_rect: Rect) -> bool {
    let top_y = strip_rect.bottom();
    let bot_y = center.y + inner_r * 0.2;
    if p.y < top_y || p.y > bot_y || bot_y <= top_y {
        return false;
    }
    let t = ((p.y - top_y) / (bot_y - top_y)).clamp(0.0, 1.0);
    let left_top = strip_rect.left().min(center.x - inner_r) - 6.0;
    let right_top = strip_rect.right().max(center.x + inner_r) + 6.0;
    let left_bot = center.x - inner_r;
    let right_bot = center.x + inner_r;
    let x_min = left_top + (left_bot - left_top) * t;
    let x_max = right_top + (right_bot - right_top) * t;
    p.x >= x_min && p.x <= x_max
}

fn paint_dashed_line(
    painter: &egui::Painter,
    from: Pos2,
    to: Pos2,
    stroke: Stroke,
    dash_len: f32,
    gap_len: f32,
) {
    let delta = to - from;
    let total = delta.length();
    if total <= 1.0 {
        return;
    }
    let dir = delta / total;
    let step = (dash_len + gap_len).max(2.0);
    let mut dist = 0.0_f32;
    while dist < total {
        let end = (dist + dash_len).min(total);
        painter.line_segment([from + dir * dist, from + dir * end], stroke);
        dist += step;
    }
}

fn poly_bounds(pts: &[Pos2]) -> Rect {
    let Some(first) = pts.first().copied() else {
        return Rect::NOTHING;
    };
    let mut rect = Rect::from_min_max(first, first);
    for &p in pts.iter().skip(1) {
        rect = rect.union(Rect::from_min_max(p, p));
    }
    rect
}

fn point_near_closed_polyline(p: Pos2, pts: &[Pos2], max_dist: f32) -> bool {
    if pts.len() < 2 {
        return false;
    }
    let max_d2 = max_dist * max_dist;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        let ab = b - a;
        let len2 = ab.length_sq();
        let t = if len2 > 1e-4 {
            ((p - a).dot(ab) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let proj = a + ab * t;
        if (p - proj).length_sq() <= max_d2 {
            return true;
        }
    }
    false
}

/// Even-odd ray-cast point-in-polygon test supporting concave lassos and closed loops.
fn point_in_polygon(p: Pos2, pts: &[Pos2]) -> bool {
    let n = pts.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let a = pts[i];
        let b = pts[j];
        let crosses = (a.y > p.y) != (b.y > p.y);
        if crosses {
            let x_int = (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x;
            if p.x < x_int {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

/// Fill simple (including concave) lasso polygons via ear-clipping with a soft mesh.
fn paint_polygon_fill(painter: &egui::Painter, pts: &[Pos2], color: Color32) {
    if pts.len() < 3 || color.a() == 0 {
        return;
    }
    let clean = strip_duplicate_loop_pts(pts);
    let indices = triangulate_ear_clip(&clean);
    if indices.len() < 3 {
        // Fallback for degenerate self-crossing strokes: soft thick closed stroke.
        painter.add(Shape::closed_line(
            clean,
            Stroke::new(6.0, alpha_mul(color, 0.7)),
        ));
        return;
    }
    let mut mesh = egui::Mesh::default();
    for &p in &clean {
        mesh.colored_vertex(p, color);
    }
    for tri in indices.as_chunks::<3>().0 {
        mesh.add_triangle(tri[0] as u32, tri[1] as u32, tri[2] as u32);
    }
    painter.add(Shape::mesh(mesh));
}

/// Remove consecutive near-duplicate points and a trailing seam vertex matching `pts[0]`.
fn strip_duplicate_loop_pts(pts: &[Pos2]) -> Vec<Pos2> {
    let mut clean: Vec<Pos2> = Vec::with_capacity(pts.len());
    for &p in pts {
        if clean.last().is_none_or(|prev| (*prev - p).length() > 1e-2) {
            clean.push(p);
        }
    }
    while clean.len() > 1
        && clean
            .last()
            .is_some_and(|last| (*last - clean[0]).length() <= 1e-2)
    {
        clean.pop();
    }
    clean
}

pub(super) fn triangulate_ear_clip(pts: &[Pos2]) -> Vec<usize> {
    let clean = strip_duplicate_loop_pts(pts);
    let pts = clean.as_slice();
    let n = pts.len();
    if n < 3 {
        return Vec::new();
    }
    // Signed area determines winding (positive => CCW in math coords).
    let mut area2 = 0.0_f32;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        area2 += a.x * b.y - b.x * a.y;
    }
    if area2.abs() < 1e-3 {
        return Vec::new();
    }
    let mut verts: Vec<usize> = if area2 > 0.0 {
        (0..n).collect()
    } else {
        (0..n).rev().collect()
    };
    let mut out = Vec::with_capacity((n.saturating_sub(2)) * 3);
    let mut guard = n.saturating_mul(n);
    while verts.len() > 3 && guard > 0 {
        guard -= 1;
        let len = verts.len();
        let mut clipped = false;
        for i in 0..len {
            let prev = verts[(i + len - 1) % len];
            let curr = verts[i];
            let next = verts[(i + 1) % len];
            let (a, b, c) = (pts[prev], pts[curr], pts[next]);
            if cross2(a, b, c) <= 1e-4 {
                continue;
            }
            let contains_other = verts.iter().copied().any(|idx| {
                idx != prev && idx != curr && idx != next && point_in_tri(pts[idx], a, b, c)
            });
            if contains_other {
                continue;
            }
            out.extend_from_slice(&[prev, curr, next]);
            verts.remove(i);
            clipped = true;
            break;
        }
        if !clipped {
            break;
        }
    }
    if verts.len() == 3 {
        out.extend_from_slice(&[verts[0], verts[1], verts[2]]);
    }
    out
}

fn cross2(a: Pos2, b: Pos2, c: Pos2) -> f32 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn point_in_tri(p: Pos2, a: Pos2, b: Pos2, c: Pos2) -> bool {
    let c1 = cross2(a, b, p);
    let c2 = cross2(b, c, p);
    let c3 = cross2(c, a, p);
    c1 >= -1e-4 && c2 >= -1e-4 && c3 >= -1e-4
}

fn wedge_points(center: Pos2, r_in: f32, r_out: f32, a0: f32, a1: f32, segs: usize) -> Vec<Pos2> {
    let mut pts = Vec::with_capacity((segs + 1) * 2);
    for i in 0..=segs {
        let a = a0 + (a1 - a0) * (i as f32 / segs as f32);
        pts.push(center + vec2(a.cos(), a.sin()) * r_out);
    }
    for i in (0..=segs).rev() {
        let a = a0 + (a1 - a0) * (i as f32 / segs as f32);
        pts.push(center + vec2(a.cos(), a.sin()) * r_in);
    }
    pts
}

fn slice_label(slice: &WheelSlice) -> &str {
    if is_zh() {
        &slice.label_zh
    } else {
        &slice.label_en
    }
}
