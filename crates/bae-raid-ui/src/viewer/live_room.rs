//! Top-left VFX live room card showing real connection state, viewport status badge,
//! and teammate chips wrapped cleanly at max 5 chips per row.

use std::collections::HashMap;

use bae_model::PrimPath;
use bae_raid::{Anchor, RaidConnectionState};
use bae_ui::{PanelContext, tr};
use egui::{Color32, Rect, Sense, Stroke, pos2, vec2};

use crate::common::{
    AMBER_ACCENT, LIVE_DOT_COLOR, SLATE_ACCENT, comp_unresolved_count, connection_display,
    status_display, trim_chars,
};
use crate::resource::RaidUi;
use crate::viewer::style::{
    LOCK_ALPHA, TEXT_MUTED, TEXT_PRIMARY, TOP_LEFT_MARGIN, TOP_MARGIN, alpha_mul,
    apply_hud_visuals, comp_display_name, glass_border_color, glass_capsule_fill, hover_mist,
    hud_scale, paint_chevron_down, paint_chevron_up, paint_eye, paint_hairline_v, tinted_fill,
    top_pill_height, top_pill_inner_h, top_pill_margin,
};
use crate::viewer::{RepaintNeed, ViewerOverlayHitRects, rects_close};

/// Strictly wrap expanded member chips at five chips per row.
const MAX_CHIPS_PER_ROW: usize = 5;
const MAX_COMP_SLOT_W: f32 = 68.0;
const MARQUEE_SPEED_PX_S: f32 = 36.0;
const MARQUEE_PAUSE_S: f32 = 0.6;

pub(super) struct LiveRoomResult {
    pub hit_rect: Option<Rect>,
    pub visual_rect: Option<Rect>,
    #[cfg(test)]
    pub header_rect: Option<Rect>,
    #[cfg(test)]
    pub status_badge_rect: Option<Rect>,
    #[cfg(test)]
    pub return_btn_rect: Option<Rect>,
    #[cfg(test)]
    pub toggle_btn: Option<Rect>,
    #[cfg(test)]
    pub chip_rows: Vec<Vec<Rect>>,
    pub repaint: RepaintNeed,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_live_room_card(
    ui: &mut egui::Ui,
    cx: &mut PanelContext<'_>,
    raid: &RaidUi,
    prefs: &bae_raid::RaidPrefs,
    area: Rect,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    time_flicks: i64,
    viewing_round: u32,
    follow_bar_height: f32,
    hud_bar: Option<Rect>,
    now: i64,
    prev_hits: &ViewerOverlayHitRects,
) -> LiveRoomResult {
    let s = hud_scale(prefs);
    let ms = s.min(1.4);
    let locked = prefs.hud_locked;
    let left = area.left() + TOP_LEFT_MARGIN;
    let top = area.top() + follow_bar_height + TOP_MARGIN;
    let max_w_from_hud = hud_bar.map_or(area.width() - 24.0, |r| r.left() - left - 10.0);
    let row_max_w = (area.width() - 24.0).max(160.0);
    let top_h = top_pill_height(s);
    if top + top_h > area.bottom() || max_w_from_hud < 100.0 {
        return LiveRoomResult {
            hit_rect: None,
            visual_rect: None,
            #[cfg(test)]
            header_rect: None,
            #[cfg(test)]
            status_badge_rect: None,
            #[cfg(test)]
            return_btn_rect: None,
            #[cfg(test)]
            toggle_btn: None,
            #[cfg(test)]
            chip_rows: Vec::new(),
            repaint: RepaintNeed::None,
        };
    }

    let (connection, viewer_count, local_name, local_color, local_status, unresolved_count, peers) =
        raid.read_state(|st| {
            let peers = st
                .peers
                .values()
                .map(|p| {
                    (
                        p.client_id.clone(),
                        p.name.clone(),
                        p.color,
                        p.status.clone(),
                    )
                })
                .collect::<Vec<_>>();
            (
                st.connection,
                st.viewer_count(),
                st.local_name().to_owned(),
                st.local_color(),
                st.local_wire.status.clone(),
                comp_unresolved_count(st, comp, comp_ae_id, viewing_round),
                peers,
            )
        });
    let (orig_expanded, return_anchor) =
        raid.read_draft(|d| (d.hud_room_expanded, d.return_anchor.clone()));
    let mut expanded = orig_expanded;
    let comp_name = comp_display_name(cx.stage, comp);
    let show_online = matches!(
        connection,
        RaidConnectionState::Connected | RaidConnectionState::Solo
    );
    let (raw_dot_color, conn_label) = connection_display(connection);
    let live_dot_color = if connection == RaidConnectionState::Solo {
        LIVE_DOT_COLOR
    } else {
        raw_dot_color
    };
    let online_label = if show_online {
        tr("{n} online").replace("{n}", &viewer_count.to_string())
    } else {
        conn_label.to_owned()
    };
    let mut repaint = RepaintNeed::None;

    let bounds = Rect::from_min_size(
        pos2(left, top),
        vec2(row_max_w, (area.bottom() - top - 40.0).max(40.0)),
    );
    let alpha_f = if locked { LOCK_ALPHA } else { 1.0 };

    if !locked && let Some(prev_rect) = prev_hits.live_room {
        let _ = ui.interact(
            prev_rect,
            ui.id().with("raid_live_room_blocker"),
            Sense::click_and_drag(),
        );
    }

    let collab_map: HashMap<String, (PrimPath, bae_model::Time)> = if expanded && !peers.is_empty()
    {
        cx.resources
            .get::<bae_ui::presence::Collaborators>()
            .map(|cols| {
                cols.get()
                    .iter()
                    .filter_map(|c| Some((c.id.clone(), c.playhead.clone()?)))
                    .collect()
            })
            .unwrap_or_default()
    } else {
        HashMap::new()
    };

    #[cfg(test)]
    let mut toggle_btn_rect: Option<Rect> = None;
    #[cfg(test)]
    let mut header_rect_out: Option<Rect> = None;
    #[cfg(test)]
    let mut status_badge_rect_out: Option<Rect> = None;
    #[cfg(test)]
    let mut return_btn_rect_out: Option<Rect> = None;
    #[cfg(test)]
    let mut chip_rows_out: Vec<Vec<Rect>> = Vec::new();

    struct ChipDesc {
        peer_id: Option<String>,
        name: String,
        comp: Option<String>,
        status_text: String,
        status_color: Color32,
        dot_color: Color32,
        border_accent: Color32,
        caution: bool,
        playhead: Option<(PrimPath, bae_model::Time)>,
        busy_comp: Option<(Option<i32>, PrimPath)>,
    }

    let visual_rect = ui
        .scope_builder(egui::UiBuilder::new().max_rect(bounds), |ui| {
            ui.set_clip_rect(area);
            apply_hud_visuals(ui);
            ui.spacing_mut().item_spacing.y = 5.0 * ms;
            let header_h = top_pill_height(s);
            let inner_h = top_pill_inner_h(s);
            let font_px = 10.8 * s;

            let top_row_rect = ui
                .horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0 * ms;
                    let header_rect = egui::Frame::NONE
                        .fill(alpha_mul(glass_capsule_fill(), alpha_f))
                        .stroke(Stroke::new(1.0, alpha_mul(glass_border_color(), alpha_f)))
                        .corner_radius(header_h * 0.5)
                        .inner_margin(top_pill_margin(s))
                        .show(ui, |ui| {
                            ui.set_height(inner_h);
                            ui.spacing_mut().interact_size.y = inner_h;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.5 * s;
                                let (dr, _) =
                                    ui.allocate_exact_size(vec2(8.0 * s, inner_h), Sense::hover());
                                ui.painter().circle_filled(
                                    dr.center(),
                                    3.0 * s,
                                    alpha_mul(live_dot_color, alpha_f),
                                );

                                ui.label(
                                    egui::RichText::new(&comp_name)
                                        .size(font_px)
                                        .strong()
                                        .color(alpha_mul(TEXT_PRIMARY, alpha_f)),
                                );

                                paint_hairline_v(ui, inner_h * 0.58, alpha_f);

                                if show_online {
                                    let (er, _) = ui.allocate_exact_size(
                                        vec2(12.5 * s, inner_h),
                                        Sense::hover(),
                                    );
                                    paint_eye(
                                        ui.painter(),
                                        er.center(),
                                        11.5 * s,
                                        alpha_mul(TEXT_MUTED, alpha_f),
                                    );
                                }
                                let watch_color = if show_online {
                                    Color32::from_gray(214)
                                } else {
                                    live_dot_color
                                };
                                ui.label(
                                    egui::RichText::new(&online_label)
                                        .size(font_px - 0.3)
                                        .color(alpha_mul(watch_color, alpha_f)),
                                );

                                let (cr, chev_resp) = ui.allocate_exact_size(
                                    vec2(inner_h * 0.9, inner_h),
                                    if locked {
                                        Sense::hover()
                                    } else {
                                        Sense::click()
                                    },
                                );
                                if !locked {
                                    let tip = if expanded {
                                        tr("Collapse room card")
                                    } else {
                                        tr("Expand room card")
                                    };
                                    let chev_resp = chev_resp.on_hover_text(tip);
                                    if chev_resp.hovered() {
                                        ui.painter().circle_filled(
                                            cr.center(),
                                            inner_h * 0.44,
                                            hover_mist(),
                                        );
                                    }
                                    if chev_resp.clicked() {
                                        expanded = !expanded;
                                    }
                                }
                                #[cfg(test)]
                                {
                                    toggle_btn_rect = Some(cr);
                                }
                                let chev_col = alpha_mul(TEXT_MUTED, alpha_f);
                                if expanded {
                                    paint_chevron_up(ui.painter(), cr.center(), 7.5 * s, chev_col);
                                } else {
                                    paint_chevron_down(
                                        ui.painter(),
                                        cr.center(),
                                        7.5 * s,
                                        chev_col,
                                    );
                                }
                            });
                        })
                        .response
                        .rect;
                    #[cfg(test)]
                    {
                        header_rect_out = Some(header_rect);
                    }

                    // Viewport status badge: green when active comp has 0 open pins/regions,
                    // orange with count when unresolved markers exist. Click opens Annotations tab (0).
                    let badge_accent = if unresolved_count > 0 {
                        AMBER_ACCENT
                    } else {
                        LIVE_DOT_COLOR
                    };
                    let badge_label = if unresolved_count > 0 {
                        tr("{n} open").replace("{n}", &unresolved_count.to_string())
                    } else {
                        tr("Clear status").to_owned()
                    };
                    let badge_font = egui::FontId::proportional(font_px - 0.5);
                    let badge_fg = alpha_mul(
                        if unresolved_count > 0 {
                            Color32::from_rgb(255, 224, 178)
                        } else {
                            Color32::from_rgb(176, 240, 198)
                        },
                        alpha_f,
                    );
                    let badge_g = ui
                        .painter()
                        .layout_no_wrap(badge_label, badge_font, badge_fg);
                    let badge_w = badge_g.size().x + 22.0 * s;
                    let badge_rect = ui
                        .allocate_exact_size(
                            vec2(badge_w, header_h),
                            if locked {
                                Sense::hover()
                            } else {
                                Sense::click()
                            },
                        )
                        .1;
                    let hovered = !locked && badge_rect.hovered();
                    let bp = ui.painter();
                    let fill_a = if hovered { 54 } else { 34 };
                    bp.rect_filled(
                        badge_rect.rect,
                        header_h * 0.5,
                        alpha_mul(tinted_fill(badge_accent, fill_a), alpha_f),
                    );
                    bp.rect_stroke(
                        badge_rect.rect,
                        header_h * 0.5,
                        Stroke::new(
                            1.0,
                            alpha_mul(
                                tinted_fill(badge_accent, if hovered { 210 } else { 145 }),
                                alpha_f,
                            ),
                        ),
                        egui::StrokeKind::Inside,
                    );
                    bp.circle_filled(
                        pos2(badge_rect.rect.left() + 9.0 * s, badge_rect.rect.center().y),
                        3.0 * s,
                        alpha_mul(badge_accent, alpha_f),
                    );
                    bp.galley(
                        pos2(
                            badge_rect.rect.left() + 16.0 * s,
                            badge_rect.rect.center().y - badge_g.size().y * 0.5,
                        ),
                        badge_g,
                        badge_fg,
                    );
                    #[cfg(test)]
                    {
                        status_badge_rect_out = Some(badge_rect.rect);
                    }
                    let badge_box = badge_rect.rect;
                    if !locked && badge_rect.on_hover_text(tr("Annotations")).clicked() {
                        raid.set_active_tab(0);
                        cx.open_panel("collaborators");
                    }

                    let mut row_union = header_rect.union(badge_box);
                    if let Some(ref ret) = return_anchor {
                        let ret_label = format!("↩ {}", tr("Return"));
                        let ret_font = egui::FontId::proportional(font_px - 0.5);
                        let ret_fg = alpha_mul(Color32::from_rgb(196, 224, 255), alpha_f);
                        let ret_g = ui.painter().layout_no_wrap(ret_label, ret_font, ret_fg);
                        let ret_w = ret_g.size().x + 18.0 * s;
                        let ret_resp = ui
                            .allocate_exact_size(
                                vec2(ret_w, header_h),
                                if locked {
                                    Sense::hover()
                                } else {
                                    Sense::click()
                                },
                            )
                            .1;
                        let ret_hovered = !locked && ret_resp.hovered();
                        let rp = ui.painter();
                        rp.rect_filled(
                            ret_resp.rect,
                            header_h * 0.5,
                            alpha_mul(
                                tinted_fill(SLATE_ACCENT, if ret_hovered { 64 } else { 38 }),
                                alpha_f,
                            ),
                        );
                        rp.rect_stroke(
                            ret_resp.rect,
                            header_h * 0.5,
                            Stroke::new(
                                1.0,
                                alpha_mul(
                                    tinted_fill(SLATE_ACCENT, if ret_hovered { 220 } else { 155 }),
                                    alpha_f,
                                ),
                            ),
                            egui::StrokeKind::Inside,
                        );
                        rp.galley(ret_resp.rect.center() - ret_g.size() * 0.5, ret_g, ret_fg);
                        #[cfg(test)]
                        {
                            return_btn_rect_out = Some(ret_resp.rect);
                        }
                        let ret_box = ret_resp.rect;
                        if !locked {
                            let tip = tr("Return to {comp}")
                                .replace("{comp}", &raw_comp_name(cx.stage, &ret.comp_path));
                            if ret_resp.on_hover_text(tip).clicked()
                                && let Some(saved) = raid.mutate_draft(|d| d.return_anchor.take())
                            {
                                let inv = saved.to_goto_invocation();
                                cx.invoke_with(&inv.id, inv.params);
                            }
                        }
                        row_union = row_union.union(ret_box);
                    }

                    row_union
                })
                .inner;

            let mut union = top_row_rect;

            if expanded {
                let mut chips = Vec::with_capacity(peers.len() + 1);
                let full_local_comp = raw_comp_name(cx.stage, comp);
                let (local_st_color, local_st_text) = status_display(local_status.as_ref());
                let self_name = if !locked && return_anchor.is_some() {
                    format!("↩ {}", trim_chars(&local_name, 8))
                } else {
                    trim_chars(&local_name, 8)
                };
                chips.push(ChipDesc {
                    peer_id: None,
                    name: self_name,
                    comp: (!full_local_comp.is_empty()).then_some(full_local_comp),
                    status_text: local_st_text,
                    status_color: local_st_color,
                    dot_color: Color32::from_rgb(local_color[0], local_color[1], local_color[2]),
                    border_accent: local_st_color,
                    caution: false,
                    playhead: None,
                    busy_comp: None,
                });
                for (peer_id, peer_name, peer_rgb, peer_status) in &peers {
                    let (st_color, st_text) = status_display(peer_status.as_ref());
                    let caution = peer_status.as_ref().is_some_and(|st| st.caution);
                    let peer_color = Color32::from_rgb(peer_rgb[0], peer_rgb[1], peer_rgb[2]);
                    let busy_comp = peer_status
                        .as_ref()
                        .and_then(|st| st.busy_comp_path.as_deref())
                        .and_then(|p| PrimPath::new(p).ok())
                        .map(|p| (peer_status.as_ref().and_then(|st| st.busy_comp_ae_id), p));
                    let playhead = collab_map.get(peer_id).cloned();
                    let peer_comp_label = playhead
                        .as_ref()
                        .map(|(p, _)| p)
                        .or_else(|| busy_comp.as_ref().map(|(_, p)| p))
                        .map(|p| raw_comp_name(cx.stage, p))
                        .filter(|s| !s.is_empty());
                    chips.push(ChipDesc {
                        peer_id: Some(peer_id.clone()),
                        name: trim_chars(peer_name, 8),
                        comp: peer_comp_label,
                        status_text: st_text,
                        status_color: if caution { AMBER_ACCENT } else { st_color },
                        dot_color: peer_color,
                        border_accent: if caution { AMBER_ACCENT } else { peer_color },
                        caution,
                        playhead,
                        busy_comp,
                    });
                }

                let chip_font = 10.0 * ms;
                for chunk in chips.chunks(MAX_CHIPS_PER_ROW) {
                    #[cfg(test)]
                    let mut row_rects = Vec::with_capacity(chunk.len());
                    let row_resp = ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = vec2(5.0 * ms, 4.0 * ms);
                        for chip in chunk {
                            let is_self_return =
                                !locked && chip.peer_id.is_none() && return_anchor.is_some();
                            let can_jump_peer = !locked
                                && chip.peer_id.is_some()
                                && (chip.playhead.is_some() || chip.busy_comp.is_some());
                            let can_click = is_self_return || can_jump_peer;
                            let chip_key = chip.peer_id.as_deref().unwrap_or("__local__");
                            let (resp, marquee_active) = paint_room_chip(
                                ui,
                                chip_key,
                                &chip.name,
                                chip.comp.as_deref(),
                                &chip.status_text,
                                chip.status_color,
                                chip.dot_color,
                                chip.border_accent,
                                chip.caution,
                                can_click,
                                locked,
                                chip_font,
                                ms,
                                alpha_f,
                                now,
                            );
                            if marquee_active {
                                repaint.merge(RepaintNeed::Immediate);
                            }
                            #[cfg(test)]
                            row_rects.push(resp.rect);
                            union = union.union(resp.rect);
                            if is_self_return {
                                if resp
                                    .on_hover_text(tr("Click to return to your view"))
                                    .clicked()
                                    && let Some(saved) =
                                        raid.mutate_draft(|d| d.return_anchor.take())
                                {
                                    let inv = saved.to_goto_invocation();
                                    cx.invoke_with(&inv.id, inv.params);
                                }
                            } else if can_jump_peer {
                                let resp = resp.on_hover_text(tr("Click to jump to their view"));
                                if resp.clicked() {
                                    let anchor = if let Some((p_comp, p_time)) = &chip.playhead {
                                        Anchor::from_stage_paths(
                                            cx.stage,
                                            p_comp.clone(),
                                            None,
                                            None,
                                            Some(p_time.flicks()),
                                            None,
                                            None,
                                            None,
                                        )
                                    } else if let Some((b_ae_id, b_path)) = &chip.busy_comp {
                                        Anchor {
                                            comp_ae_id: *b_ae_id,
                                            comp_path: b_path.clone(),
                                            layer_ae_id: None,
                                            layer_path: None,
                                            property: None,
                                            time_flicks: None,
                                            viewport_pos: None,
                                            zoom: None,
                                            follow_peer: None,
                                        }
                                    } else {
                                        continue;
                                    };
                                    raid.mutate_draft(|d| {
                                        if d.return_anchor.is_none() {
                                            d.return_anchor = Some(Anchor::from_stage_paths(
                                                cx.stage,
                                                comp.clone(),
                                                None,
                                                None,
                                                Some(time_flicks),
                                                None,
                                                None,
                                                None,
                                            ));
                                        }
                                    });
                                    let inv = anchor.to_goto_invocation();
                                    cx.invoke_with(&inv.id, inv.params);
                                }
                            }
                        }
                    });
                    #[cfg(test)]
                    chip_rows_out.push(row_rects);
                    union = union.union(row_resp.response.rect);
                }
            }
            union
        })
        .inner;

    if !locked {
        if expanded != orig_expanded {
            raid.mutate_draft(|d| d.hud_room_expanded = expanded);
        }
        if prev_hits
            .live_room
            .is_none_or(|r| !rects_close(r, visual_rect))
        {
            repaint.merge(RepaintNeed::Immediate);
        }
    }

    LiveRoomResult {
        hit_rect: if locked { None } else { Some(visual_rect) },
        visual_rect: Some(visual_rect),
        #[cfg(test)]
        header_rect: header_rect_out,
        #[cfg(test)]
        status_badge_rect: status_badge_rect_out,
        #[cfg(test)]
        return_btn_rect: return_btn_rect_out,
        #[cfg(test)]
        toggle_btn: toggle_btn_rect,
        #[cfg(test)]
        chip_rows: chip_rows_out,
        repaint,
    }
}

fn raw_comp_name(stage: &bae_model::Stage, comp: &PrimPath) -> String {
    let raw = bae_motion::query::display_name_of(stage, comp);
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
        trimmed.to_owned()
    } else {
        comp.as_str()
            .rsplit('/')
            .next()
            .unwrap_or("Comp")
            .to_owned()
    }
}

fn truncate_to_width(
    painter: &egui::Painter,
    text: &str,
    font: egui::FontId,
    color: Color32,
    max_w: f32,
) -> std::sync::Arc<egui::Galley> {
    let full = painter.layout_no_wrap(text.to_owned(), font.clone(), color);
    if full.size().x <= max_w {
        return full;
    }
    let mut chars: Vec<char> = text.chars().collect();
    while chars.len() > 1 {
        chars.pop();
        let candidate = format!("{}…", chars.iter().collect::<String>());
        let g = painter.layout_no_wrap(candidate, font.clone(), color);
        if g.size().x <= max_w {
            return g;
        }
    }
    painter.layout_no_wrap("…".to_owned(), font, color)
}

#[allow(clippy::too_many_arguments)]
fn paint_room_chip(
    ui: &mut egui::Ui,
    chip_key: &str,
    name: &str,
    comp: Option<&str>,
    status_text: &str,
    status_color: Color32,
    dot_color: Color32,
    border_accent: Color32,
    caution: bool,
    clickable: bool,
    locked: bool,
    font_px: f32,
    scale: f32,
    alpha_f: f32,
    now: i64,
) -> (egui::Response, bool) {
    let font = egui::FontId::proportional(font_px);
    let prefix_fg = alpha_mul(
        if caution {
            Color32::from_rgb(255, 224, 178)
        } else {
            Color32::from_gray(228)
        },
        alpha_f,
    );
    let status_fg = alpha_mul(status_color, alpha_f);
    let sep = " · ";
    let p_measure = ui.painter();

    let name_g = p_measure.layout_no_wrap(format!("{name}{sep}"), font.clone(), prefix_fg);
    let sep_g = p_measure.layout_no_wrap(sep.to_owned(), font.clone(), prefix_fg);
    let status_g = p_measure.layout_no_wrap(status_text.to_owned(), font.clone(), status_fg);

    let comp_clean = comp.filter(|c| !c.is_empty());
    let max_comp_w = MAX_COMP_SLOT_W * scale;
    let full_comp_g =
        comp_clean.map(|c| p_measure.layout_no_wrap(c.to_owned(), font.clone(), prefix_fg));
    let comp_truncated = full_comp_g
        .as_ref()
        .is_some_and(|g| g.size().x > max_comp_w);
    let comp_slot_w = full_comp_g
        .as_ref()
        .map_or(0.0, |g| g.size().x.min(max_comp_w));
    let mid_sep_w = if comp_clean.is_some() {
        sep_g.size().x
    } else {
        0.0
    };

    let pad_x = 7.0 * scale;
    let dot_space = 9.0 * scale;
    let h = (20.0 * scale).max(18.0);
    let content_w = name_g.size().x + comp_slot_w + mid_sep_w + status_g.size().x;
    let w = content_w + pad_x * 2.0 + dot_space;
    let sense = if clickable && !locked {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), sense);
    let hovered = !locked && resp.hovered();

    let fill = if caution {
        tinted_fill(AMBER_ACCENT, if hovered && clickable { 56 } else { 38 })
    } else if hovered && clickable {
        Color32::from_rgba_unmultiplied(26, 29, 38, 224)
    } else {
        glass_capsule_fill()
    };
    let border = if caution {
        tinted_fill(AMBER_ACCENT, 150)
    } else if hovered && clickable {
        tinted_fill(border_accent, 145)
    } else {
        glass_border_color()
    };

    let p = ui.painter();
    p.rect_filled(rect, h * 0.5, alpha_mul(fill, alpha_f));
    p.rect_stroke(
        rect,
        h * 0.5,
        Stroke::new(1.0, alpha_mul(border, alpha_f)),
        egui::StrokeKind::Inside,
    );
    p.circle_filled(
        pos2(rect.left() + pad_x + 2.5 * scale, rect.center().y),
        2.8 * scale,
        alpha_mul(dot_color, alpha_f),
    );

    let mut x = rect.left() + pad_x + dot_space;
    let cy = rect.center().y;
    p.galley(
        pos2(x, cy - name_g.size().y * 0.5),
        name_g.clone(),
        prefix_fg,
    );
    x += name_g.size().x;

    let mut marquee_active = false;
    let marquee_id = egui::Id::new(("raid_chip_marquee", chip_key));
    if let (Some(c_text), Some(full_g)) = (comp_clean, full_comp_g) {
        let slot_rect = Rect::from_min_size(pos2(x, rect.top()), vec2(comp_slot_w, h));
        if comp_truncated && hovered {
            let start_ms = ui
                .ctx()
                .data_mut(|d| *d.get_temp_mut_or_insert_with(marquee_id, || now));
            let elapsed_s = now.saturating_sub(start_ms).max(0) as f32 / 1_000.0;
            let overflow = (full_g.size().x - comp_slot_w).max(0.0);
            let travel_s = (overflow / MARQUEE_SPEED_PX_S).max(0.1);
            let cycle = 2.0 * (MARQUEE_PAUSE_S + travel_s);
            let phase = elapsed_s.rem_euclid(cycle);
            let offset = if phase < MARQUEE_PAUSE_S {
                0.0
            } else if phase < MARQUEE_PAUSE_S + travel_s {
                ((phase - MARQUEE_PAUSE_S) / travel_s) * overflow
            } else if phase < 2.0 * MARQUEE_PAUSE_S + travel_s {
                overflow
            } else {
                (1.0 - (phase - 2.0 * MARQUEE_PAUSE_S - travel_s) / travel_s) * overflow
            };
            p.with_clip_rect(slot_rect).galley(
                pos2(x - offset, cy - full_g.size().y * 0.5),
                full_g,
                prefix_fg,
            );
            marquee_active = true;
        } else {
            ui.ctx().data_mut(|d| d.remove::<i64>(marquee_id));
            let shown_g = if comp_truncated {
                truncate_to_width(p, c_text, font, prefix_fg, comp_slot_w)
            } else {
                full_g
            };
            p.with_clip_rect(slot_rect).galley(
                pos2(x, cy - shown_g.size().y * 0.5),
                shown_g,
                prefix_fg,
            );
        }
        x += comp_slot_w;
        p.galley(pos2(x, cy - sep_g.size().y * 0.5), sep_g.clone(), prefix_fg);
        x += sep_g.size().x;
    } else {
        ui.ctx().data_mut(|d| d.remove::<i64>(marquee_id));
    }

    p.galley(pos2(x, cy - status_g.size().y * 0.5), status_g, status_fg);
    (resp, marquee_active)
}
