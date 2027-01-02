//! Smooth rectangular inward-glow viewport borders, extensible banner backdrop FX
//! (seamless mesh-gradient hazard tape behind the support bar on a shared centerline),
//! compact docked support cards, and fixed-centerline Claim/Complete bar.

use std::f32::consts::TAU;

use bae_model::PrimPath;
use bae_raid::{Anchor, SupportTicket, SupportTicketState};
use bae_ui::{PanelContext, tr};
use egui::{Color32, Pos2, Rect, Sense, Shape, Stroke, pos2, vec2};

use crate::common::{
    AMBER_ACCENT, DANGER_ACCENT, LIVE_DOT_COLOR, anchor_matches_comp, is_comp_caution_active,
};
use crate::resource::{RaidUi, RaidUiAction};
use crate::viewer::RepaintNeed;
use crate::viewer::style::{
    LOCK_ALPHA, TEXT_PRIMARY, TOP_LEFT_MARGIN, TOP_MARGIN, alpha_mul, apply_hud_visuals,
    comp_display_name, glass_popover_fill, hud_action_pill, hud_scale, tinted_fill,
};

/// Duration of the slim top-center danger hazard ribbon before fully faded out.
pub(super) const SUPPORT_RIBBON_MS: i64 = 3_000;
/// Smooth fade-out tail at the end of the 3 s hazard ribbon (2,300 ms -> 3,000 ms).
const SUPPORT_RIBBON_FADE_MS: i64 = 700;
/// Cross-comp red glow holds during 0..2,400 ms then fades cleanly 2,400..3,400 ms.
const SUPPORT_OTHER_GLOW_HOLD_MS: i64 = 2_400;
const SUPPORT_OTHER_GLOW_FADE_MS: i64 = 1_000;
const SUPPORT_OTHER_GLOW_END_MS: i64 = SUPPORT_OTHER_GLOW_HOLD_MS + SUPPORT_OTHER_GLOW_FADE_MS;

const SUPPORT_RGB: [u8; 3] = [235, 68, 72];
const CAUTION_RGB: [u8; 3] = [240, 158, 68];

pub(super) struct SupportOverlayResult {
    pub hit_rects: Vec<Rect>,
    pub docked_union: Option<Rect>,
    pub repaint: RepaintNeed,
    #[cfg(test)]
    pub ribbon_rect: Option<Rect>,
    #[cfg(test)]
    pub action_bar_rect: Option<Rect>,
    #[cfg(test)]
    pub red_glow_active: bool,
    #[cfg(test)]
    pub orange_glow_active: bool,
}

/// Whether `ticket` should remain visible (red glow, ribbon, docked card) to `local_id`.
///
/// Open tickets notify everyone. Once claimed, bystanders immediately stop seeing the
/// red glow and alert card while the requester and claimer keep it until completion.
pub(super) fn ticket_visible_to_local(ticket: &SupportTicket, local_id: &str) -> bool {
    match &ticket.state {
        SupportTicketState::Open => true,
        SupportTicketState::Claimed { by_id, .. } => {
            ticket.requester_id == local_id || by_id == local_id
        }
    }
}

/// Reusable animated backdrop effect painted directly behind floating alert/support bars.
#[allow(dead_code)]
pub(crate) enum BannerBackdropFx<'a> {
    /// Crimson/white scrolling hazard tape with seamless 4-stop horizontal edge fade.
    HazardTape {
        label: &'a str,
        age_secs: f32,
        fade: f32,
    },
}

/// Horizontal 4-stop fade envelope: `0.0` at left/right edges, `1.0` across middle 70%.
#[inline]
fn horizontal_edge_fade(x_norm: f32) -> f32 {
    let t = x_norm.clamp(0.0, 1.0);
    if t < 0.15 {
        t / 0.15
    } else if t > 0.85 {
        (1.0 - t) / 0.15
    } else {
        1.0
    }
}

/// Render an extensible [`BannerBackdropFx`] inside `rect` behind a foreground banner/bar.
pub(crate) fn paint_banner_backdrop_fx(
    painter: &egui::Painter,
    rect: Rect,
    fx: BannerBackdropFx<'_>,
    ms: f32,
    alpha_f: f32,
) {
    match fx {
        BannerBackdropFx::HazardTape {
            label,
            age_secs,
            fade,
        } => {
            let eff = (fade * alpha_f).clamp(0.0, 1.0);
            if eff <= 0.01 || !rect.is_positive() {
                return;
            }
            let rp = painter.with_clip_rect(rect);

            // Seamless 4-stop horizontal GPU mesh gradient (zero vertical banding).
            let x0 = rect.left();
            let x1 = rect.left() + rect.width() * 0.15;
            let x2 = rect.right() - rect.width() * 0.15;
            let x3 = rect.right();
            let mid_c = Color32::from_rgba_unmultiplied(208, 22, 24, (215.0 * eff).round() as u8);
            let edge_c = Color32::from_rgba_unmultiplied(208, 22, 24, 0);
            let mut mesh = egui::Mesh::default();
            for (x, c) in [(x0, edge_c), (x1, mid_c), (x2, mid_c), (x3, edge_c)] {
                mesh.colored_vertex(pos2(x, rect.top()), c);
                mesh.colored_vertex(pos2(x, rect.bottom()), c);
            }
            for q in 0..3_u32 {
                let b = q * 2;
                mesh.add_triangle(b, b + 2, b + 1);
                mesh.add_triangle(b + 1, b + 2, b + 3);
            }
            rp.add(Shape::mesh(mesh));

            // Slim top and bottom 45-degree slanted white hazard stripes scrolling RTL.
            let stripe_h = 3.2 * ms;
            let stripe_w = 7.5 * ms;
            let stripe_period = stripe_w * 2.0;
            let stripe_shift = (age_secs * 44.0 * ms).rem_euclid(stripe_period);
            let mut sx = rect.left() - stripe_period - stripe_shift;
            while sx < rect.right() + stripe_period {
                let cx_norm =
                    ((sx + stripe_w * 0.5 - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
                let white_a = (horizontal_edge_fade(cx_norm) * 238.0 * eff).round() as u8;
                if white_a > 0 {
                    let white = Color32::from_rgba_unmultiplied(255, 250, 250, white_a);
                    let top_poly = vec![
                        pos2(sx + stripe_h, rect.top()),
                        pos2(sx + stripe_h + stripe_w, rect.top()),
                        pos2(sx + stripe_w, rect.top() + stripe_h),
                        pos2(sx, rect.top() + stripe_h),
                    ];
                    let bot_y0 = rect.bottom() - stripe_h;
                    let bot_poly = vec![
                        pos2(sx + stripe_h, bot_y0),
                        pos2(sx + stripe_h + stripe_w, bot_y0),
                        pos2(sx + stripe_w, rect.bottom()),
                        pos2(sx, rect.bottom()),
                    ];
                    rp.add(Shape::convex_polygon(top_poly, white, Stroke::NONE));
                    rp.add(Shape::convex_polygon(bot_poly, white, Stroke::NONE));
                }
                sx += stripe_period;
            }

            // Continuous right-to-left scrolling ticker behind both edges of the foreground bar.
            let font = egui::FontId::proportional(10.8 * ms);
            let tri_h = 11.0 * ms;
            let tri_w = tri_h * 1.12;
            let item_gap = 38.0 * ms;
            let icon_gap = 5.0 * ms;
            let probe_g = rp.layout_no_wrap(label.to_owned(), font.clone(), Color32::WHITE);
            let item_w = tri_w + icon_gap + probe_g.size().x;
            let cycle_w = (item_w + item_gap).max(1.0);
            let scroll_px = (age_secs * 95.0 * ms).rem_euclid(cycle_w);
            let cy = rect.center().y;
            let mut tx = rect.left() - scroll_px;
            while tx < rect.right() + cycle_w {
                let item_norm =
                    ((tx + item_w * 0.5 - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
                let item_alpha = eff * horizontal_edge_fade(item_norm);
                if item_alpha > 0.02 {
                    let text_color = alpha_mul(Color32::WHITE, item_alpha);
                    let text_g = rp.layout_no_wrap(label.to_owned(), font.clone(), text_color);
                    let tri_center = pos2(tx + tri_w * 0.5, cy);
                    paint_warning_triangle(&rp, tri_center, tri_h, item_alpha);
                    rp.galley(
                        pos2(tx + tri_w + icon_gap, cy - text_g.size().y * 0.5),
                        text_g,
                        text_color,
                    );
                }
                tx += cycle_w;
            }
        }
    }
}

/// Shared top-center vertical centerline for the hazard backdrop FX and foreground support bar.
#[inline]
fn support_lane_center_y(area: Rect, follow_bar_height: f32, ms: f32) -> f32 {
    area.top() + follow_bar_height + TOP_MARGIN + 46.0 * ms
}

/// Render rectangular inward-glowing viewport borders, hazard-tape backdrop FX behind the
/// support bar on the exact same centerline, compact left-docked cards, and Claim/Complete bar.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_support_and_borders(
    ui: &mut egui::Ui,
    cx: &mut PanelContext<'_>,
    raid: &RaidUi,
    prefs: &bae_raid::RaidPrefs,
    area: Rect,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    follow_bar_height: f32,
    live_room_visual: Option<Rect>,
    now: i64,
) -> SupportOverlayResult {
    let s = hud_scale(prefs);
    let ms = s.min(1.3);
    let locked = prefs.hud_locked;
    let alpha_f = if locked { LOCK_ALPHA } else { 1.0 };

    let (local_id, peer_count, local_caution, peer_caution, visible_tickets) =
        raid.read_state(|st| {
            let local_id = st.local_client_id().to_owned();
            let peer_count = st.peers.len();
            let local_caution =
                is_comp_caution_active(st.local_wire.status.as_ref(), Some(comp), comp_ae_id);
            let peer_caution = st
                .peers
                .values()
                .any(|p| is_comp_caution_active(p.status.as_ref(), Some(comp), comp_ae_id));
            let tickets = st
                .active_support_tickets()
                .iter()
                .filter(|t| ticket_visible_to_local(t, &local_id))
                .cloned()
                .collect::<Vec<_>>();
            (local_id, peer_count, local_caution, peer_caution, tickets)
        });

    let mut repaint = RepaintNeed::None;
    let mut hit_rects = Vec::new();
    let mut docked_union: Option<Rect> = None;
    #[cfg(test)]
    let mut ribbon_rect_out: Option<Rect> = None;
    #[cfg(test)]
    let mut action_bar_rect_out: Option<Rect> = None;

    // Per-ticket red glow intensity: steady calm glow inside target comp; smooth fade-out
    // to 0.0 (and zero idle repaint) after 3.4 s when viewing any other composition.
    let mut red_intensity = 0.0_f32;
    let mut red_animating = false;
    for ticket in &visible_tickets {
        let age_ms = now.saturating_sub(ticket.created_local_ms).max(0);
        let in_target = anchor_matches_comp(&ticket.anchor, comp, comp_ae_id);
        let (intensity, anim) = if in_target {
            if age_ms < SUPPORT_RIBBON_MS {
                let phase = (age_ms as f32 / 1_000.0) * TAU * 1.4;
                (0.78 + 0.22 * phase.sin().abs(), true)
            } else {
                (0.62, false)
            }
        } else if age_ms < SUPPORT_OTHER_GLOW_HOLD_MS {
            let phase = (age_ms as f32 / 1_000.0) * TAU * 1.4;
            (0.78 + 0.22 * phase.sin().abs(), true)
        } else if age_ms < SUPPORT_OTHER_GLOW_END_MS {
            let fade = ((SUPPORT_OTHER_GLOW_END_MS - age_ms) as f32
                / SUPPORT_OTHER_GLOW_FADE_MS as f32)
                .clamp(0.0, 1.0);
            (0.78 * fade, true)
        } else {
            (0.0, false)
        };
        red_intensity = red_intensity.max(intensity);
        red_animating |= anim;
    }
    if red_animating {
        repaint.merge(RepaintNeed::Immediate);
    }

    let has_red = red_intensity > 0.01;
    let painter = ui.painter().with_clip_rect(area);
    #[cfg(test)]
    let orange_glow_active = !has_red && (peer_caution || local_caution);
    if has_red {
        let thickness = 34.0 + 18.0 * red_intensity;
        paint_inward_glow_border(
            &painter,
            area,
            SUPPORT_RGB,
            red_intensity * alpha_f,
            thickness,
            15,
        );
    } else if peer_caution {
        paint_inward_glow_border(&painter, area, CAUTION_RGB, 0.82 * alpha_f, 34.0, 12);
    } else if local_caution {
        paint_inward_glow_border(&painter, area, CAUTION_RGB, 0.42 * alpha_f, 10.0, 4);
    }

    if visible_tickets.is_empty() {
        return SupportOverlayResult {
            hit_rects,
            docked_union,
            repaint,
            #[cfg(test)]
            ribbon_rect: None,
            #[cfg(test)]
            action_bar_rect: None,
            #[cfg(test)]
            red_glow_active: false,
            #[cfg(test)]
            orange_glow_active,
        };
    }

    // Shared centerline: hazard tape sits strictly BEHIND the foreground support bar/card
    // on the exact same Y so fading out the tape never shifts the foreground bar by 1 px.
    let center_y = support_lane_center_y(area, follow_bar_height, ms);
    let ribbon_h = 28.0 * ms;

    let lead_ribbon = visible_tickets
        .iter()
        .map(|t| (t, now.saturating_sub(t.created_local_ms).max(0)))
        .filter(|(_, age)| *age < SUPPORT_RIBBON_MS)
        .min_by_key(|(_, age)| *age);

    if let Some((_lead_ticket, lead_age_ms)) = lead_ribbon {
        let ribbon_fade_start = SUPPORT_RIBBON_MS - SUPPORT_RIBBON_FADE_MS;
        let ribbon_fade = if lead_age_ms <= ribbon_fade_start {
            1.0
        } else {
            ((SUPPORT_RIBBON_MS - lead_age_ms) as f32 / SUPPORT_RIBBON_FADE_MS as f32)
                .clamp(0.0, 1.0)
        };
        if ribbon_fade > 0.01 {
            let ribbon_w = (area.width() * 0.78).clamp(280.0, 760.0 * ms);
            let ribbon_rect =
                Rect::from_center_size(pos2(area.center().x, center_y), vec2(ribbon_w, ribbon_h));
            paint_banner_backdrop_fx(
                &painter,
                ribbon_rect,
                BannerBackdropFx::HazardTape {
                    label: tr("HELP NEEDED"),
                    age_secs: lead_age_ms as f32 / 1_000.0,
                    fade: ribbon_fade,
                },
                ms,
                alpha_f,
            );
            #[cfg(test)]
            {
                ribbon_rect_out = Some(ribbon_rect);
            }
            repaint.merge(RepaintNeed::Immediate);
        }
    }

    // Dock compact Support cards cleanly beneath the top-left team member area,
    // fading them in smoothly during the final 700 ms of the hazard ribbon.
    let dock_entries: Vec<(&SupportTicket, f32)> = visible_tickets
        .iter()
        .filter_map(|t| {
            let age_ms = now.saturating_sub(t.created_local_ms).max(0);
            let fade_start = SUPPORT_RIBBON_MS - SUPPORT_RIBBON_FADE_MS;
            if age_ms < fade_start {
                None
            } else if age_ms < SUPPORT_RIBBON_MS {
                let f =
                    ((age_ms - fade_start) as f32 / SUPPORT_RIBBON_FADE_MS as f32).clamp(0.0, 1.0);
                Some((t, f))
            } else {
                Some((t, 1.0))
            }
        })
        .collect();

    if !dock_entries.is_empty() {
        let div_alpha = dock_entries.iter().map(|(_, f)| *f).fold(0.0_f32, f32::max);
        let left = area.left() + TOP_LEFT_MARGIN;
        let mut dock_y = live_room_visual.map_or(
            area.top() + follow_bar_height + TOP_MARGIN + 34.0 * ms,
            |r| r.bottom() + 6.0,
        );
        let dock_max_w = (236.0 * ms).min(area.width() * 0.34).max(150.0);
        if dock_y + 20.0 * ms <= area.bottom() {
            let label_col = alpha_mul(Color32::from_rgb(245, 168, 166), alpha_f * div_alpha);
            let label_g = painter.layout_no_wrap(
                tr("Support").to_owned(),
                egui::FontId::proportional(9.2 * ms),
                label_col,
            );
            let div_h = label_g.size().y.max(10.0 * ms);
            let div_rect = Rect::from_min_size(pos2(left, dock_y), vec2(dock_max_w, div_h));
            painter.galley(
                pos2(
                    left + 2.0 * ms,
                    div_rect.center().y - label_g.size().y * 0.5,
                ),
                label_g.clone(),
                label_col,
            );
            let line_x0 = left + label_g.size().x + 8.0 * ms;
            if line_x0 < div_rect.right() {
                painter.line_segment(
                    [
                        pos2(line_x0, div_rect.center().y),
                        pos2(div_rect.right(), div_rect.center().y),
                    ],
                    Stroke::new(
                        1.0,
                        alpha_mul(
                            Color32::from_rgba_unmultiplied(235, 84, 86, 115),
                            alpha_f * div_alpha,
                        ),
                    ),
                );
            }
            docked_union = Some(div_rect);
            dock_y = div_rect.bottom() + 4.0 * ms;
        }
        for (idx, (ticket, fade)) in dock_entries.iter().enumerate() {
            if dock_y + 22.0 * ms > area.bottom() {
                break;
            }
            let card_rect = paint_support_card(
                ui,
                cx,
                raid,
                comp,
                ticket,
                ("raid_support_docked", idx, ticket.ticket_id.as_str()),
                pos2(left, dock_y),
                None,
                dock_max_w,
                false,
                true,
                locked,
                alpha_f * *fade,
                ms,
            );
            if !locked && *fade > 0.25 {
                hit_rects.push(card_rect);
            }
            docked_union = Some(docked_union.map_or(card_rect, |u| u.union(card_rect)));
            dock_y = card_rect.bottom() + 4.0 * ms;
        }
    }

    // Foreground Support Action Bar (TOP z-order): first bar centered on exact same `center_y`
    // directly over the hazard tape backdrop FX.
    let bar_inner_h = (22.0 * ms).round().max(20.0);
    let bar_outer_h = bar_inner_h + 10.0; // 4px top + 4px bottom margin + 2 * 1px stroke.
    let mut next_bar_center_y = center_y;
    if !locked {
        for ticket in &visible_tickets {
            if !anchor_matches_comp(&ticket.anchor, comp, comp_ae_id) {
                continue;
            }
            if next_bar_center_y + bar_outer_h * 0.5 > area.bottom() {
                break;
            }
            let bar_w = (area.width() - 48.0).clamp(180.0, 400.0 * ms);
            let bounds = Rect::from_center_size(
                pos2(area.center().x, next_bar_center_y),
                vec2(bar_w, bar_outer_h),
            );
            let can_claim = matches!(ticket.state, SupportTicketState::Open)
                && (ticket.requester_id != local_id || peer_count == 0);
            let bar_rect = ui
                .scope_builder(egui::UiBuilder::new().max_rect(bounds), |ui| {
                    ui.set_clip_rect(area);
                    apply_hud_visuals(ui);
                    let resp = egui::Frame::NONE
                        .fill(alpha_mul(glass_popover_fill(), alpha_f))
                        .stroke(Stroke::new(
                            1.0,
                            alpha_mul(tinted_fill(DANGER_ACCENT, 195), alpha_f),
                        ))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(10, 4))
                        .show(ui, |ui| {
                            ui.set_width((bar_w - 20.0).max(120.0));
                            ui.set_min_height(bar_inner_h);
                            ui.set_max_height(bar_inner_h);
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0 * ms;
                                    if hud_action_pill(
                                        ui,
                                        tr("Complete"),
                                        true,
                                        LIVE_DOT_COLOR,
                                        10.4 * ms,
                                        ms,
                                    )
                                    .clicked()
                                    {
                                        raid.push_action(RaidUiAction::CompleteSupport {
                                            ticket_id: ticket.ticket_id.clone(),
                                        });
                                    }
                                    if can_claim
                                        && hud_action_pill(
                                            ui,
                                            tr("Claim"),
                                            true,
                                            AMBER_ACCENT,
                                            10.4 * ms,
                                            ms,
                                        )
                                        .clicked()
                                    {
                                        raid.push_action(RaidUiAction::ClaimSupport {
                                            ticket_id: ticket.ticket_id.clone(),
                                        });
                                    }
                                    let summary = support_card_label(cx.stage, ticket);
                                    ui.with_layout(
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(summary)
                                                        .size(10.8 * ms)
                                                        .strong()
                                                        .color(alpha_mul(TEXT_PRIMARY, alpha_f)),
                                                )
                                                .truncate(),
                                            );
                                        },
                                    );
                                },
                            );
                        });
                    resp.response.rect
                })
                .inner;
            #[cfg(test)]
            if action_bar_rect_out.is_none() {
                action_bar_rect_out = Some(bar_rect);
            }
            hit_rects.push(bar_rect);
            next_bar_center_y = bar_rect.bottom() + 6.0 * ms + bar_outer_h * 0.5;
        }
    }

    // Outside the target comp, float the clickable jump card directly over the hazard tape
    // on the same centerline during 0..3 s (stacked below any in-comp bar if both exist).
    if lead_ribbon.is_some()
        && let Some(off_comp_ticket) = visible_tickets
            .iter()
            .find(|t| !anchor_matches_comp(&t.anchor, comp, comp_ae_id))
        && next_bar_center_y + 16.0 * ms <= area.bottom()
    {
        let age_ms = now.saturating_sub(off_comp_ticket.created_local_ms).max(0);
        let fade_start = SUPPORT_RIBBON_MS - SUPPORT_RIBBON_FADE_MS;
        let card_fade = if age_ms <= fade_start {
            1.0
        } else {
            ((SUPPORT_RIBBON_MS - age_ms) as f32 / SUPPORT_RIBBON_FADE_MS as f32).clamp(0.0, 1.0)
        };
        if card_fade > 0.01 {
            let max_w = (area.width() - 48.0).clamp(180.0, 420.0 * ms);
            let card_rect = paint_support_card(
                ui,
                cx,
                raid,
                comp,
                off_comp_ticket,
                ("raid_support_float", 0, off_comp_ticket.ticket_id.as_str()),
                pos2(area.center().x - max_w * 0.5, next_bar_center_y - 14.0 * ms),
                Some(next_bar_center_y),
                max_w,
                true,
                false,
                locked,
                alpha_f * card_fade,
                ms,
            );
            if !locked {
                hit_rects.push(card_rect);
            }
        }
    }

    SupportOverlayResult {
        hit_rects,
        docked_union,
        repaint,
        #[cfg(test)]
        ribbon_rect: ribbon_rect_out,
        #[cfg(test)]
        action_bar_rect: action_bar_rect_out,
        #[cfg(test)]
        red_glow_active: has_red,
        #[cfg(test)]
        orange_glow_active,
    }
}

/// Draw a smooth rectangular inward glow around `area` using concentric strokes (no chamfers).
fn paint_inward_glow_border(
    painter: &egui::Painter,
    area: Rect,
    rgb: [u8; 3],
    intensity: f32,
    thickness: f32,
    layers: usize,
) {
    let intensity = intensity.clamp(0.0, 1.0);
    if intensity <= 0.01 || layers == 0 || !area.is_positive() {
        return;
    }
    let rim_alpha = (intensity * 195.0).round() as u8;
    painter.rect_stroke(
        area,
        0.0,
        Stroke::new(
            2.0,
            Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], rim_alpha),
        ),
        egui::StrokeKind::Inside,
    );
    let step = thickness / layers as f32;
    let max_layer_alpha = 68.0 * intensity;
    for i in 0..layers {
        let t = i as f32 / layers as f32;
        let alpha = (max_layer_alpha * (1.0 - t).powf(2.2)).round() as u8;
        if alpha == 0 {
            continue;
        }
        let inset = area.shrink(i as f32 * step);
        if !inset.is_positive() {
            break;
        }
        painter.rect_stroke(
            inset,
            0.0,
            Stroke::new(
                step + 0.9,
                Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], alpha),
            ),
            egui::StrokeKind::Inside,
        );
    }
}

/// Draw a crisp filled white warning triangle with a crimson exclamation mark inside.
fn paint_warning_triangle(painter: &egui::Painter, center: Pos2, height: f32, alpha_f: f32) {
    let half_w = height * 0.56;
    let top = pos2(center.x, center.y - height * 0.52);
    let left = pos2(center.x - half_w, center.y + height * 0.48);
    let right = pos2(center.x + half_w, center.y + height * 0.48);
    painter.add(Shape::convex_polygon(
        vec![top, right, left],
        alpha_mul(Color32::WHITE, alpha_f),
        Stroke::NONE,
    ));
    let bang_col = alpha_mul(Color32::from_rgb(208, 22, 24), alpha_f);
    let bar_w = (height * 0.14).max(1.4);
    let bar_rect = Rect::from_center_size(
        pos2(center.x, center.y - height * 0.04),
        vec2(bar_w, height * 0.36),
    );
    painter.rect_filled(bar_rect, bar_w * 0.45, bang_col);
    painter.circle_filled(
        pos2(center.x, center.y + height * 0.28),
        (bar_w * 0.58).max(0.9),
        bang_col,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_support_card(
    ui: &egui::Ui,
    cx: &mut PanelContext<'_>,
    raid: &RaidUi,
    current_comp: &PrimPath,
    ticket: &SupportTicket,
    id_salt: (&str, usize, &str),
    min_pos: Pos2,
    center_y: Option<f32>,
    max_w: f32,
    centered: bool,
    compact: bool,
    locked: bool,
    alpha_f: f32,
    ms: f32,
) -> Rect {
    let summary = support_card_label(cx.stage, ticket);
    let font_px = if compact { 9.8 * ms } else { 11.0 * ms };
    let font = egui::FontId::proportional(font_px);
    let fg = alpha_mul(Color32::from_rgb(255, 232, 232), alpha_f);
    let pad_x = if compact { 8.0 * ms } else { 10.0 * ms };
    let pad_y = if compact { 4.0 * ms } else { 6.0 * ms };
    let dot_space = if compact { 9.0 * ms } else { 11.0 * ms };
    let max_text_w = (max_w - pad_x * 2.0 - dot_space).max(60.0);

    let galley = if compact {
        let full = ui
            .painter()
            .layout_no_wrap(summary.clone(), font.clone(), fg);
        if full.size().x <= max_text_w {
            full
        } else {
            let mut chars: Vec<char> = summary.chars().collect();
            let mut fitted = ui
                .painter()
                .layout_no_wrap("…".to_owned(), font.clone(), fg);
            while chars.len() > 1 {
                chars.pop();
                let cand = format!("{}…", chars.iter().collect::<String>());
                let g = ui.painter().layout_no_wrap(cand, font.clone(), fg);
                if g.size().x <= max_text_w {
                    fitted = g;
                    break;
                }
            }
            fitted
        }
    } else {
        ui.painter().layout(summary.clone(), font, fg, max_text_w)
    };
    let card_size = vec2(
        (galley.size().x + pad_x * 2.0 + dot_space).min(max_w),
        galley.size().y + pad_y * 2.0,
    );
    let left = if centered {
        min_pos.x + (max_w - card_size.x) * 0.5
    } else {
        min_pos.x
    };
    let top = center_y.map_or(min_pos.y, |cy| cy - card_size.y * 0.5);
    let card_rect = Rect::from_min_size(pos2(left, top), card_size);
    let sense = if locked {
        Sense::hover()
    } else {
        Sense::click()
    };
    let resp = ui.interact(card_rect, ui.id().with(id_salt), sense);
    let hovered = !locked && resp.hovered();
    let p = ui.painter();
    let fill = if hovered {
        Color32::from_rgba_unmultiplied(74, 24, 28, (238.0 * alpha_f).round() as u8)
    } else {
        Color32::from_rgba_unmultiplied(46, 18, 22, (228.0 * alpha_f).round() as u8)
    };
    let border = if hovered {
        Color32::from_rgba_unmultiplied(255, 118, 118, (230.0 * alpha_f).round() as u8)
    } else {
        Color32::from_rgba_unmultiplied(235, 76, 80, (190.0 * alpha_f).round() as u8)
    };
    let radius = if compact { 6.0 } else { 8.0 };
    p.rect_filled(card_rect, radius, fill);
    p.rect_stroke(
        card_rect,
        radius,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    p.circle_filled(
        pos2(card_rect.left() + pad_x + 2.5 * ms, card_rect.center().y),
        if compact { 2.8 * ms } else { 3.5 * ms },
        alpha_mul(
            Color32::from_rgb(
                ticket.requester_color[0],
                ticket.requester_color[1],
                ticket.requester_color[2],
            ),
            alpha_f,
        ),
    );
    p.galley(
        pos2(
            card_rect.left() + pad_x + dot_space,
            card_rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        fg,
    );
    if !locked {
        let tip = if compact {
            format!("{summary}\n{}", tr("Click to jump"))
        } else {
            tr("Click to jump").to_owned()
        };
        let resp = resp.on_hover_text(tip);
        if resp.clicked() {
            if ticket.anchor.comp_path != *current_comp {
                raid.mutate_draft(|d| {
                    if d.return_anchor.is_none() {
                        d.return_anchor = Some(Anchor::from_stage_paths(
                            cx.stage,
                            current_comp.clone(),
                            None,
                            None,
                            None,
                            None,
                            None,
                            None,
                        ));
                    }
                });
            }
            let inv = ticket.anchor.to_goto_invocation();
            cx.invoke_with(&inv.id, inv.params);
        }
    }
    card_rect
}

/// Format `"Alice: need roto · Shot01 · Bob claimed"` consistently everywhere shown.
pub(super) fn support_card_label(stage: &bae_model::Stage, ticket: &SupportTicket) -> String {
    let comp_name = comp_display_name(stage, &ticket.anchor.comp_path);
    let body = if ticket.message.trim().is_empty() {
        format!("{}: {}", ticket.requester_name, tr("Need help"))
    } else {
        format!("{}: {}", ticket.requester_name, ticket.message.trim())
    };
    let mut text = format!("{body} · {comp_name}");
    if let SupportTicketState::Claimed { by_name, .. } = &ticket.state {
        text.push(' ');
        text.push_str(&tr("· {name} claimed").replace("{name}", by_name));
    }
    text
}

/// Helper to build an anchor centered on `(comp, time_flicks)` for opening a support ticket.
pub(super) fn support_anchor(
    stage: &bae_model::Stage,
    comp: &PrimPath,
    time_flicks: i64,
) -> Anchor {
    Anchor::from_stage_paths(
        stage,
        comp.clone(),
        None,
        None,
        Some(time_flicks),
        None,
        None,
        None,
    )
}
