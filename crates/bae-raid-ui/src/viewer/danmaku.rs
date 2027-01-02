//! Dual danmaku overlays: global scrolling lanes and comp rising bubbles.
//! Items without an anchor remain 100% click-through; anchored `@` items show a
//! crisp vector pin icon and accept clicks to jump straight to their anchor.

use std::time::Duration;

use bae_model::PrimPath;
use bae_raid::DanmakuChannel;
use bae_ui::{PanelContext, tr};
use egui::{Color32, Pos2, Rect, Sense, Shape, Stroke, pos2, vec2};

use crate::common::PIN_COLOR;
use crate::resource::RaidUi;
use crate::viewer::RepaintNeed;
use crate::viewer::style::{danmaku_opacity, danmaku_scale, smoothstep};

const MAX_COMP_BUBBLES: usize = 5;
const COMP_BUBBLE_FADE_IN_MS: f32 = 220.0;
const COMP_BUBBLE_FADE_OUT_MS: f32 = 1_800.0;
const GLOBAL_DANMAKU_LANES: usize = 4;
const GLOBAL_DANMAKU_LANE_H: f32 = 24.0;

pub(super) struct DanmakuResult {
    pub anchor_hits: Vec<Rect>,
    pub repaint: RepaintNeed,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_global_danmaku(
    ui: &egui::Ui,
    cx: &mut PanelContext<'_>,
    raid: &RaidUi,
    prefs: &bae_raid::RaidPrefs,
    area: Rect,
    top_base: f32,
    now: i64,
    locked: bool,
) -> DanmakuResult {
    let items = raid.read_state(|s| {
        s.active_danmaku(DanmakuChannel::Global, None, None, now)
            .into_iter()
            .map(|d| {
                (
                    d.id.clone(),
                    d.sender_name.clone(),
                    d.color,
                    d.text.clone(),
                    d.anchor.clone(),
                    d.created_ms,
                    d.duration_ms,
                    d.lane,
                )
            })
            .collect::<Vec<_>>()
    });
    if items.is_empty() {
        return DanmakuResult {
            anchor_hits: Vec::new(),
            repaint: RepaintNeed::None,
        };
    }

    let dm_s = danmaku_scale(prefs);
    let dm_a = danmaku_opacity(prefs);
    let lane_h = GLOBAL_DANMAKU_LANE_H * dm_s;
    let painter = ui.painter().with_clip_rect(area);
    let font = egui::FontId::proportional(14.0 * dm_s);
    let text_color = Color32::from_rgba_unmultiplied(255, 255, 255, (255.0 * dm_a).round() as u8);
    let shadow = Color32::from_rgba_unmultiplied(0, 0, 0, (210.0 * dm_a).round() as u8);
    let dot_r = 3.5 * dm_s;
    let dot_a = (255.0 * dm_a).round() as u8;
    let mut anchor_hits = Vec::new();

    for (id, sender, rgb, text, anchor, created_ms, duration_ms, lane) in items {
        let dur = duration_ms.max(1) as f32;
        let t = (now.saturating_sub(created_ms).max(0) as f32 / dur).clamp(0.0, 1.0);
        let y = top_base + (lane % GLOBAL_DANMAKU_LANES) as f32 * lane_h;
        if y + lane_h > area.bottom() - 36.0 {
            continue;
        }
        let line = format!("{sender}: {text}");
        let galley = painter.layout_no_wrap(line, font.clone(), text_color);
        let pin_extra = if anchor.is_some() { 14.0 * dm_s } else { 0.0 };
        let total_w = galley.size().x + 14.0 * dm_s + pin_extra;
        let x = (area.right() + 12.0) - t * (area.width() + total_w + 24.0);
        let dot_center = pos2(x + 4.0 * dm_s, y + galley.size().y * 0.5);
        let pill_rect = Rect::from_min_size(
            pos2(x - 3.0 * dm_s, y - 2.0 * dm_s),
            vec2(total_w + 6.0 * dm_s, galley.size().y + 4.0 * dm_s),
        );
        if pill_rect.right() < area.left() || pill_rect.left() > area.right() {
            continue;
        }

        let hovered = if !locked && let Some(ref a) = anchor {
            let clipped_hit = pill_rect.intersect(area);
            if clipped_hit.is_positive() {
                anchor_hits.push(clipped_hit);
                let resp = ui
                    .interact(
                        clipped_hit,
                        ui.id().with(("raid_gdm_anchor", id.as_str())),
                        Sense::click(),
                    )
                    .on_hover_text(tr("Click to jump"));
                if resp.clicked() {
                    let inv = a.to_goto_invocation();
                    cx.invoke_with(&inv.id, inv.params);
                }
                resp.hovered()
            } else {
                false
            }
        } else {
            false
        };

        if anchor.is_some() {
            let bg_a = if hovered { 180 } else { 110 };
            let bd_a = if hovered { 220 } else { 130 };
            painter.rect_filled(
                pill_rect,
                pill_rect.height() * 0.5,
                Color32::from_rgba_unmultiplied(20, 22, 28, bg_a),
            );
            painter.rect_stroke(
                pill_rect,
                pill_rect.height() * 0.5,
                Stroke::new(
                    1.0,
                    Color32::from_rgba_unmultiplied(
                        PIN_COLOR.r(),
                        PIN_COLOR.g(),
                        PIN_COLOR.b(),
                        bd_a,
                    ),
                ),
                egui::StrokeKind::Inside,
            );
        }

        painter.circle_filled(dot_center + vec2(1.0, 1.0), dot_r, shadow);
        painter.circle_filled(
            dot_center,
            dot_r,
            Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], dot_a),
        );
        let mut text_x = x + 12.0 * dm_s;
        if anchor.is_some() {
            paint_map_pin_icon(
                &painter,
                pos2(text_x + 4.5 * dm_s, dot_center.y),
                5.0 * dm_s,
                Color32::from_rgba_unmultiplied(PIN_COLOR.r(), PIN_COLOR.g(), PIN_COLOR.b(), dot_a),
            );
            text_x += pin_extra;
        }
        let text_pos = pos2(text_x, y);
        let mut shadow_shape =
            egui::epaint::TextShape::new(text_pos + vec2(1.0, 1.0), galley.clone(), shadow);
        shadow_shape.override_text_color = Some(shadow);
        painter.add(shadow_shape);
        painter.galley(text_pos, galley, text_color);
    }
    DanmakuResult {
        anchor_hits,
        repaint: RepaintNeed::Immediate,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_comp_danmaku(
    ui: &egui::Ui,
    cx: &mut PanelContext<'_>,
    raid: &RaidUi,
    prefs: &bae_raid::RaidPrefs,
    area: Rect,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    anchor_bottom: f32,
    now: i64,
    locked: bool,
) -> DanmakuResult {
    let items = raid.read_state(|s| {
        let mut active = s
            .active_danmaku(DanmakuChannel::Comp, Some(comp), comp_ae_id, now)
            .into_iter()
            .map(|d| {
                (
                    d.id.clone(),
                    d.sender_name.clone(),
                    d.color,
                    d.text.clone(),
                    d.anchor.clone(),
                    d.created_ms,
                    d.duration_ms,
                )
            })
            .collect::<Vec<_>>();
        if active.len() > MAX_COMP_BUBBLES {
            let start = active.len() - MAX_COMP_BUBBLES;
            active.drain(..start);
        }
        active
    });
    if items.is_empty() {
        return DanmakuResult {
            anchor_hits: Vec::new(),
            repaint: RepaintNeed::None,
        };
    }

    let dm_s = danmaku_scale(prefs);
    let dm_a = danmaku_opacity(prefs);
    let painter = ui.painter().with_clip_rect(area);
    let max_w = (area.width() - 24.0).clamp(160.0, 380.0 * dm_s.min(1.5));
    let left = area.left() + 10.0;
    let font = egui::FontId::proportional(11.5 * dm_s);
    let mut bottom = anchor_bottom;
    let mut repaint = RepaintNeed::None;
    let mut anchor_hits = Vec::new();

    for (id, sender, rgb, text, anchor, created_ms, duration_ms) in items.into_iter().rev() {
        let age = now.saturating_sub(created_ms).max(0) as f32;
        let remain = (duration_ms.max(1) as f32 - age).max(0.0);
        let fade_in = smoothstep(age / COMP_BUBBLE_FADE_IN_MS);
        let fade_out = smoothstep(remain / COMP_BUBBLE_FADE_OUT_MS);
        let fade = fade_in * fade_out * dm_a;
        let slide = (1.0 - fade_in) * 6.0 * dm_s;

        // Skip painting/interacting once virtually invisible to avoid alpha-step ghosts
        // and hover flashes during the last moment of expiry.
        if fade <= 0.01 {
            if age < COMP_BUBBLE_FADE_IN_MS {
                repaint.merge(RepaintNeed::Immediate);
            } else if remain > 0.0 {
                let wait_ms = remain.ceil().max(1.0) as u64;
                repaint.merge(RepaintNeed::After(Duration::from_millis(wait_ms)));
            }
            continue;
        }

        if age < COMP_BUBBLE_FADE_IN_MS || remain <= COMP_BUBBLE_FADE_OUT_MS {
            repaint.merge(RepaintNeed::Immediate);
        } else {
            let until_fade_out = (remain - COMP_BUBBLE_FADE_OUT_MS).ceil().max(1.0) as u64;
            repaint.merge(RepaintNeed::After(Duration::from_millis(until_fade_out)));
        }

        let fade_alpha = |base: f32| (fade * base).round().clamp(0.0, 255.0) as u8;
        let pin_extra = if anchor.is_some() { 13.0 * dm_s } else { 0.0 };
        let line = format!("{sender}: {text}");
        let galley = painter.layout(
            line,
            font.clone(),
            Color32::from_rgba_unmultiplied(245, 246, 250, fade_alpha(255.0)),
            (max_w - 22.0 * dm_s - pin_extra).max(80.0),
        );
        let box_size = galley.size() + vec2(22.0 * dm_s + pin_extra, 8.0 * dm_s);
        let rect = Rect::from_min_size(pos2(left, bottom - box_size.y + slide), box_size);
        if rect.top() < area.top() + 50.0 {
            break;
        }

        // Disable click/hover brightening once mostly faded out so dying bubbles never flash.
        let interactive = !locked && fade_out >= 0.25;
        let hovered = if interactive && let Some(ref a) = anchor {
            anchor_hits.push(rect);
            let resp = ui
                .interact(
                    rect,
                    ui.id().with(("raid_cdm_anchor", id.as_str())),
                    Sense::click(),
                )
                .on_hover_text(tr("Click to jump"));
            if resp.clicked() {
                let inv = a.to_goto_invocation();
                cx.invoke_with(&inv.id, inv.params);
            }
            resp.hovered()
        } else {
            false
        };

        let bg_a = if hovered { 236.0 } else { 214.0 };
        painter.rect_filled(
            rect,
            10.0 * dm_s.min(1.4),
            Color32::from_rgba_unmultiplied(16, 18, 24, fade_alpha(bg_a)),
        );
        let (stroke_rgb, stroke_base) = if anchor.is_some() {
            (
                (PIN_COLOR.r(), PIN_COLOR.g(), PIN_COLOR.b()),
                if hovered { 220.0 } else { 130.0 },
            )
        } else {
            ((255, 255, 255), 14.0)
        };
        let stroke_a = fade_alpha(stroke_base);
        if stroke_a > 0 {
            painter.rect_stroke(
                rect,
                10.0 * dm_s.min(1.4),
                Stroke::new(
                    1.0,
                    Color32::from_rgba_unmultiplied(
                        stroke_rgb.0,
                        stroke_rgb.1,
                        stroke_rgb.2,
                        stroke_a,
                    ),
                ),
                egui::StrokeKind::Inside,
            );
        }
        painter.circle_filled(
            pos2(rect.left() + 9.0 * dm_s, rect.top() + 11.0 * dm_s),
            3.2 * dm_s,
            Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], fade_alpha(245.0)),
        );
        let mut text_x = rect.left() + 16.0 * dm_s;
        if anchor.is_some() {
            paint_map_pin_icon(
                &painter,
                pos2(text_x + 4.0 * dm_s, rect.top() + 10.5 * dm_s),
                4.4 * dm_s,
                Color32::from_rgba_unmultiplied(
                    PIN_COLOR.r(),
                    PIN_COLOR.g(),
                    PIN_COLOR.b(),
                    fade_alpha(245.0),
                ),
            );
            text_x += pin_extra;
        }
        painter.galley(
            pos2(text_x, rect.top() + 4.0 * dm_s),
            galley,
            Color32::from_rgba_unmultiplied(245, 246, 250, fade_alpha(255.0)),
        );
        bottom = rect.top() - 4.0 * dm_s;
    }
    DanmakuResult {
        anchor_hits,
        repaint,
    }
}

/// Draw a compact vector pin icon so anchored danmaku never shows missing emoji boxes.
fn paint_map_pin_icon(painter: &egui::Painter, center: Pos2, r: f32, color: Color32) {
    let head = pos2(center.x, center.y - r * 0.25);
    let tip = pos2(center.x, center.y + r * 0.95);
    painter.add(Shape::convex_polygon(
        vec![
            pos2(head.x - r * 0.62, head.y + r * 0.15),
            pos2(head.x + r * 0.62, head.y + r * 0.15),
            tip,
        ],
        color,
        Stroke::NONE,
    ));
    painter.circle_filled(head, r * 0.66, color);
    painter.circle_filled(
        head,
        r * 0.26,
        Color32::from_rgba_unmultiplied(20, 22, 26, color.a()),
    );
}
