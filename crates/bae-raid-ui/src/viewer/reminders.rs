//! Bottom-right Reminders pill (`@` mentions), active-comp missing-plugin pill,
//! and their expandable upward dark-glass popovers.

use bae_model::PrimPath;
use bae_raid::{RECORD_PIN, RECORD_QUEST, RECORD_REGION};
use bae_ui::{PanelContext, tr};
use egui::{Color32, Rect, Sense, Stroke, pos2, vec2};

use crate::common::{AMBER_ACCENT, DANGER_ACCENT, SLATE_ACCENT, SPOTLIGHT_MS, format_age};
use crate::resource::RaidUi;
use crate::viewer::style::{
    BOTTOM_RIGHT_MARGIN_X, BOTTOM_RIGHT_MARGIN_Y, LOCK_ALPHA, TEXT_MUTED, TEXT_PRIMARY, alpha_mul,
    apply_hud_visuals, bottom_pill_height, comp_display_name, glass_border_color,
    glass_capsule_fill, glass_popover_border_color, glass_popover_fill, hover_mist,
    hud_action_pill, hud_scale, paint_bell, paint_close_x, paint_hairline_h, tinted_fill,
};
use crate::viewer::{RepaintNeed, rects_close};

pub(super) struct RemindersResult {
    pub btn_rect: Option<Rect>,
    pub visual_btn_rect: Option<Rect>,
    pub popover_rect: Option<Rect>,
    pub opened_this_frame: bool,
    pub repaint: RepaintNeed,
    #[cfg(test)]
    pub reminder_del_rects: Vec<(String, Rect)>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_reminders_button_and_popover(
    ui: &mut egui::Ui,
    cx: &mut PanelContext<'_>,
    raid: &RaidUi,
    prefs: &bae_raid::RaidPrefs,
    area: Rect,
    now: i64,
    prev_btn: Option<Rect>,
    prev_popover: Option<Rect>,
) -> RemindersResult {
    let s = hud_scale(prefs);
    let ms = s.min(1.4);
    let locked = prefs.hud_locked;
    let alpha_f = if locked { LOCK_ALPHA } else { 1.0 };

    let unread = raid.read_state(|st| st.unread_reminder_count());
    let orig_open = raid.read_draft(|d| d.hud_reminders_open);
    let mut open = if locked { false } else { orig_open };

    let label = tr("Reminders");
    let font = egui::FontId::proportional(11.0 * s);
    let label_fg = alpha_mul(TEXT_PRIMARY, alpha_f);
    let lg = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, label_fg);
    let badge_text = (unread > 0).then(|| {
        if unread > 99 {
            "99+".to_owned()
        } else {
            unread.to_string()
        }
    });
    let badge_font = egui::FontId::proportional(9.5 * s);
    let badge_g = badge_text.as_deref().map(|t| {
        ui.painter()
            .layout_no_wrap(t.to_owned(), badge_font, Color32::WHITE)
    });
    let badge_extra_w = badge_g
        .as_ref()
        .map_or(0.0, |g| (g.size().x + 10.0 * s).max(16.0 * s) + 5.0 * s);

    let btn_h = bottom_pill_height(s);
    let btn_w = (26.0 * s + lg.size().x + badge_extra_w + 10.0 * s).max(70.0 * s);
    let btn_rect = Rect::from_min_size(
        pos2(
            area.right() - BOTTOM_RIGHT_MARGIN_X - btn_w,
            area.bottom() - BOTTOM_RIGHT_MARGIN_Y - btn_h,
        ),
        vec2(btn_w, btn_h),
    );
    if btn_rect.top() < area.top() {
        return RemindersResult {
            btn_rect: None,
            visual_btn_rect: None,
            popover_rect: None,
            opened_this_frame: false,
            repaint: RepaintNeed::None,
            #[cfg(test)]
            reminder_del_rects: Vec::new(),
        };
    }

    let mut repaint = RepaintNeed::None;
    let mut hovered = false;
    if !locked {
        if let Some(prev) = prev_btn {
            let _ = ui.interact(
                prev,
                ui.id().with("raid_reminders_btn_blocker"),
                Sense::click_and_drag(),
            );
        }
        let resp = ui
            .interact(btn_rect, ui.id().with("raid_reminders_btn"), Sense::click())
            .on_hover_text(tr("Reminders"));
        hovered = resp.hovered();
        if resp.clicked() {
            open = !open;
        }
        if prev_btn.is_none_or(|r| !rects_close(r, btn_rect)) {
            repaint.merge(RepaintNeed::Immediate);
        }
    }

    let p = ui.painter().with_clip_rect(area);
    let active_accent = open || hovered;
    let fill = if active_accent {
        Color32::from_rgba_unmultiplied(24, 28, 38, 232)
    } else {
        alpha_mul(glass_capsule_fill(), alpha_f)
    };
    let border = if open {
        tinted_fill(SLATE_ACCENT, (170.0 * alpha_f).round() as u8)
    } else if unread > 0 && hovered {
        tinted_fill(DANGER_ACCENT, (160.0 * alpha_f).round() as u8)
    } else {
        alpha_mul(glass_border_color(), alpha_f)
    };
    p.rect_filled(btn_rect, btn_h * 0.5, fill);
    p.rect_stroke(
        btn_rect,
        btn_h * 0.5,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    let bell_col = if unread > 0 {
        alpha_mul(Color32::from_rgb(248, 134, 126), alpha_f)
    } else if active_accent {
        alpha_mul(TEXT_PRIMARY, alpha_f)
    } else {
        alpha_mul(TEXT_MUTED, alpha_f)
    };
    let bell_center = pos2(btn_rect.left() + 14.0 * s, btn_rect.center().y + 0.5);
    paint_bell(&p, bell_center, 11.5 * s, bell_col);

    let text_x = btn_rect.left() + 24.0 * s;
    let text_w = lg.size().x;
    p.galley(
        pos2(text_x, btn_rect.center().y - lg.size().y * 0.5),
        lg,
        label_fg,
    );
    if let Some(bg) = badge_g {
        let bh = (15.5 * s).min(btn_h - 8.0 * s).max(13.0);
        let bw = (bg.size().x + 8.0 * s).max(bh);
        let badge_r = Rect::from_min_size(
            pos2(text_x + text_w + 5.0 * s, btn_rect.center().y - bh * 0.5),
            vec2(bw, bh),
        );
        p.rect_filled(badge_r, bh * 0.5, alpha_mul(DANGER_ACCENT, alpha_f));
        p.galley(
            badge_r.center() - bg.size() * 0.5,
            bg,
            alpha_mul(Color32::WHITE, alpha_f),
        );
    }

    let mut popover_rect_out = None;
    #[cfg(test)]
    let mut reminder_del_rects = Vec::new();
    if open && !locked {
        let reminders = raid.read_state(|st| st.reminders_for_local());
        let is_lasso_map: std::collections::HashMap<String, bool> = raid.read_state(|st| {
            st.records
                .iter()
                .filter(|r| r.kind == RECORD_REGION)
                .map(|r| (r.id.clone(), r.region_points().is_some()))
                .collect()
        });
        let pop_w = (308.0 * ms).min((area.width() - 20.0).max(180.0));
        let max_pop_h = (300.0 * ms).min((btn_rect.top() - area.top() - 16.0).max(100.0));
        let pop_left = (btn_rect.right() - pop_w).max(area.left() + 10.0);
        let bounds = Rect::from_min_size(
            pos2(
                pop_left,
                (btn_rect.top() - 6.0 - max_pop_h).max(area.top() + 8.0),
            ),
            vec2(pop_w, max_pop_h),
        );
        if let Some(prev) = prev_popover {
            let _ = ui.interact(
                prev,
                ui.id().with("raid_reminders_popover_blocker"),
                Sense::click_and_drag(),
            );
        }

        let mut close_after = false;
        let mut dismiss_key: Option<String> = None;
        let actual = ui
            .scope_builder(
                egui::UiBuilder::new()
                    .max_rect(bounds)
                    .layout(egui::Layout::bottom_up(egui::Align::Min)),
                |ui| {
                    ui.set_clip_rect(area);
                    apply_hud_visuals(ui);
                    egui::Frame::NONE
                        .fill(glass_popover_fill())
                        .stroke(Stroke::new(1.0, glass_popover_border_color()))
                        .corner_radius(10.0 * ms)
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_max_width((pop_w - 20.0).max(140.0));
                            ui.spacing_mut().item_spacing.y = 5.0 * ms;

                            ui.horizontal(|ui| {
                                ui.strong(
                                    egui::RichText::new(tr("Reminders"))
                                        .size(11.5 * ms)
                                        .color(TEXT_PRIMARY),
                                );
                                if unread > 0 {
                                    ui.label(
                                        egui::RichText::new(format!("({unread})"))
                                            .size(10.2 * ms)
                                            .color(DANGER_ACCENT),
                                    );
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if !reminders.is_empty()
                                            && hud_action_pill(
                                                ui,
                                                tr("Clear all"),
                                                false,
                                                DANGER_ACCENT,
                                                9.8 * ms,
                                                ms,
                                            )
                                            .clicked()
                                        {
                                            raid.mutate_state(|st| st.clear_all_reminders());
                                        }
                                        if unread > 0
                                            && hud_action_pill(
                                                ui,
                                                tr("Mark all read"),
                                                false,
                                                SLATE_ACCENT,
                                                9.8 * ms,
                                                ms,
                                            )
                                            .clicked()
                                        {
                                            raid.mutate_state(|st| st.mark_all_reminders_read());
                                        }
                                    },
                                );
                            });
                            paint_hairline_h(ui, 0.9);

                            if reminders.is_empty() {
                                ui.add_space(6.0 * ms);
                                ui.label(
                                    egui::RichText::new(tr("No @ mentions yet"))
                                        .size(10.5 * ms)
                                        .color(TEXT_MUTED),
                                );
                                ui.add_space(6.0 * ms);
                            } else {
                                egui::ScrollArea::vertical()
                                    .id_salt("raid_reminders_scroll")
                                    .max_height((max_pop_h - 62.0).max(70.0))
                                    .show(ui, |ui| {
                                        ui.spacing_mut().item_spacing.y = 4.0 * ms;
                                        for item in reminders {
                                            let badge = match item.record_kind.as_str() {
                                                RECORD_PIN => tr("Pin #{n}").replace(
                                                    "{n}",
                                                    &item.record_number.to_string(),
                                                ),
                                                RECORD_REGION => {
                                                    if is_lasso_map
                                                        .get(&item.record_id)
                                                        .copied()
                                                        .unwrap_or(false)
                                                    {
                                                        tr("Lasso #{n}").replace(
                                                            "{n}",
                                                            &item.record_number.to_string(),
                                                        )
                                                    } else {
                                                        tr("Region #{n}").replace(
                                                            "{n}",
                                                            &item.record_number.to_string(),
                                                        )
                                                    }
                                                }
                                                RECORD_QUEST => tr("Quest").to_owned(),
                                                "ping" => tr("Ping").to_owned(),
                                                _ => "!".to_owned(),
                                            };
                                            let comp_label = item
                                                .anchor
                                                .as_ref()
                                                .map(|a| comp_display_name(cx.stage, &a.comp_path))
                                                .unwrap_or_default();
                                            let row_fill = if item.unread {
                                                tinted_fill(SLATE_ACCENT, 26)
                                            } else {
                                                Color32::from_rgba_unmultiplied(255, 255, 255, 8)
                                            };
                                            let row_stroke = if item.unread {
                                                Stroke::new(1.0, tinted_fill(SLATE_ACCENT, 110))
                                            } else {
                                                Stroke::new(1.0, glass_border_color())
                                            };
                                            let mut del_rect = Rect::NOTHING;
                                            let frame_resp = egui::Frame::NONE
                                                .fill(row_fill)
                                                .stroke(row_stroke)
                                                .corner_radius(7.0 * ms)
                                                .inner_margin(egui::Margin::symmetric(8, 6))
                                                .show(ui, |ui| {
                                                    ui.set_width((ui.available_width()).max(120.0));
                                                    ui.spacing_mut().item_spacing.y = 2.0 * ms;
                                                    ui.horizontal(|ui| {
                                                        if item.unread {
                                                            let (dr, _) = ui.allocate_exact_size(
                                                                vec2(7.0 * ms, 10.0 * ms),
                                                                Sense::hover(),
                                                            );
                                                            ui.painter().circle_filled(
                                                                dr.center(),
                                                                2.8 * ms,
                                                                SLATE_ACCENT,
                                                            );
                                                        }
                                                        ui.label(
                                                            egui::RichText::new(format!(
                                                                "[{badge}] V{}",
                                                                item.record_round
                                                            ))
                                                            .size(9.4 * ms)
                                                            .color(SLATE_ACCENT),
                                                        );
                                                        ui.with_layout(
                                                            egui::Layout::right_to_left(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                let (xr, _) = ui
                                                                    .allocate_exact_size(
                                                                        vec2(16.0 * ms, 16.0 * ms),
                                                                        Sense::hover(),
                                                                    );
                                                                del_rect = xr;
                                                                if !comp_label.is_empty() {
                                                                    ui.label(
                                                                        egui::RichText::new(
                                                                            &comp_label,
                                                                        )
                                                                        .size(9.0 * ms)
                                                                        .color(TEXT_MUTED),
                                                                    );
                                                                }
                                                            },
                                                        );
                                                    });
                                                    ui.label(
                                                        egui::RichText::new(&item.title)
                                                            .size(11.2 * ms)
                                                            .strong()
                                                            .color(TEXT_PRIMARY),
                                                    );
                                                    let who = tr("{name} mentioned you")
                                                        .replace("{name}", &item.by_name);
                                                    let meta = format!(
                                                        "{who} · {}",
                                                        format_age(now, item.ts_ms)
                                                    );
                                                    ui.label(
                                                        egui::RichText::new(meta)
                                                            .size(9.3 * ms)
                                                            .color(TEXT_MUTED),
                                                    );
                                                    let snippet = item.snippet.trim();
                                                    if !snippet.is_empty()
                                                        && snippet != item.title.trim()
                                                    {
                                                        ui.label(
                                                            egui::RichText::new(snippet)
                                                                .size(9.6 * ms)
                                                                .color(Color32::from_gray(208)),
                                                        );
                                                    }
                                                });
                                            // Register row click before delete so `×` stays
                                            // topmost in egui's hit-testing without stealing clicks.
                                            let row_hit = ui.interact(
                                                frame_resp.response.rect,
                                                ui.id().with(("raid_reminder_row", &item.key)),
                                                Sense::click(),
                                            );
                                            let del_hit = ui
                                                .interact(
                                                    del_rect,
                                                    ui.id().with(("raid_reminder_del", &item.key)),
                                                    Sense::click(),
                                                )
                                                .on_hover_text(tr("Delete"));
                                            #[cfg(test)]
                                            reminder_del_rects.push((item.key.clone(), del_rect));
                                            if del_hit.hovered() {
                                                ui.painter().rect_filled(
                                                    del_rect,
                                                    del_rect.height() * 0.5,
                                                    hover_mist(),
                                                );
                                            }
                                            paint_close_x(
                                                ui.painter(),
                                                del_rect.center(),
                                                8.5 * ms,
                                                if del_hit.hovered() {
                                                    DANGER_ACCENT
                                                } else {
                                                    TEXT_MUTED
                                                },
                                            );
                                            if row_hit.hovered() {
                                                ui.painter().rect_stroke(
                                                    frame_resp.response.rect,
                                                    7.0 * ms,
                                                    Stroke::new(
                                                        1.0,
                                                        tinted_fill(SLATE_ACCENT, 190),
                                                    ),
                                                    egui::StrokeKind::Inside,
                                                );
                                            }
                                            if del_hit.clicked() {
                                                dismiss_key = Some(item.key);
                                            } else if row_hit.clicked() {
                                                raid.mutate_state(|st| {
                                                    st.mark_reminder_read(&item.key);
                                                });
                                                if let Some(anchor) = item.anchor {
                                                    let active_round = raid.read_state(|st| {
                                                        st.active_round_for(
                                                            &anchor.comp_path,
                                                            anchor.comp_ae_id,
                                                        )
                                                    });
                                                    raid.mutate_draft(|d| {
                                                        if d.return_anchor.is_none()
                                                            && let Some(prev_comp) =
                                                                d.active_comp_hint.clone()
                                                            && prev_comp != anchor.comp_path
                                                        {
                                                            d.return_anchor = Some(
                                                                bae_raid::Anchor::from_stage_paths(
                                                                    cx.stage, prev_comp, None,
                                                                    None, None, None, None, None,
                                                                ),
                                                            );
                                                        }
                                                        let sel = (item.record_round
                                                            != active_round)
                                                            .then_some(item.record_round);
                                                        d.set_viewing_round(
                                                            &anchor.comp_path,
                                                            anchor.comp_ae_id,
                                                            sel,
                                                        );
                                                        d.active_comp_hint =
                                                            Some(anchor.comp_path.clone());
                                                        d.spotlight_record = Some((
                                                            item.record_id.clone(),
                                                            now + SPOTLIGHT_MS,
                                                        ));
                                                    });
                                                    let inv = anchor.to_goto_invocation();
                                                    cx.invoke_with(&inv.id, inv.params);
                                                }
                                                close_after = true;
                                            }
                                        }
                                    });
                            }
                        })
                        .response
                        .rect
                },
            )
            .inner;

        if let Some(key) = dismiss_key {
            raid.mutate_state(|st| st.dismiss_reminder(&key));
        }

        if close_after {
            open = false;
        } else {
            popover_rect_out = Some(actual);
        }
        if prev_popover.is_none_or(|r| !rects_close(r, actual)) {
            repaint.merge(RepaintNeed::Immediate);
        }
    }

    let opened_this_frame = !locked && open && !orig_open;
    if !locked && open != orig_open {
        raid.mutate_draft(|d| {
            d.hud_reminders_open = open;
            if open {
                d.hud_status_menu_open = false;
                d.hud_support_open = false;
                d.hud_round_menu_open = false;
                d.hud_settings_menu_open = false;
                d.hud_chat_open = false;
                d.hud_chat_focus = false;
                d.hud_macros_open = false;
                d.hud_missing_plugins_open = false;
                d.settings_slices_draft = None;
            }
        });
    }

    RemindersResult {
        btn_rect: if locked { None } else { Some(btn_rect) },
        visual_btn_rect: Some(btn_rect),
        popover_rect: popover_rect_out,
        opened_this_frame,
        repaint,
        #[cfg(test)]
        reminder_del_rects,
    }
}

/// Paint a compact warning pill immediately to the left of the Reminders button
/// whenever the active composition uses at least one missing required plugin.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_missing_plugins_pill_and_popover(
    ui: &mut egui::Ui,
    raid: &RaidUi,
    prefs: &bae_raid::RaidPrefs,
    area: Rect,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    reminders_btn: Option<Rect>,
    prev_btn: Option<Rect>,
    prev_popover: Option<Rect>,
) -> RemindersResult {
    let missing = raid.read_state(|st| {
        st.plugin_report
            .required_missing_for_comp(comp, comp_ae_id)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>()
    });
    let orig_open = raid.read_draft(|d| d.hud_missing_plugins_open);
    let locked = prefs.hud_locked;

    if missing.is_empty() {
        if orig_open {
            raid.mutate_draft(|d| d.hud_missing_plugins_open = false);
        }
        return RemindersResult {
            btn_rect: None,
            visual_btn_rect: None,
            popover_rect: None,
            opened_this_frame: false,
            repaint: RepaintNeed::None,
            #[cfg(test)]
            reminder_del_rects: Vec::new(),
        };
    }

    let s = hud_scale(prefs);
    let ms = s.min(1.4);
    let alpha_f = if locked { LOCK_ALPHA } else { 1.0 };
    let mut open = if locked { false } else { orig_open };

    let count = missing.len();
    let label = tr("Missing {n} plugin(s)").replace("{n}", &count.to_string());
    let font = egui::FontId::proportional(11.0 * s);
    let label_fg = alpha_mul(Color32::from_rgb(255, 224, 182), alpha_f);
    let lg = ui.painter().layout_no_wrap(label.clone(), font, label_fg);

    let btn_h = bottom_pill_height(s);
    let btn_w = (22.0 * s + lg.size().x + 12.0 * s).max(74.0 * s);
    let right_x =
        reminders_btn.map_or(area.right() - BOTTOM_RIGHT_MARGIN_X, |r| r.left() - 8.0 * s);
    let btn_rect = Rect::from_min_size(
        pos2(
            right_x - btn_w,
            area.bottom() - BOTTOM_RIGHT_MARGIN_Y - btn_h,
        ),
        vec2(btn_w, btn_h),
    );
    if btn_rect.left() < area.left() + 8.0 || btn_rect.top() < area.top() {
        return RemindersResult {
            btn_rect: None,
            visual_btn_rect: None,
            popover_rect: None,
            opened_this_frame: false,
            repaint: RepaintNeed::None,
            #[cfg(test)]
            reminder_del_rects: Vec::new(),
        };
    }

    let mut repaint = RepaintNeed::None;
    let mut hovered = false;
    if !locked {
        if let Some(prev) = prev_btn {
            let _ = ui.interact(
                prev,
                ui.id().with("raid_missing_plugins_btn_blocker"),
                Sense::click_and_drag(),
            );
        }
        let resp = ui
            .interact(
                btn_rect,
                ui.id().with("raid_missing_plugins_btn"),
                Sense::click(),
            )
            .on_hover_text(label);
        hovered = resp.hovered();
        if resp.clicked() {
            open = !open;
        }
        if prev_btn.is_none_or(|r| !rects_close(r, btn_rect)) {
            repaint.merge(RepaintNeed::Immediate);
        }
    }

    let p = ui.painter().with_clip_rect(area);
    let active_accent = open || hovered;
    let fill = if active_accent {
        Color32::from_rgba_unmultiplied(40, 26, 22, 234)
    } else {
        alpha_mul(glass_capsule_fill(), alpha_f)
    };
    let border = if open {
        tinted_fill(DANGER_ACCENT, (185.0 * alpha_f).round() as u8)
    } else if hovered {
        tinted_fill(AMBER_ACCENT, (180.0 * alpha_f).round() as u8)
    } else {
        tinted_fill(AMBER_ACCENT, (125.0 * alpha_f).round() as u8)
    };
    p.rect_filled(btn_rect, btn_h * 0.5, fill);
    p.rect_stroke(
        btn_rect,
        btn_h * 0.5,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    let dot_center = pos2(btn_rect.left() + 12.0 * s, btn_rect.center().y);
    p.circle_filled(dot_center, 3.2 * s, alpha_mul(AMBER_ACCENT, alpha_f));
    p.galley(
        pos2(
            btn_rect.left() + 21.0 * s,
            btn_rect.center().y - lg.size().y * 0.5,
        ),
        lg,
        label_fg,
    );

    let mut popover_rect_out = None;
    if open && !locked {
        let pop_w = (292.0 * ms).min((area.width() - 20.0).max(180.0));
        let max_pop_h = (280.0 * ms).min((btn_rect.top() - area.top() - 16.0).max(100.0));
        let pop_left = (btn_rect.right() - pop_w).max(area.left() + 10.0);
        let bounds = Rect::from_min_size(
            pos2(
                pop_left,
                (btn_rect.top() - 6.0 - max_pop_h).max(area.top() + 8.0),
            ),
            vec2(pop_w, max_pop_h),
        );
        if let Some(prev) = prev_popover {
            let _ = ui.interact(
                prev,
                ui.id().with("raid_missing_plugins_popover_blocker"),
                Sense::click_and_drag(),
            );
        }

        let actual = ui
            .scope_builder(
                egui::UiBuilder::new()
                    .max_rect(bounds)
                    .layout(egui::Layout::bottom_up(egui::Align::Min)),
                |ui| {
                    ui.set_clip_rect(area);
                    apply_hud_visuals(ui);
                    egui::Frame::NONE
                        .fill(glass_popover_fill())
                        .stroke(Stroke::new(1.0, glass_popover_border_color()))
                        .corner_radius(10.0 * ms)
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_max_width((pop_w - 20.0).max(140.0));
                            ui.spacing_mut().item_spacing.y = 5.0 * ms;

                            ui.horizontal(|ui| {
                                let (dr, _) = ui
                                    .allocate_exact_size(vec2(8.0 * ms, 12.0 * ms), Sense::hover());
                                ui.painter()
                                    .circle_filled(dr.center(), 3.0 * ms, AMBER_ACCENT);
                                ui.strong(
                                    egui::RichText::new(
                                        tr("Missing plugins ({n})")
                                            .replace("{n}", &count.to_string()),
                                    )
                                    .size(11.5 * ms)
                                    .color(TEXT_PRIMARY),
                                );
                            });
                            paint_hairline_h(ui, 0.9);

                            egui::ScrollArea::vertical()
                                .id_salt("raid_missing_plugins_scroll")
                                .max_height((max_pop_h - 62.0).max(70.0))
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 4.0 * ms;
                                    for req in &missing {
                                        egui::Frame::NONE
                                            .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 8))
                                            .stroke(Stroke::new(1.0, tinted_fill(AMBER_ACCENT, 88)))
                                            .corner_radius(7.0 * ms)
                                            .inner_margin(egui::Margin::symmetric(8, 6))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width().max(120.0));
                                                ui.spacing_mut().item_spacing.y = 2.0 * ms;
                                                ui.label(
                                                    egui::RichText::new(&req.display_name)
                                                        .size(11.0 * ms)
                                                        .strong()
                                                        .color(TEXT_PRIMARY),
                                                );
                                                if let Some(ver) = req
                                                    .recommended_version
                                                    .as_deref()
                                                    .or(req.expected_version.as_deref())
                                                {
                                                    ui.label(
                                                        egui::RichText::new(
                                                            tr("Expected version: {v}")
                                                                .replace("{v}", ver),
                                                        )
                                                        .size(9.5 * ms)
                                                        .color(TEXT_MUTED),
                                                    );
                                                }
                                                if let Some(hint) = &req.download_hint {
                                                    ui.horizontal_wrapped(|ui| {
                                                        ui.label(
                                                            egui::RichText::new(hint)
                                                                .size(9.5 * ms)
                                                                .color(Color32::from_gray(208)),
                                                        );
                                                        if hud_action_pill(
                                                            ui,
                                                            tr("Copy hint"),
                                                            false,
                                                            SLATE_ACCENT,
                                                            9.4 * ms,
                                                            ms,
                                                        )
                                                        .clicked()
                                                        {
                                                            ui.ctx().copy_text(hint.clone());
                                                        }
                                                    });
                                                }
                                            });
                                    }
                                });
                        })
                        .response
                        .rect
                },
            )
            .inner;

        popover_rect_out = Some(actual);
        if prev_popover.is_none_or(|r| !rects_close(r, actual)) {
            repaint.merge(RepaintNeed::Immediate);
        }
    }

    let opened_this_frame = !locked && open && !orig_open;
    if !locked && open != orig_open {
        raid.mutate_draft(|d| {
            d.hud_missing_plugins_open = open;
            if open {
                d.hud_reminders_open = false;
                d.hud_status_menu_open = false;
                d.hud_support_open = false;
                d.hud_round_menu_open = false;
                d.hud_settings_menu_open = false;
                d.hud_chat_open = false;
                d.hud_chat_focus = false;
                d.hud_macros_open = false;
                d.settings_slices_draft = None;
            }
        });
    }

    RemindersResult {
        btn_rect: if locked { None } else { Some(btn_rect) },
        visual_btn_rect: Some(btn_rect),
        popover_rect: popover_rect_out,
        opened_this_frame,
        repaint,
        #[cfg(test)]
        reminder_del_rects: Vec::new(),
    }
}
