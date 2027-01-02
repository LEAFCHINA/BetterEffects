//! Shared glass palette, layout metrics, vector icons, and reusable HUD primitives.

use bae_model::PrimPath;
use egui::{Color32, Pos2, Rect, Sense, Shape, Stroke, Vec2, pos2, vec2};

use crate::common::trim_chars;

pub(super) const TOP_BAR_CONTENT_H: f32 = 18.0;
pub(super) const BOTTOM_PILL_H: f32 = 28.0;
pub(super) const LOCK_ALPHA: f32 = 0.70;
pub(super) const TOP_RIGHT_MARGIN: f32 = 12.0;
pub(super) const TOP_LEFT_MARGIN: f32 = 12.0;
pub(super) const TOP_MARGIN: f32 = 10.0;
pub(super) const BOTTOM_RIGHT_MARGIN_X: f32 = 14.0;
pub(super) const BOTTOM_RIGHT_MARGIN_Y: f32 = 12.0;
pub(super) const BOTTOM_LEFT_AXES_INSET_X: f32 = 58.0;

pub(super) const TEXT_PRIMARY: Color32 = Color32::from_gray(242);
pub(super) const TEXT_INACTIVE: Color32 = Color32::from_gray(112);
pub(super) const TEXT_MUTED: Color32 = Color32::from_gray(156);
pub(super) const TEXT_SUBTLE: Color32 = Color32::from_gray(120);

#[inline]
pub(super) fn glass_capsule_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(16, 18, 24, 214)
}

#[inline]
pub(super) fn glass_chat_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(16, 18, 24, 218)
}

#[inline]
pub(super) fn glass_popover_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(18, 20, 26, 236)
}

#[inline]
pub(super) fn glass_border_color() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, 14)
}

#[inline]
pub(super) fn glass_chat_border_color(focused: bool) -> Color32 {
    if focused {
        Color32::from_rgba_unmultiplied(128, 168, 226, 40)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 16)
    }
}

#[inline]
pub(super) fn glass_popover_border_color() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, 18)
}

#[inline]
pub(super) fn glass_divider_color() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, 18)
}

#[inline]
pub(super) fn hover_mist() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, 14)
}

#[inline]
pub(super) fn active_mist() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, 20)
}

#[inline]
pub(super) fn inactive_pill_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, 7)
}

#[inline]
pub(super) fn inactive_pill_hover() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, 16)
}

#[inline]
pub(super) fn top_pill_margin(s: f32) -> egui::Margin {
    let mx = (10.0 * s).round().clamp(6.0, 20.0) as i8;
    let my = (4.0 * s).round().clamp(3.0, 8.0) as i8;
    egui::Margin::symmetric(mx, my)
}

#[inline]
pub(super) fn top_pill_inner_h(s: f32) -> f32 {
    (TOP_BAR_CONTENT_H * s).round().max(18.0)
}

#[inline]
pub(super) fn top_pill_height(s: f32) -> f32 {
    let margin = top_pill_margin(s);
    // Account for egui::Frame's 1px stroke on top and bottom (2 * stroke.width).
    top_pill_inner_h(s) + (margin.top as f32 + margin.bottom as f32) + 2.0
}

#[inline]
pub(super) fn bottom_pill_height(s: f32) -> f32 {
    (BOTTOM_PILL_H * s).round().max(26.0)
}

#[inline]
pub(super) fn smoothstep(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

pub(super) fn alpha_mul(color: Color32, mul: f32) -> Color32 {
    let a = ((color.a() as f32) * mul.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

pub(super) fn tinted_fill(accent: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), alpha)
}

pub(super) fn hud_scale(prefs: &bae_raid::RaidPrefs) -> f32 {
    if prefs.hud_scale.is_finite() {
        prefs.hud_scale.clamp(0.85, 2.0)
    } else {
        1.25
    }
}

pub(super) fn danmaku_scale(prefs: &bae_raid::RaidPrefs) -> f32 {
    if prefs.danmaku_scale.is_finite() {
        prefs.danmaku_scale.clamp(0.85, 2.2)
    } else {
        1.25
    }
}

pub(super) fn danmaku_opacity(prefs: &bae_raid::RaidPrefs) -> f32 {
    if prefs.danmaku_opacity.is_finite() {
        prefs.danmaku_opacity.clamp(0.25, 1.0)
    } else {
        0.90
    }
}

pub(super) fn annotation_opacity(prefs: &bae_raid::RaidPrefs) -> f32 {
    if prefs.annotation_opacity.is_finite() {
        prefs.annotation_opacity.clamp(0.20, 1.0)
    } else {
        1.0
    }
}

pub(super) fn comp_display_name(stage: &bae_model::Stage, comp: &PrimPath) -> String {
    let raw = bae_motion::query::display_name_of(stage, comp);
    let trimmed = raw.trim();
    let name = if !trimmed.is_empty() {
        trimmed
    } else {
        comp.as_str().rsplit('/').next().unwrap_or("Comp")
    };
    trim_chars(name, 14)
}

pub(super) fn apply_hud_visuals(ui: &mut egui::Ui) {
    let slate = crate::common::SLATE_ACCENT;
    let visuals = &mut ui.style_mut().visuals;
    visuals.selection.bg_fill = tinted_fill(slate, 48);
    visuals.selection.stroke = Stroke::new(1.0, tinted_fill(slate, 95));
    visuals.extreme_bg_color = Color32::from_rgba_unmultiplied(12, 14, 19, 208);
    visuals.widgets.noninteractive.bg_fill = glass_popover_fill();
    visuals.widgets.noninteractive.weak_bg_fill = Color32::TRANSPARENT;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, glass_popover_border_color());
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_MUTED);
    visuals.widgets.inactive.bg_fill = inactive_pill_fill();
    visuals.widgets.inactive.weak_bg_fill = inactive_pill_fill();
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, glass_border_color());
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, Color32::from_gray(214));
    visuals.widgets.hovered.bg_fill = inactive_pill_hover();
    visuals.widgets.hovered.weak_bg_fill = inactive_pill_hover();
    visuals.widgets.hovered.bg_stroke =
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 32));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.active.bg_fill = tinted_fill(slate, 34);
    visuals.widgets.active.weak_bg_fill = tinted_fill(slate, 34);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, tinted_fill(slate, 96));
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.slider_trailing_fill = true;
}

pub(super) fn paint_chevron_down(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let hw = size * 0.44;
    let hh = size * 0.22;
    let stroke = Stroke::new((size * 0.14).clamp(1.1, 2.0), color);
    painter.line_segment(
        [
            pos2(center.x - hw, center.y - hh),
            pos2(center.x, center.y + hh),
        ],
        stroke,
    );
    painter.line_segment(
        [
            pos2(center.x, center.y + hh),
            pos2(center.x + hw, center.y - hh),
        ],
        stroke,
    );
}

pub(super) fn paint_chevron_up(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let hw = size * 0.44;
    let hh = size * 0.22;
    let stroke = Stroke::new((size * 0.14).clamp(1.1, 2.0), color);
    painter.line_segment(
        [
            pos2(center.x - hw, center.y + hh),
            pos2(center.x, center.y - hh),
        ],
        stroke,
    );
    painter.line_segment(
        [
            pos2(center.x, center.y - hh),
            pos2(center.x + hw, center.y + hh),
        ],
        stroke,
    );
}

/// Paint a crisp notification bell icon centered at `center`.
pub(super) fn paint_bell(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let s = size.max(8.0);
    let sw = (s * 0.11).clamp(1.1, 1.7);
    let stroke = Stroke::new(sw, color);
    let crown_y = center.y - s * 0.42;
    let brim_y = center.y + s * 0.24;
    let hw = s * 0.36;
    let dome_pts = vec![
        pos2(center.x - hw * 1.12, brim_y),
        pos2(center.x - hw * 0.86, center.y + s * 0.06),
        pos2(center.x - hw * 0.72, center.y - s * 0.18),
        pos2(center.x - hw * 0.36, center.y - s * 0.34),
        pos2(center.x, crown_y + s * 0.06),
        pos2(center.x + hw * 0.36, center.y - s * 0.34),
        pos2(center.x + hw * 0.72, center.y - s * 0.18),
        pos2(center.x + hw * 0.86, center.y + s * 0.06),
        pos2(center.x + hw * 1.12, brim_y),
    ];
    painter.add(Shape::line(dome_pts, stroke));
    painter.line_segment(
        [
            pos2(center.x - hw * 1.18, brim_y),
            pos2(center.x + hw * 1.18, brim_y),
        ],
        stroke,
    );
    painter.circle_filled(pos2(center.x, crown_y), (s * 0.08).clamp(0.9, 1.5), color);
    painter.circle_filled(
        pos2(center.x, brim_y + s * 0.14),
        (s * 0.12).clamp(1.2, 2.0),
        color,
    );
}

pub(super) fn paint_eye(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let hw = size * 0.56;
    let hh = size * 0.34;
    let stroke = Stroke::new((size * 0.11).clamp(1.0, 1.6), color);
    let mut upper = Vec::with_capacity(9);
    let mut lower = Vec::with_capacity(9);
    for i in 0..=8 {
        let t = i as f32 / 8.0;
        let x = center.x - hw + t * hw * 2.0;
        let arc = (t * std::f32::consts::PI).sin() * hh;
        upper.push(pos2(x, center.y - arc));
        lower.push(pos2(x, center.y + arc));
    }
    painter.add(Shape::line(upper, stroke));
    painter.add(Shape::line(lower, stroke));
    painter.circle_filled(center, (size * 0.17).clamp(1.3, 2.6), color);
}

pub(super) fn paint_eye_off(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    paint_eye(painter, center, size, color);
    let r = size * 0.46;
    painter.line_segment(
        [
            pos2(center.x - r, center.y + r * 0.72),
            pos2(center.x + r, center.y - r * 0.72),
        ],
        Stroke::new((size * 0.12).clamp(1.1, 1.7), color),
    );
}

pub(super) fn paint_hairline_v(ui: &mut egui::Ui, height: f32, alpha: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(5.0, height), Sense::hover());
    let x = rect.center().x.round();
    let y0 = rect.center().y - height * 0.44;
    let y1 = rect.center().y + height * 0.44;
    ui.painter().line_segment(
        [pos2(x, y0), pos2(x, y1)],
        Stroke::new(1.0, alpha_mul(glass_divider_color(), alpha)),
    );
}

pub(super) fn paint_hairline_h(ui: &mut egui::Ui, alpha: f32) {
    let w = ui.available_width().max(12.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 6.0), Sense::hover());
    let y = rect.center().y.round();
    ui.painter().line_segment(
        [pos2(rect.left(), y), pos2(rect.right(), y)],
        Stroke::new(1.0, alpha_mul(glass_divider_color(), alpha)),
    );
}

pub(super) fn paint_close_x(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.38;
    let stroke = Stroke::new((size * 0.14).clamp(1.1, 1.9), color);
    painter.line_segment(
        [
            pos2(center.x - r, center.y - r),
            pos2(center.x + r, center.y + r),
        ],
        stroke,
    );
    painter.line_segment(
        [
            pos2(center.x + r, center.y - r),
            pos2(center.x - r, center.y + r),
        ],
        stroke,
    );
}

pub(super) fn paint_minus(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.42;
    let stroke = Stroke::new((size * 0.15).clamp(1.2, 2.0), color);
    painter.line_segment(
        [pos2(center.x - r, center.y), pos2(center.x + r, center.y)],
        stroke,
    );
}

pub(super) fn paint_plus(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.42;
    let stroke = Stroke::new((size * 0.15).clamp(1.2, 2.0), color);
    painter.line_segment(
        [pos2(center.x - r, center.y), pos2(center.x + r, center.y)],
        stroke,
    );
    painter.line_segment(
        [pos2(center.x, center.y - r), pos2(center.x, center.y + r)],
        stroke,
    );
}

pub(super) fn paint_padlock(
    painter: &egui::Painter,
    center: Pos2,
    size: f32,
    color: Color32,
    locked: bool,
) {
    let stroke_w = (size * 0.13).clamp(1.1, 1.9);
    let stroke = Stroke::new(stroke_w, color);
    let body_w = size * 0.72;
    let body_h = size * 0.50;
    let body = Rect::from_center_size(pos2(center.x, center.y + size * 0.18), vec2(body_w, body_h));
    painter.rect_stroke(body, size * 0.12, stroke, egui::StrokeKind::Inside);
    if locked {
        painter.rect_filled(body, size * 0.12, tinted_fill(color, 58));
    }
    painter.circle_filled(body.center(), (size * 0.08).clamp(1.0, 1.8), color);

    let arch_r = body_w * 0.28;
    let shift_x = if locked { 0.0 } else { body_w * 0.22 };
    let lift_y = if locked { 0.0 } else { size * 0.12 };
    let arch_cy = body.top() - arch_r * 0.35 - lift_y;
    let arch_cx = center.x + shift_x;
    let mut pts = Vec::with_capacity(11);
    pts.push(pos2(arch_cx - arch_r, body.top() - lift_y));
    for i in 0..=8 {
        let a = std::f32::consts::PI + (std::f32::consts::PI * i as f32 / 8.0);
        pts.push(pos2(arch_cx + a.cos() * arch_r, arch_cy + a.sin() * arch_r));
    }
    if locked {
        pts.push(pos2(arch_cx + arch_r, body.top()));
    } else {
        pts.push(pos2(arch_cx + arch_r, arch_cy + arch_r * 0.45));
    }
    painter.add(Shape::line(pts, stroke));
}

pub(super) fn hud_flat_toggle(
    ui: &mut egui::Ui,
    label: &str,
    active: bool,
    accent: Color32,
    font_px: f32,
    height: f32,
    scale: f32,
) -> egui::Response {
    let font = egui::FontId::proportional(font_px);
    let fg = if active { TEXT_PRIMARY } else { TEXT_INACTIVE };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let pad_x = 5.5 * scale;
    let w = (galley.size().x + pad_x * 2.0).max(height);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, height), Sense::click());
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, height * 0.5, hover_mist());
    }
    let text_fg = if active || resp.hovered() {
        TEXT_PRIMARY
    } else {
        TEXT_INACTIVE
    };
    let text_y = rect.center().y - galley.size().y * 0.5 - if active { 0.8 * scale } else { 0.0 };
    p.galley(
        pos2(rect.center().x - galley.size().x * 0.5, text_y),
        galley,
        text_fg,
    );
    if active {
        let bar_w = (w - pad_x * 2.0).clamp(6.0 * scale, 12.0 * scale);
        let bar_h = (2.0 * scale).clamp(1.8, 3.0);
        let bar_y = (rect.bottom() - 2.2 * scale).min(rect.bottom() - bar_h * 0.5);
        p.rect_filled(
            Rect::from_center_size(pos2(rect.center().x, bar_y), vec2(bar_w, bar_h)),
            bar_h * 0.5,
            alpha_mul(accent, 0.90),
        );
    }
    resp
}

pub(super) fn hud_flat_scope_toggle(
    ui: &mut egui::Ui,
    label: &str,
    dot_color: Color32,
    font_px: f32,
    height: f32,
    scale: f32,
) -> egui::Response {
    let font = egui::FontId::proportional(font_px);
    let fg = Color32::from_gray(228);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let pad_x = 6.0 * scale;
    let dot_space = 8.5 * scale;
    let w = galley.size().x + pad_x * 2.0 + dot_space;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, height), Sense::click());
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, height * 0.5, hover_mist());
    }
    p.circle_filled(
        pos2(rect.left() + pad_x + 2.4 * scale, rect.center().y),
        2.6 * scale,
        dot_color,
    );
    p.galley(
        pos2(
            rect.left() + pad_x + dot_space,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        if resp.hovered() { TEXT_PRIMARY } else { fg },
    );
    resp
}

pub(super) fn hud_flat_text_btn(
    ui: &mut egui::Ui,
    label: &str,
    enabled: bool,
    font_px: f32,
    height: f32,
    scale: f32,
) -> egui::Response {
    let font = egui::FontId::proportional(font_px);
    let fg = if enabled {
        Color32::from_rgb(176, 206, 246)
    } else {
        Color32::from_gray(96)
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let pad_x = 6.0 * scale;
    let w = galley.size().x + pad_x * 2.0;
    let (rect, resp) = ui.allocate_exact_size(
        vec2(w, height),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let p = ui.painter();
    if enabled && resp.hovered() {
        p.rect_filled(rect, height * 0.5, hover_mist());
    }
    p.galley(
        pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        if enabled && resp.hovered() {
            TEXT_PRIMARY
        } else {
            fg
        },
    );
    resp
}

pub(super) fn hud_action_pill(
    ui: &mut egui::Ui,
    label: &str,
    active: bool,
    accent: Color32,
    font_px: f32,
    scale: f32,
) -> egui::Response {
    let font = egui::FontId::proportional(font_px);
    let text_color = if active {
        TEXT_PRIMARY
    } else {
        Color32::from_gray(200)
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, text_color);
    let pad_x = 8.0 * scale;
    let h = (21.0 * scale).max(19.0);
    let w = galley.size().x + pad_x * 2.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let (fill, border) = if active {
        (
            tinted_fill(accent, if resp.hovered() { 44 } else { 32 }),
            Stroke::new(1.0, tinted_fill(accent, 92)),
        )
    } else {
        (
            if resp.hovered() {
                inactive_pill_hover()
            } else {
                inactive_pill_fill()
            },
            Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(
                    255,
                    255,
                    255,
                    if resp.hovered() { 24 } else { 12 },
                ),
            ),
        )
    };
    let p = ui.painter();
    p.rect_filled(rect, 6.0, fill);
    p.rect_stroke(rect, 6.0, border, egui::StrokeKind::Inside);
    p.galley(
        pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        text_color,
    );
    resp
}

pub(super) fn hud_dropdown_trigger(
    ui: &mut egui::Ui,
    label: &str,
    active: bool,
    text_color: Color32,
    font_px: f32,
    height: f32,
    scale: f32,
) -> egui::Response {
    let font = egui::FontId::proportional(font_px);
    let fg = if active { TEXT_PRIMARY } else { text_color };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let chev_w = 9.0 * scale;
    let pad_x = 4.5 * scale;
    let w = galley.size().x + chev_w + pad_x * 2.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, height), Sense::click());
    let p = ui.painter();
    if active {
        p.rect_filled(rect, height * 0.5, active_mist());
    } else if resp.hovered() {
        p.rect_filled(rect, height * 0.5, hover_mist());
    }
    let tx = rect.left() + pad_x;
    p.galley(
        pos2(tx, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    paint_chevron_down(
        p,
        pos2(rect.right() - pad_x - chev_w * 0.35, rect.center().y + 0.5),
        7.0 * scale,
        if active || resp.hovered() {
            TEXT_PRIMARY
        } else {
            TEXT_MUTED
        },
    );
    resp
}

pub(super) fn hud_icon_button(
    ui: &mut egui::Ui,
    size: Vec2,
    active: bool,
    accent: Color32,
    tooltip: &str,
    draw: impl FnOnce(&egui::Painter, Rect, Color32),
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_text(tooltip);
    let p = ui.painter();
    if active {
        p.rect_filled(rect, rect.height() * 0.5, tinted_fill(accent, 34));
    } else if resp.hovered() {
        p.rect_filled(rect, rect.height() * 0.5, hover_mist());
    }
    let color = if active || resp.hovered() {
        TEXT_PRIMARY
    } else {
        TEXT_INACTIVE
    };
    draw(p, rect, color);
    resp
}

pub(super) fn hud_section_header(ui: &mut egui::Ui, title: &str, font_px: f32, scale: f32) {
    ui.add_space(4.0 * scale);
    ui.label(
        egui::RichText::new(title)
            .size((font_px - 1.2).max(9.0))
            .strong()
            .color(TEXT_SUBTLE),
    );
    paint_hairline_h(ui, 0.9);
}

pub(super) fn hud_slider_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    format_value: &dyn Fn(f32) -> String,
    font_px: f32,
    scale: f32,
) -> bool {
    let readout = format_value(*value);
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(label)
                .size(font_px - 0.5)
                .color(Color32::from_gray(205)),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let font = egui::FontId::monospace((font_px - 1.0).max(9.5));
            let g = ui.painter().layout_no_wrap(readout, font, TEXT_PRIMARY);
            let pill_size = g.size() + vec2(10.0 * scale, 4.0 * scale);
            let (pill_r, _) = ui.allocate_exact_size(pill_size, Sense::hover());
            ui.painter().rect_filled(pill_r, 4.0, inactive_pill_fill());
            ui.painter().rect_stroke(
                pill_r,
                4.0,
                Stroke::new(1.0, glass_border_color()),
                egui::StrokeKind::Inside,
            );
            ui.painter()
                .galley(pill_r.center() - g.size() * 0.5, g, TEXT_PRIMARY);
        });
    });
    let w = ui.available_width().max(80.0);
    let old_w = ui.spacing().slider_width;
    ui.spacing_mut().slider_width = (w - 4.0).max(60.0);
    let changed = ui
        .add(
            egui::Slider::new(value, range)
                .step_by(0.05)
                .show_value(false),
        )
        .changed();
    ui.spacing_mut().slider_width = old_w;
    changed
}

pub(super) fn paint_pill(
    painter: &egui::Painter,
    center: Pos2,
    text: &str,
    rgb: [u8; 3],
    fade: f32,
    scale: f32,
) {
    let fade = fade.clamp(0.0, 1.0);
    if fade <= 0.01 {
        return;
    }
    let bg_a = (fade * 225.0).round() as u8;
    let txt_a = (fade * 255.0).round() as u8;
    let galley = painter.layout_no_wrap(
        text.to_owned(),
        egui::FontId::proportional(11.0 * scale),
        Color32::from_rgba_unmultiplied(255, 255, 255, txt_a),
    );
    let rect = Rect::from_center_size(center, galley.size() + vec2(12.0 * scale, 4.0 * scale));
    painter.rect_filled(rect, 4.0, Color32::from_rgba_unmultiplied(24, 24, 28, bg_a));
    painter.rect_stroke(
        rect,
        4.0,
        Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], bg_a),
        ),
        egui::StrokeKind::Inside,
    );
    painter.galley(
        rect.center() - galley.size() / 2.0,
        galley,
        Color32::from_rgba_unmultiplied(255, 255, 255, txt_a),
    );
}

pub(super) fn paint_pill_left(
    painter: &egui::Painter,
    min: Pos2,
    text: &str,
    rgb: [u8; 3],
    fade: f32,
    scale: f32,
) {
    let fade = fade.clamp(0.0, 1.0);
    if fade <= 0.01 {
        return;
    }
    let bg_a = (fade * 225.0).round() as u8;
    let txt_a = (fade * 255.0).round() as u8;
    let galley = painter.layout_no_wrap(
        text.to_owned(),
        egui::FontId::proportional(11.0 * scale),
        Color32::from_rgba_unmultiplied(255, 255, 255, txt_a),
    );
    let rect = Rect::from_min_size(min, galley.size() + vec2(12.0 * scale, 4.0 * scale));
    painter.rect_filled(rect, 4.0, Color32::from_rgba_unmultiplied(24, 24, 28, bg_a));
    painter.rect_stroke(
        rect,
        4.0,
        Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], bg_a),
        ),
        egui::StrokeKind::Inside,
    );
    painter.galley(
        rect.min + vec2(6.0 * scale, 2.0 * scale),
        galley,
        Color32::from_rgba_unmultiplied(255, 255, 255, txt_a),
    );
}
