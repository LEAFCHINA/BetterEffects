//! Top-right frosted-glass HUD capsule (restore, locked, collapsed, expanded) and popovers.

use bae_model::PrimPath;
use bae_raid::{Anchor, ChatHotkey, PingTrigger, ReviewRoundInfo, StatusSlot, WheelSlice};
use bae_ui::{PanelContext, tr};
use egui::{Color32, Key, Modifiers, Rect, Sense, Stroke, pos2, vec2};

use crate::common::{
    AMBER_ACCENT, DANGER_ACCENT, LIVE_DOT_COLOR, PIN_COLOR, SLATE_ACCENT, VIOLET_ACCENT,
    ime_active_or_consume_enter, is_comp_caution_active, platform_hotkey_label, status_display,
};
use crate::resource::{RaidUi, RaidUiAction};
use crate::viewer::style::{
    TEXT_MUTED, TEXT_PRIMARY, TOP_MARGIN, TOP_RIGHT_MARGIN, annotation_opacity, apply_hud_visuals,
    danmaku_opacity, danmaku_scale, glass_border_color, glass_capsule_fill,
    glass_popover_border_color, glass_popover_fill, hud_action_pill, hud_dropdown_trigger,
    hud_flat_toggle, hud_icon_button, hud_scale, hud_section_header, hud_slider_row, paint_close_x,
    paint_eye, paint_eye_off, paint_hairline_h, paint_hairline_v, paint_minus, paint_padlock,
    paint_plus, tinted_fill, top_pill_height, top_pill_inner_h, top_pill_margin,
};
use crate::viewer::{RepaintNeed, ViewerOverlayHitRects, rects_close};

pub(super) struct HudCapsuleResult {
    pub bar_rect: Option<Rect>,
    pub status_menu: Option<Rect>,
    pub round_menu: Option<Rect>,
    pub settings_menu: Option<Rect>,
    pub lock_btn: Option<Rect>,
    #[cfg(test)]
    pub collapse_btn: Option<Rect>,
    #[cfg(test)]
    pub hide_btn: Option<Rect>,
    pub consumed_esc: bool,
    pub repaint: RepaintNeed,
}

/// Render the tiny Zen-mode restore pill in the top-right corner while `hud_hidden` is true.
pub(super) fn paint_restore_pill(
    ui: &mut egui::Ui,
    raid: &RaidUi,
    prefs: &bae_raid::RaidPrefs,
    area: Rect,
    follow_bar_height: f32,
    prev_bar: Option<Rect>,
) -> (Option<Rect>, RepaintNeed) {
    let s = hud_scale(prefs);
    let top_h = top_pill_height(s);
    let inner_h = top_pill_inner_h(s);
    let margin = top_pill_margin(s);
    let top = area.top() + follow_bar_height + TOP_MARGIN;
    if top + top_h > area.bottom() {
        return (None, RepaintNeed::None);
    }
    if let Some(prev) = prev_bar {
        let _ = ui.interact(
            prev,
            ui.id().with("raid_hud_restore_blocker"),
            Sense::click_and_drag(),
        );
    }
    let right_edge = area.right() - TOP_RIGHT_MARGIN;
    let bounds = Rect::from_min_max(
        pos2(area.left() + 10.0, top),
        pos2(right_edge.max(area.left() + 60.0), top + top_h),
    );
    let bar_rect = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(bounds)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
            |ui| {
                ui.set_clip_rect(area);
                apply_hud_visuals(ui);
                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(16, 18, 24, 176))
                    .stroke(Stroke::new(1.0, glass_border_color()))
                    .corner_radius(top_h * 0.5)
                    .inner_margin(margin)
                    .show(ui, |ui| {
                        ui.set_height(inner_h);
                        ui.spacing_mut().interact_size.y = inner_h;
                        let resp = hud_icon_button(
                            ui,
                            vec2(inner_h, inner_h),
                            false,
                            SLATE_ACCENT,
                            tr("Show Raid HUD"),
                            |painter, rect, color| {
                                paint_eye(painter, rect.center(), 11.5 * s, color)
                            },
                        );
                        if resp.clicked() {
                            raid.mutate_draft(|d| d.hud_hidden = false);
                        }
                    })
                    .response
                    .rect
            },
        )
        .inner;
    let repaint = if prev_bar.is_none_or(|r| !rects_close(r, bar_rect)) {
        RepaintNeed::Immediate
    } else {
        RepaintNeed::None
    };
    (Some(bar_rect), repaint)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_hud_capsule(
    ui: &mut egui::Ui,
    cx: &PanelContext<'_>,
    raid: &RaidUi,
    prefs: &bae_raid::RaidPrefs,
    area: Rect,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    time_flicks: i64,
    follow_bar_height: f32,
    rounds: &[ReviewRoundInfo],
    active_round: u32,
    viewing_round: u32,
    is_archived: bool,
    prev_hits: &ViewerOverlayHitRects,
) -> HudCapsuleResult {
    let s = hud_scale(prefs);
    let ms = s.min(1.4);
    let locked = prefs.hud_locked;
    let top_h = top_pill_height(s);
    let inner_h = top_pill_inner_h(s);
    let margin = top_pill_margin(s);
    let top = area.top() + follow_bar_height + TOP_MARGIN;
    if top + top_h > area.bottom() {
        return HudCapsuleResult {
            bar_rect: None,
            status_menu: None,
            round_menu: None,
            settings_menu: None,
            lock_btn: None,
            #[cfg(test)]
            collapse_btn: None,
            #[cfg(test)]
            hide_btn: None,
            consumed_esc: false,
            repaint: RepaintNeed::None,
        };
    }

    let (local_status, local_has_support, local_ticket_id, badge_count, has_urgent) = raid
        .read_state(|st| {
            let ticket_id = st
                .local_wire
                .active_support
                .as_ref()
                .map(|w| w.ticket_id.clone());
            let urgent = st.active_ready_check.is_some()
                || st.active_summon.is_some()
                || !st.plugin_report.required_missing.is_empty()
                || !st.active_support_tickets().is_empty();
            (
                st.local_wire.status.clone(),
                st.local_has_active_support(),
                ticket_id,
                st.total_badge_count(),
                urgent,
            )
        });
    let (
        orig_status_open,
        orig_support_open,
        orig_support_text,
        orig_round_open,
        orig_settings_open,
        orig_next_label,
    ) = raid.read_draft(|d| {
        (
            d.hud_status_menu_open,
            d.hud_support_open,
            d.hud_support_text.clone(),
            d.hud_round_menu_open,
            d.hud_settings_menu_open,
            d.round_next_label.clone(),
        )
    });
    let mut status_menu_open = orig_status_open;
    let mut support_open = orig_support_open;
    let mut support_text = orig_support_text.clone();
    let mut round_menu_open = orig_round_open;
    let mut settings_menu_open = orig_settings_open;
    let mut next_label = orig_next_label.clone();

    let mut consumed_esc = false;
    let mut repaint = RepaintNeed::None;
    if !locked
        && (status_menu_open || round_menu_open || settings_menu_open)
        && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        status_menu_open = false;
        support_open = false;
        round_menu_open = false;
        settings_menu_open = false;
        consumed_esc = true;
    }

    let right_edge = area.right() - TOP_RIGHT_MARGIN;
    let capsule_bounds = Rect::from_min_max(
        pos2(area.left() + 10.0, top),
        pos2(right_edge.max(area.left() + 120.0), top + top_h),
    );

    if locked {
        if let Some(prev_lock) = prev_hits.lock_btn {
            let _ = ui.interact(
                prev_lock,
                ui.id().with("raid_hud_lock_btn_blocker"),
                Sense::click_and_drag(),
            );
        }
        let lock_size = vec2(top_h + 4.0 * s, top_h);
        let lock_rect = ui
            .scope_builder(
                egui::UiBuilder::new()
                    .max_rect(capsule_bounds)
                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
                |ui| {
                    ui.set_clip_rect(area);
                    let (lock_r, lock_resp) = ui.allocate_exact_size(lock_size, Sense::click());
                    let lock_resp = lock_resp.on_hover_text(tr("Unlock HUD"));
                    let p = ui.painter();
                    let bg_a = if lock_resp.hovered() { 76 } else { 48 };
                    p.rect_filled(lock_r, top_h * 0.5, tinted_fill(AMBER_ACCENT, bg_a));
                    p.rect_stroke(
                        lock_r,
                        top_h * 0.5,
                        Stroke::new(1.0, tinted_fill(AMBER_ACCENT, 165)),
                        egui::StrokeKind::Inside,
                    );
                    paint_padlock(
                        p,
                        lock_r.center(),
                        12.0 * s,
                        Color32::from_rgb(255, 224, 178),
                        true,
                    );
                    if lock_resp.clicked() {
                        let mut next = prefs.clone();
                        next.hud_locked = false;
                        raid.push_action(RaidUiAction::SavePrefs(next));
                    }
                    lock_r
                },
            )
            .inner;

        if prev_hits
            .lock_btn
            .is_none_or(|r| !rects_close(r, lock_rect))
        {
            repaint.merge(RepaintNeed::Immediate);
        }
        return HudCapsuleResult {
            bar_rect: Some(lock_rect),
            status_menu: None,
            round_menu: None,
            settings_menu: None,
            lock_btn: Some(lock_rect),
            #[cfg(test)]
            collapse_btn: None,
            #[cfg(test)]
            hide_btn: None,
            consumed_esc: false,
            repaint,
        };
    }

    if let Some(prev_bar) = prev_hits.hud_bar {
        let _ = ui.interact(
            prev_bar,
            ui.id().with("raid_hud_bar_blocker"),
            Sense::click_and_drag(),
        );
    }

    let glass_border = Stroke::new(1.0, glass_border_color());
    let popover_border = Stroke::new(1.0, glass_popover_border_color());
    let (status_color, status_text) = status_display(local_status.as_ref());
    let round_text = if is_archived {
        format!("V{viewing_round} · {}", tr("Read-only"))
    } else {
        format!("V{viewing_round}")
    };

    let mut lock_btn_rect: Option<Rect> = None;
    let mut hide_now = false;
    #[cfg(test)]
    let mut collapse_btn_rect: Option<Rect> = None;
    #[cfg(test)]
    let mut hide_btn_rect: Option<Rect> = None;

    let bar_rect = ui
        .scope_builder(
            egui::UiBuilder::new()
                .max_rect(capsule_bounds)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
            |ui| {
                ui.set_clip_rect(area);
                apply_hud_visuals(ui);
                let font_px = 10.8 * s;
                egui::Frame::NONE
                    .fill(glass_capsule_fill())
                    .stroke(glass_border)
                    .corner_radius(top_h * 0.5)
                    .inner_margin(margin)
                    .show(ui, |ui| {
                        ui.set_height(inner_h);
                        ui.spacing_mut().interact_size.y = inner_h;
                        ui.spacing_mut().item_spacing.x = 2.5 * s;

                        let toggle_resp = hud_icon_button(
                            ui,
                            vec2(inner_h, inner_h),
                            false,
                            SLATE_ACCENT,
                            if prefs.hud_expanded {
                                tr("Collapse Raid HUD")
                            } else {
                                tr("Expand Raid HUD")
                            },
                            |painter, rect, color| {
                                if prefs.hud_expanded {
                                    paint_minus(painter, rect.center(), 10.0 * s, color)
                                } else {
                                    paint_plus(painter, rect.center(), 10.0 * s, color)
                                }
                            },
                        );
                        if !prefs.hud_expanded && (badge_count > 0 || has_urgent) {
                            let dot_color = if has_urgent {
                                DANGER_ACCENT
                            } else {
                                SLATE_ACCENT
                            };
                            ui.painter().circle_filled(
                                pos2(
                                    toggle_resp.rect.right() - 3.0 * s,
                                    toggle_resp.rect.top() + 3.0 * s,
                                ),
                                2.8 * s,
                                dot_color,
                            );
                        }
                        #[cfg(test)]
                        {
                            collapse_btn_rect = Some(toggle_resp.rect);
                        }
                        if toggle_resp.clicked() {
                            let mut next = prefs.clone();
                            next.hud_expanded = !prefs.hud_expanded;
                            status_menu_open = false;
                            support_open = false;
                            round_menu_open = false;
                            settings_menu_open = false;
                            raid.push_action(RaidUiAction::SavePrefs(next));
                        }

                        let lock_resp = hud_icon_button(
                            ui,
                            vec2(inner_h, inner_h),
                            false,
                            AMBER_ACCENT,
                            tr("Lock HUD (click-through)"),
                            |painter, rect, color| {
                                paint_padlock(painter, rect.center(), 11.0 * s, color, false)
                            },
                        );
                        lock_btn_rect = Some(lock_resp.rect);
                        if lock_resp.clicked() {
                            let mut next = prefs.clone();
                            next.hud_locked = true;
                            status_menu_open = false;
                            support_open = false;
                            round_menu_open = false;
                            settings_menu_open = false;
                            raid.push_action(RaidUiAction::SavePrefs(next));
                        }

                        let hide_resp = hud_icon_button(
                            ui,
                            vec2(inner_h, inner_h),
                            false,
                            SLATE_ACCENT,
                            tr("Hide HUD"),
                            |painter, rect, color| {
                                paint_eye_off(painter, rect.center(), 11.0 * s, color)
                            },
                        );
                        #[cfg(test)]
                        {
                            hide_btn_rect = Some(hide_resp.rect);
                        }
                        if hide_resp.clicked() {
                            hide_now = true;
                            status_menu_open = false;
                            support_open = false;
                            round_menu_open = false;
                            settings_menu_open = false;
                        }

                        if !prefs.hud_expanded {
                            return;
                        }

                        paint_hairline_v(ui, inner_h * 0.58, 1.0);

                        if hud_flat_toggle(
                            ui,
                            tr("HUD Settings"),
                            settings_menu_open,
                            VIOLET_ACCENT,
                            font_px,
                            inner_h,
                            s,
                        )
                        .on_hover_text(tr("Raid HUD Settings"))
                        .clicked()
                        {
                            settings_menu_open = !settings_menu_open;
                            status_menu_open = false;
                            support_open = false;
                            round_menu_open = false;
                        }

                        let sound_tip = if prefs.mute {
                            tr("Unmute chimes")
                        } else {
                            tr("Mute chimes")
                        };
                        if hud_flat_toggle(
                            ui,
                            tr("HUD Sound"),
                            !prefs.mute,
                            LIVE_DOT_COLOR,
                            font_px,
                            inner_h,
                            s,
                        )
                        .on_hover_text(sound_tip)
                        .clicked()
                        {
                            let mut next = prefs.clone();
                            next.mute = !next.mute;
                            raid.push_action(RaidUiAction::SavePrefs(next));
                        }

                        let dm_tip = if prefs.show_danmaku {
                            tr("Hide danmaku")
                        } else {
                            tr("Show danmaku")
                        };
                        if hud_flat_toggle(
                            ui,
                            tr("Danmaku"),
                            prefs.show_danmaku,
                            SLATE_ACCENT,
                            font_px,
                            inner_h,
                            s,
                        )
                        .on_hover_text(dm_tip)
                        .clicked()
                        {
                            let mut next = prefs.clone();
                            next.show_danmaku = !next.show_danmaku;
                            raid.push_action(RaidUiAction::SavePrefs(next));
                        }

                        let pins_tip = if prefs.show_pins_overlay {
                            tr("Hide spatial pins")
                        } else {
                            tr("Show spatial pins")
                        };
                        if hud_flat_toggle(
                            ui,
                            tr("HUD Pins"),
                            prefs.show_pins_overlay,
                            PIN_COLOR,
                            font_px,
                            inner_h,
                            s,
                        )
                        .on_hover_text(pins_tip)
                        .clicked()
                        {
                            let mut next = prefs.clone();
                            next.show_pins_overlay = !next.show_pins_overlay;
                            raid.push_action(RaidUiAction::SavePrefs(next));
                        }

                        paint_hairline_v(ui, inner_h * 0.58, 1.0);

                        let round_color = if is_archived {
                            AMBER_ACCENT
                        } else {
                            Color32::from_gray(232)
                        };
                        if hud_dropdown_trigger(
                            ui,
                            &round_text,
                            round_menu_open,
                            round_color,
                            font_px,
                            inner_h,
                            s,
                        )
                        .on_hover_text(tr("Review rounds"))
                        .clicked()
                        {
                            round_menu_open = !round_menu_open;
                            status_menu_open = false;
                            support_open = false;
                            settings_menu_open = false;
                        }

                        paint_hairline_v(ui, inner_h * 0.58, 1.0);

                        if hud_dropdown_trigger(
                            ui,
                            &status_text,
                            status_menu_open,
                            TEXT_PRIMARY,
                            font_px,
                            inner_h,
                            s,
                        )
                        .on_hover_text(tr("Current status"))
                        .clicked()
                        {
                            status_menu_open = !status_menu_open;
                            if !status_menu_open {
                                support_open = false;
                            }
                            round_menu_open = false;
                            settings_menu_open = false;
                        }
                        let (dot_r, _) =
                            ui.allocate_exact_size(vec2(7.0 * s, inner_h), Sense::hover());
                        ui.painter()
                            .circle_filled(dot_r.center(), 2.9 * s, status_color);
                    })
                    .response
                    .rect
            },
        )
        .inner;

    if prev_hits.hud_bar.is_none_or(|r| !rects_close(r, bar_rect)) {
        repaint.merge(RepaintNeed::Immediate);
    }

    if !prefs.hud_expanded {
        status_menu_open = false;
        support_open = false;
        round_menu_open = false;
        settings_menu_open = false;
    }

    let mut status_menu_rect = None;
    let mut round_menu_rect = None;
    let mut settings_menu_rect = None;
    let menu_top = bar_rect.bottom() + 6.0;
    let menu_font = 11.0 * ms;
    let menu_right = bar_rect.right();

    if status_menu_open {
        let (rect, menu_repaint) = paint_status_menu(
            ui,
            cx,
            raid,
            area,
            comp,
            comp_ae_id,
            time_flicks,
            local_status.as_ref(),
            local_has_support,
            local_ticket_id.as_deref(),
            status_color,
            &status_text,
            &mut support_open,
            &mut support_text,
            &mut status_menu_open,
            menu_right,
            menu_top,
            menu_font,
            ms,
            popover_border,
            prev_hits.hud_status_menu,
        );
        repaint.merge(menu_repaint);
        status_menu_rect = Some(rect);
    } else if round_menu_open {
        let (rect, menu_repaint) = paint_round_menu(
            ui,
            raid,
            area,
            comp,
            comp_ae_id,
            rounds,
            active_round,
            viewing_round,
            is_archived,
            &mut next_label,
            &mut round_menu_open,
            menu_right,
            menu_top,
            menu_font,
            ms,
            popover_border,
            prev_hits.hud_round_menu,
        );
        repaint.merge(menu_repaint);
        round_menu_rect = Some(rect);
    } else if settings_menu_open {
        let (rect, menu_repaint, settings_hide) = paint_settings_menu(
            ui,
            raid,
            prefs,
            area,
            menu_right,
            menu_top,
            menu_font,
            ms,
            popover_border,
            prev_hits.hud_settings_menu,
        );
        if settings_hide {
            hide_now = true;
            settings_menu_open = false;
        }
        repaint.merge(menu_repaint);
        settings_menu_rect = Some(rect);
    }

    if hide_now
        || status_menu_open != orig_status_open
        || support_open != orig_support_open
        || support_text != orig_support_text
        || round_menu_open != orig_round_open
        || settings_menu_open != orig_settings_open
        || next_label != orig_next_label
    {
        raid.mutate_draft(|d| {
            if hide_now {
                d.hud_hidden = true;
                d.close_transient_overlays();
            }
            d.hud_status_menu_open = status_menu_open;
            d.hud_support_open = support_open;
            d.hud_support_text = support_text;
            d.hud_round_menu_open = round_menu_open;
            d.hud_settings_menu_open = settings_menu_open;
            if status_menu_open || round_menu_open || settings_menu_open {
                d.hud_reminders_open = false;
                d.hud_missing_plugins_open = false;
            }
            if !settings_menu_open {
                d.settings_slices_draft = None;
            }
            d.round_next_label = next_label;
        });
    }

    HudCapsuleResult {
        bar_rect: Some(bar_rect),
        status_menu: status_menu_rect,
        round_menu: round_menu_rect,
        settings_menu: settings_menu_rect,
        lock_btn: lock_btn_rect,
        #[cfg(test)]
        collapse_btn: collapse_btn_rect,
        #[cfg(test)]
        hide_btn: hide_btn_rect,
        consumed_esc,
        repaint,
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_status_menu(
    ui: &mut egui::Ui,
    cx: &PanelContext<'_>,
    raid: &RaidUi,
    area: Rect,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    time_flicks: i64,
    local_status: Option<&StatusSlot>,
    local_has_support: bool,
    local_ticket_id: Option<&str>,
    status_color: Color32,
    status_text: &str,
    support_open: &mut bool,
    support_text: &mut String,
    status_menu_open: &mut bool,
    menu_right: f32,
    menu_top: f32,
    menu_font: f32,
    ms: f32,
    popover_border: Stroke,
    prev_rect: Option<Rect>,
) -> (Rect, RepaintNeed) {
    let menu_w = (264.0 * ms).min((area.width() - 20.0).max(170.0));
    let min_x = (menu_right - menu_w).max(area.left() + 10.0);
    let bounds = Rect::from_min_size(
        pos2(min_x, menu_top),
        vec2(menu_w, (area.bottom() - menu_top - 10.0).max(96.0)),
    );
    if let Some(prev) = prev_rect {
        let _ = ui.interact(
            prev,
            ui.id().with("raid_hud_status_menu_blocker"),
            Sense::click_and_drag(),
        );
    }
    let actual = ui
        .scope_builder(egui::UiBuilder::new().max_rect(bounds), |ui| {
            ui.set_clip_rect(area);
            apply_hud_visuals(ui);
            egui::Frame::NONE
                .fill(glass_popover_fill())
                .stroke(popover_border)
                .corner_radius(10.0 * ms)
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0 * ms;
                    let is_manual = local_status.is_some_and(|st| !st.auto);
                    let caution_on = is_comp_caution_active(local_status, Some(comp), comp_ae_id);
                    ui.horizontal(|ui| {
                        let badge = if is_manual {
                            tr("Manual")
                        } else {
                            tr("Auto-detected")
                        };
                        let (dr, _) =
                            ui.allocate_exact_size(vec2(7.0 * ms, 12.0 * ms), Sense::hover());
                        ui.painter()
                            .circle_filled(dr.center(), 3.2 * ms, status_color);
                        ui.label(
                            egui::RichText::new(format!("{badge}: {status_text}"))
                                .size(menu_font)
                                .color(TEXT_PRIMARY),
                        );
                        if is_manual
                            && hud_action_pill(ui, tr("Clear"), false, SLATE_ACCENT, menu_font, ms)
                                .clicked()
                        {
                            raid.push_action(RaidUiAction::SetStatus { status: None });
                        }
                    });
                    paint_hairline_h(ui, 1.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0 * ms, 6.0 * ms);
                        if hud_action_pill(
                            ui,
                            tr("Hold this comp"),
                            caution_on,
                            AMBER_ACCENT,
                            menu_font,
                            ms,
                        )
                        .clicked()
                        {
                            let comp_anchor = Anchor::from_stage_paths(
                                cx.stage,
                                comp.clone(),
                                None,
                                None,
                                Some(time_flicks),
                                None,
                                None,
                                None,
                            );
                            raid.push_action(RaidUiAction::SetCautionComp {
                                comp: Some(comp_anchor),
                                active: !caution_on,
                            });
                        }
                        if local_has_support {
                            if hud_action_pill(
                                ui,
                                tr("Complete support"),
                                true,
                                LIVE_DOT_COLOR,
                                menu_font,
                                ms,
                            )
                            .clicked()
                                && let Some(tid) = local_ticket_id
                            {
                                raid.push_action(RaidUiAction::CompleteSupport {
                                    ticket_id: tid.to_owned(),
                                });
                                *support_open = false;
                                *status_menu_open = false;
                            }
                        } else if hud_action_pill(
                            ui,
                            tr("Need help"),
                            *support_open,
                            DANGER_ACCENT,
                            menu_font,
                            ms,
                        )
                        .clicked()
                        {
                            *support_open = !*support_open;
                        }
                    });

                    if !local_has_support && *support_open {
                        paint_hairline_h(ui, 0.8);
                        ui.horizontal(|ui| {
                            let input_resp = ui.add(
                                egui::TextEdit::singleline(support_text)
                                    .font(egui::FontId::proportional(menu_font))
                                    .hint_text(tr("What do you need help with?"))
                                    .desired_width((ui.available_width() - 60.0 * ms).max(90.0)),
                            );
                            let send_clicked =
                                hud_action_pill(ui, tr("Send"), true, DANGER_ACCENT, menu_font, ms)
                                    .clicked();
                            let enter = ime_active_or_consume_enter(ui, &input_resp, false);
                            if send_clicked || enter {
                                let msg = if support_text.trim().is_empty() {
                                    tr("Need help").to_owned()
                                } else {
                                    support_text.trim().to_owned()
                                };
                                let anchor = crate::viewer::support::support_anchor(
                                    cx.stage,
                                    comp,
                                    time_flicks,
                                );
                                raid.push_action(RaidUiAction::OpenSupport {
                                    message: msg,
                                    anchor,
                                });
                                support_text.clear();
                                *support_open = false;
                                *status_menu_open = false;
                            }
                        });
                    }
                })
                .response
                .rect
        })
        .inner;
    let repaint = if prev_rect.is_none_or(|r| !rects_close(r, actual)) {
        RepaintNeed::Immediate
    } else {
        RepaintNeed::None
    };
    (actual, repaint)
}

#[allow(clippy::too_many_arguments)]
fn paint_round_menu(
    ui: &mut egui::Ui,
    raid: &RaidUi,
    area: Rect,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    rounds: &[ReviewRoundInfo],
    active_round: u32,
    viewing_round: u32,
    is_archived: bool,
    next_label: &mut String,
    round_menu_open: &mut bool,
    menu_right: f32,
    menu_top: f32,
    menu_font: f32,
    ms: f32,
    popover_border: Stroke,
    prev_rect: Option<Rect>,
) -> (Rect, RepaintNeed) {
    let menu_w = (264.0 * ms).min((area.width() - 20.0).max(170.0));
    let min_x = (menu_right - menu_w).max(area.left() + 10.0);
    let bounds = Rect::from_min_size(
        pos2(min_x, menu_top),
        vec2(menu_w, (area.bottom() - menu_top - 10.0).max(120.0)),
    );
    if let Some(prev) = prev_rect {
        let _ = ui.interact(
            prev,
            ui.id().with("raid_hud_round_menu_blocker"),
            Sense::click_and_drag(),
        );
    }
    let actual = ui
        .scope_builder(egui::UiBuilder::new().max_rect(bounds), |ui| {
            ui.set_clip_rect(area);
            apply_hud_visuals(ui);
            egui::Frame::NONE
                .fill(glass_popover_fill())
                .stroke(popover_border)
                .corner_radius(10.0 * ms)
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 5.0 * ms;
                    ui.label(
                        egui::RichText::new(tr("Review rounds"))
                            .size(menu_font)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    paint_hairline_h(ui, 1.0);
                    for r in rounds {
                        let status_suffix = if r.archived {
                            format!(" · {}", tr("Archived"))
                        } else if r.round == active_round {
                            format!(" · {}", tr("Current"))
                        } else {
                            String::new()
                        };
                        let text = format!("{}{status_suffix}", r.label);
                        let accent = if r.archived {
                            AMBER_ACCENT
                        } else {
                            SLATE_ACCENT
                        };
                        if hud_action_pill(
                            ui,
                            &text,
                            r.round == viewing_round,
                            accent,
                            menu_font,
                            ms,
                        )
                        .clicked()
                        {
                            let next_sel = (r.round != active_round).then_some(r.round);
                            raid.mutate_draft(|d| d.set_viewing_round(comp, comp_ae_id, next_sel));
                            *round_menu_open = false;
                        }
                    }
                    paint_hairline_h(ui, 1.0);
                    if is_archived {
                        let label =
                            tr("Back to current V{n}").replace("{n}", &active_round.to_string());
                        if hud_action_pill(ui, &label, true, SLATE_ACCENT, menu_font, ms).clicked()
                        {
                            raid.mutate_draft(|d| d.set_viewing_round(comp, comp_ae_id, None));
                            *round_menu_open = false;
                        }
                    } else {
                        let next_round = active_round.saturating_add(1);
                        ui.add(
                            egui::TextEdit::singleline(next_label)
                                .font(egui::FontId::proportional(menu_font))
                                .hint_text(tr("Next label (optional)"))
                                .desired_width(f32::INFINITY),
                        );
                        let btn_label = tr("Archive V{n} -> V{next}")
                            .replace("{n}", &active_round.to_string())
                            .replace("{next}", &next_round.to_string());
                        if hud_action_pill(ui, &btn_label, true, LIVE_DOT_COLOR, menu_font, ms)
                            .clicked()
                        {
                            let label = if next_label.trim().is_empty() {
                                format!("V{next_round}")
                            } else {
                                next_label.trim().to_owned()
                            };
                            raid.push_action(RaidUiAction::ArchiveRoundAndAdvance {
                                comp_ae_id,
                                comp_path: comp.clone(),
                                current_round: active_round,
                                next_label: label,
                            });
                            next_label.clear();
                            raid.mutate_draft(|d| d.set_viewing_round(comp, comp_ae_id, None));
                            *round_menu_open = false;
                        }
                    }
                })
                .response
                .rect
        })
        .inner;
    let repaint = if prev_rect.is_none_or(|r| !rects_close(r, actual)) {
        RepaintNeed::Immediate
    } else {
        RepaintNeed::None
    };
    (actual, repaint)
}

#[allow(clippy::too_many_arguments)]
fn paint_settings_menu(
    ui: &mut egui::Ui,
    raid: &RaidUi,
    prefs: &bae_raid::RaidPrefs,
    area: Rect,
    menu_right: f32,
    menu_top: f32,
    menu_font: f32,
    ms: f32,
    popover_border: Stroke,
    prev_rect: Option<Rect>,
) -> (Rect, RepaintNeed, bool) {
    let menu_w = (304.0 * ms).min((area.width() - 20.0).max(210.0));
    let min_x = (menu_right - menu_w).max(area.left() + 10.0);
    let max_h = (area.bottom() - menu_top - 10.0).max(140.0);
    let bounds = Rect::from_min_size(pos2(min_x, menu_top), vec2(menu_w, max_h));
    if let Some(prev) = prev_rect {
        let _ = ui.interact(
            prev,
            ui.id().with("raid_hud_settings_menu_blocker"),
            Sense::click_and_drag(),
        );
    }
    let mut hide_now = false;
    let shift_enter = platform_hotkey_label("Shift+Enter");
    let ctrl_enter = platform_hotkey_label("Ctrl+Enter");
    let alt_mid = platform_hotkey_label("Alt+Middle");
    let ctrl_alt_r = platform_hotkey_label("Ctrl+Alt+Right");
    let alt_shift_r = platform_hotkey_label("Alt+Shift+Right");
    let pin_chord_hint = platform_hotkey_label(tr("Shift+Alt+Middle: Pin / Lasso"));
    let zh = crate::i18n::is_zh();
    const WHEEL_PALETTE: [[u8; 3]; 8] = [
        [245, 194, 72],
        [86, 198, 224],
        [235, 92, 82],
        [86, 208, 132],
        [168, 132, 234],
        [240, 146, 68],
        [242, 108, 160],
        [138, 174, 240],
    ];

    let actual = ui
        .scope_builder(egui::UiBuilder::new().max_rect(bounds), |ui| {
            ui.set_clip_rect(area);
            apply_hud_visuals(ui);
            egui::Frame::NONE
                .fill(glass_popover_fill())
                .stroke(popover_border)
                .corner_radius(10.0 * ms)
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height((max_h - 26.0).max(90.0))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 5.0 * ms;
                            ui.label(
                                egui::RichText::new(tr("Raid HUD Settings"))
                                    .size(menu_font + 1.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );

                            hud_section_header(ui, tr("Appearance"), menu_font, ms);
                            let mut hud_s = hud_scale(prefs);
                            if hud_slider_row(
                                ui,
                                tr("HUD scale"),
                                &mut hud_s,
                                0.85..=2.0,
                                &|v| format!("{}%", (v * 100.0).round() as i32),
                                menu_font,
                                ms,
                            ) {
                                let mut next = prefs.clone();
                                next.hud_scale = hud_s;
                                raid.push_action(RaidUiAction::SavePrefs(next));
                            }
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(5.0 * ms, 4.0 * ms);
                                for (label, value) in [
                                    ("100%", 1.0_f32),
                                    ("125%", 1.25),
                                    ("150%", 1.5),
                                    ("175%", 1.75),
                                ] {
                                    let active = (prefs.hud_scale - value).abs() < 0.025;
                                    if hud_action_pill(
                                        ui,
                                        label,
                                        active,
                                        SLATE_ACCENT,
                                        menu_font - 0.5,
                                        ms,
                                    )
                                    .clicked()
                                    {
                                        let mut next = prefs.clone();
                                        next.hud_scale = value;
                                        raid.push_action(RaidUiAction::SavePrefs(next));
                                    }
                                }
                            });

                            let mut dm_s = danmaku_scale(prefs);
                            if hud_slider_row(
                                ui,
                                tr("Danmaku size"),
                                &mut dm_s,
                                0.85..=2.2,
                                &|v| format!("{}%", (v * 100.0).round() as i32),
                                menu_font,
                                ms,
                            ) {
                                let mut next = prefs.clone();
                                next.danmaku_scale = dm_s;
                                raid.push_action(RaidUiAction::SavePrefs(next));
                            }

                            let mut dm_o = danmaku_opacity(prefs);
                            if hud_slider_row(
                                ui,
                                tr("Danmaku opacity"),
                                &mut dm_o,
                                0.25..=1.0,
                                &|v| format!("{}%", (v * 100.0).round() as i32),
                                menu_font,
                                ms,
                            ) {
                                let mut next = prefs.clone();
                                next.danmaku_opacity = dm_o;
                                raid.push_action(RaidUiAction::SavePrefs(next));
                            }

                            let mut ann_o = annotation_opacity(prefs);
                            if hud_slider_row(
                                ui,
                                tr("Pin & lasso opacity"),
                                &mut ann_o,
                                0.20..=1.0,
                                &|v| format!("{}%", (v * 100.0).round() as i32),
                                menu_font,
                                ms,
                            ) {
                                let mut next = prefs.clone();
                                next.annotation_opacity = ann_o;
                                raid.push_action(RaidUiAction::SavePrefs(next));
                            }

                            hud_section_header(ui, tr("Controls & Audio"), menu_font, ms);
                            let mut mute = prefs.mute;
                            if ui
                                .checkbox(
                                    &mut mute,
                                    egui::RichText::new(tr("Mute chimes"))
                                        .size(menu_font)
                                        .color(TEXT_PRIMARY),
                                )
                                .changed()
                            {
                                let mut next = prefs.clone();
                                next.mute = mute;
                                raid.push_action(RaidUiAction::SavePrefs(next));
                            }
                            let mut vol = prefs.volume.clamp(0.0, 1.0);
                            if hud_slider_row(
                                ui,
                                tr("Chime volume"),
                                &mut vol,
                                0.0..=1.0,
                                &|v| format!("{}%", (v * 100.0).round() as i32),
                                menu_font,
                                ms,
                            ) {
                                let mut next = prefs.clone();
                                next.volume = vol;
                                raid.push_action(RaidUiAction::SavePrefs(next));
                            }

                            ui.label(
                                egui::RichText::new(tr("Chat hotkey"))
                                    .size(menu_font - 0.5)
                                    .color(TEXT_MUTED),
                            );
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(5.0 * ms, 4.0 * ms);
                                for (label, key) in [
                                    (shift_enter.as_str(), ChatHotkey::ShiftEnter),
                                    (ctrl_enter.as_str(), ChatHotkey::CtrlEnter),
                                    (tr("Off"), ChatHotkey::Disabled),
                                ] {
                                    if hud_action_pill(
                                        ui,
                                        label,
                                        prefs.chat_hotkey == key,
                                        SLATE_ACCENT,
                                        menu_font - 0.5,
                                        ms,
                                    )
                                    .clicked()
                                    {
                                        let mut next = prefs.clone();
                                        next.chat_hotkey = key;
                                        raid.push_action(RaidUiAction::SavePrefs(next));
                                    }
                                }
                            });

                            let trigger_opts = [
                                (alt_mid.as_str(), PingTrigger::AltMiddle),
                                (ctrl_alt_r.as_str(), PingTrigger::CtrlAltRight),
                                (alt_shift_r.as_str(), PingTrigger::AltShiftRight),
                            ];

                            ui.label(
                                egui::RichText::new(tr("Ping trigger"))
                                    .size(menu_font - 0.5)
                                    .color(TEXT_MUTED),
                            );
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(5.0 * ms, 4.0 * ms);
                                for (label, trig) in trigger_opts {
                                    if hud_action_pill(
                                        ui,
                                        label,
                                        prefs.ping_trigger == trig,
                                        SLATE_ACCENT,
                                        menu_font - 0.5,
                                        ms,
                                    )
                                    .clicked()
                                    {
                                        let mut next = prefs.clone();
                                        next.ping_trigger = trig;
                                        raid.push_action(RaidUiAction::SavePrefs(next));
                                    }
                                }
                            });

                            ui.label(
                                egui::RichText::new(tr("Laptop ping trigger"))
                                    .size(menu_font - 0.5)
                                    .color(TEXT_MUTED),
                            );
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(5.0 * ms, 4.0 * ms);
                                for (label, trig) in trigger_opts {
                                    if hud_action_pill(
                                        ui,
                                        label,
                                        prefs.laptop_trigger == trig,
                                        SLATE_ACCENT,
                                        menu_font - 0.5,
                                        ms,
                                    )
                                    .clicked()
                                    {
                                        let mut next = prefs.clone();
                                        next.laptop_trigger = trig;
                                        raid.push_action(RaidUiAction::SavePrefs(next));
                                    }
                                }
                            });

                            ui.label(
                                egui::RichText::new(pin_chord_hint)
                                    .size(menu_font - 1.0)
                                    .color(TEXT_MUTED),
                            );

                            hud_section_header(ui, tr("Ping wheel (max 8)"), menu_font, ms);
                            let mut slices = raid
                                .read_draft(|d| d.settings_slices_draft.clone())
                                .unwrap_or_else(|| prefs.radial_slices.clone());
                            slices.truncate(bae_raid::MAX_RADIAL_SLICES);
                            let mut slices_changed = false;
                            let mut remove_idx: Option<usize> = None;
                            let can_remove = slices.len() > 1;
                            for (idx, slice) in slices.iter_mut().enumerate() {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0 * ms;
                                    let (dot_r, dot_resp) = ui.allocate_exact_size(
                                        vec2(16.0 * ms, 16.0 * ms),
                                        Sense::click(),
                                    );
                                    let c = Color32::from_rgb(
                                        slice.color[0],
                                        slice.color[1],
                                        slice.color[2],
                                    );
                                    ui.painter().circle_filled(dot_r.center(), 6.0 * ms, c);
                                    ui.painter().circle_stroke(
                                        dot_r.center(),
                                        6.0 * ms,
                                        Stroke::new(
                                            1.0,
                                            Color32::from_rgba_unmultiplied(255, 255, 255, 65),
                                        ),
                                    );
                                    if dot_resp.on_hover_text(tr("Cycle color")).clicked() {
                                        let next_i = WHEEL_PALETTE
                                            .iter()
                                            .position(|p| *p == slice.color)
                                            .map_or(0, |i| (i + 1) % WHEEL_PALETTE.len());
                                        slice.color = WHEEL_PALETTE[next_i];
                                        slices_changed = true;
                                    }
                                    let label_field = if zh {
                                        &mut slice.label_zh
                                    } else {
                                        &mut slice.label_en
                                    };
                                    let edit_resp = ui.add(
                                        egui::TextEdit::singleline(label_field)
                                            .id(ui.id().with(("raid_wheel_slice", idx)))
                                            .font(egui::FontId::proportional(menu_font - 0.5))
                                            .desired_width(
                                                (ui.available_width() - 28.0 * ms).max(90.0),
                                            ),
                                    );
                                    if edit_resp.changed() {
                                        if zh && slice.label_en.trim().is_empty() {
                                            slice.label_en = slice.label_zh.clone();
                                        } else if !zh && slice.label_zh.trim().is_empty() {
                                            slice.label_zh = slice.label_en.clone();
                                        }
                                        slices_changed = true;
                                    }
                                    let (del_r, del_resp) = ui.allocate_exact_size(
                                        vec2(16.0 * ms, 16.0 * ms),
                                        if can_remove {
                                            Sense::click()
                                        } else {
                                            Sense::hover()
                                        },
                                    );
                                    let del_col = if !can_remove {
                                        Color32::from_gray(72)
                                    } else if del_resp.hovered() {
                                        DANGER_ACCENT
                                    } else {
                                        TEXT_MUTED
                                    };
                                    paint_close_x(ui.painter(), del_r.center(), 8.0 * ms, del_col);
                                    if can_remove
                                        && del_resp.on_hover_text(tr("Remove signal")).clicked()
                                    {
                                        remove_idx = Some(idx);
                                    }
                                });
                            }
                            if let Some(idx) = remove_idx {
                                slices.remove(idx);
                                slices_changed = true;
                            }
                            if slices.len() < bae_raid::MAX_RADIAL_SLICES
                                && hud_action_pill(
                                    ui,
                                    &format!("+ {}", tr("Add signal")),
                                    false,
                                    SLATE_ACCENT,
                                    menu_font - 0.5,
                                    ms,
                                )
                                .clicked()
                            {
                                let mut n = slices.len() + 1;
                                let mut new_id = format!("slice_{n}");
                                while slices.iter().any(|s| s.id == new_id) {
                                    n += 1;
                                    new_id = format!("slice_{n}");
                                }
                                let color = WHEEL_PALETTE
                                    .iter()
                                    .copied()
                                    .find(|c| !slices.iter().any(|s| s.color == *c))
                                    .unwrap_or(WHEEL_PALETTE[slices.len() % WHEEL_PALETTE.len()]);
                                slices.push(WheelSlice {
                                    id: new_id,
                                    label_zh: "新标点".to_owned(),
                                    label_en: "Signal".to_owned(),
                                    color,
                                });
                                slices_changed = true;
                            }
                            if slices_changed {
                                let mut next = prefs.clone();
                                next.radial_slices = slices.clone();
                                raid.mutate_draft(|d| d.settings_slices_draft = Some(slices));
                                raid.push_action(RaidUiAction::SavePrefs(next));
                            } else if raid.read_draft(|d| d.settings_slices_draft.is_none()) {
                                raid.mutate_draft(|d| d.settings_slices_draft = Some(slices));
                            }

                            hud_section_header(ui, tr("Overlays"), menu_font, ms);
                            let mut show_pins = prefs.show_pins_overlay;
                            if ui
                                .checkbox(
                                    &mut show_pins,
                                    egui::RichText::new(tr("Show spatial pins"))
                                        .size(menu_font)
                                        .color(TEXT_PRIMARY),
                                )
                                .changed()
                            {
                                let mut next = prefs.clone();
                                next.show_pins_overlay = show_pins;
                                raid.push_action(RaidUiAction::SavePrefs(next));
                            }
                            let mut show_dm = prefs.show_danmaku;
                            if ui
                                .checkbox(
                                    &mut show_dm,
                                    egui::RichText::new(tr("Show danmaku"))
                                        .size(menu_font)
                                        .color(TEXT_PRIMARY),
                                )
                                .changed()
                            {
                                let mut next = prefs.clone();
                                next.show_danmaku = show_dm;
                                raid.push_action(RaidUiAction::SavePrefs(next));
                            }
                            let mut toast = prefs.toast_on_ping;
                            if ui
                                .checkbox(
                                    &mut toast,
                                    egui::RichText::new(tr("Ping toast notice"))
                                        .size(menu_font)
                                        .color(TEXT_PRIMARY),
                                )
                                .changed()
                            {
                                let mut next = prefs.clone();
                                next.toast_on_ping = toast;
                                raid.push_action(RaidUiAction::SavePrefs(next));
                            }
                            let mut plugin_banner = prefs.show_plugin_check_banner;
                            if ui
                                .checkbox(
                                    &mut plugin_banner,
                                    egui::RichText::new(tr("Plugin checkup banner"))
                                        .size(menu_font)
                                        .color(TEXT_PRIMARY),
                                )
                                .changed()
                            {
                                let mut next = prefs.clone();
                                next.show_plugin_check_banner = plugin_banner;
                                raid.push_action(RaidUiAction::SavePrefs(next));
                            }

                            paint_hairline_h(ui, 1.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(6.0 * ms, 4.0 * ms);
                                if hud_action_pill(
                                    ui,
                                    tr("Hide HUD"),
                                    false,
                                    SLATE_ACCENT,
                                    menu_font - 0.5,
                                    ms,
                                )
                                .clicked()
                                {
                                    hide_now = true;
                                }
                                let reset_btn = ui.add(
                                    egui::Button::new(
                                        egui::RichText::new(tr("Reset defaults"))
                                            .size(menu_font - 0.5)
                                            .color(TEXT_MUTED),
                                    )
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(Stroke::new(1.0, glass_popover_border_color()))
                                    .corner_radius(6.0),
                                );
                                if reset_btn.clicked() {
                                    raid.mutate_draft(|d| d.settings_slices_draft = None);
                                    raid.push_action(RaidUiAction::SavePrefs(
                                        bae_raid::RaidPrefs::default(),
                                    ));
                                }
                            });
                        });
                })
                .response
                .rect
        })
        .inner;
    let repaint = if prev_rect.is_none_or(|r| !rects_close(r, actual)) {
        RepaintNeed::Immediate
    } else {
        RepaintNeed::None
    };
    (actual, repaint, hide_now)
}
