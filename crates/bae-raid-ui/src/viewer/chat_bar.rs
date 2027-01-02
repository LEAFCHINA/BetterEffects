//! Bottom-left quick-chat danmaku pill, expanded IME-safe composer, and quick-macros popover.

use bae_model::PrimPath;
use bae_raid::{Anchor, ChatHotkey};
use bae_ui::{PanelContext, tr};
use egui::{Color32, Key, Modifiers, Rect, Sense, Stroke, pos2, vec2};

use crate::common::{
    DANGER_ACCENT, PIN_COLOR, REGION_COLOR, SLATE_ACCENT, ime_active_or_consume_enter,
    platform_hotkey_label,
};
use crate::i18n::is_zh;
use crate::resource::{HudChatScope, RaidUi, RaidUiAction};
use crate::viewer::style::{
    BOTTOM_LEFT_AXES_INSET_X, BOTTOM_RIGHT_MARGIN_Y, LOCK_ALPHA, TEXT_INACTIVE, TEXT_PRIMARY,
    TOP_LEFT_MARGIN, alpha_mul, apply_hud_visuals, bottom_pill_height, glass_border_color,
    glass_capsule_fill, glass_chat_border_color, glass_chat_fill, glass_popover_border_color,
    glass_popover_fill, hud_action_pill, hud_flat_scope_toggle, hud_flat_text_btn, hud_flat_toggle,
    hud_icon_button, hud_scale, paint_close_x, paint_hairline_v,
};
use crate::viewer::{RepaintNeed, rects_close};

pub(super) struct ChatBarResult {
    pub hit_rect: Option<Rect>,
    pub visual_rect: Option<Rect>,
    pub macros_rect: Option<Rect>,
    #[cfg(test)]
    pub close_btn: Option<Rect>,
    pub consumed_esc: bool,
    pub repaint: RepaintNeed,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_hud_chat_bar(
    ui: &mut egui::Ui,
    cx: &PanelContext<'_>,
    raid: &RaidUi,
    prefs: &bae_raid::RaidPrefs,
    area: Rect,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    time_flicks: i64,
    just_opened: bool,
    axes_shown: bool,
    prev_chat_bar: Option<Rect>,
    prev_chat_macros: Option<Rect>,
) -> ChatBarResult {
    let (orig_open, orig_focus, orig_scope, orig_text, orig_attach, orig_macros) =
        raid.read_draft(|d| {
            (
                d.hud_chat_open,
                d.hud_chat_focus,
                d.hud_chat_scope,
                d.hud_chat_text.clone(),
                d.hud_chat_attach_anchor,
                d.hud_macros_open,
            )
        });
    let mut open = orig_open;
    let mut focus_now = orig_focus;
    let mut scope = orig_scope;
    let mut text = orig_text.clone();
    let mut attach_anchor = orig_attach;
    let mut macros_open = orig_macros;

    let s = hud_scale(prefs);
    let ms = s.min(1.4);
    let locked = prefs.hud_locked;
    let alpha_f = if locked { LOCK_ALPHA } else { 1.0 };
    let font_px = 10.8 * ms;
    let bottom = area.bottom() - BOTTOM_RIGHT_MARGIN_Y;
    let left = area.left()
        + if axes_shown {
            BOTTOM_LEFT_AXES_INSET_X
        } else {
            TOP_LEFT_MARGIN
        };
    let pill_h = bottom_pill_height(s);
    let glass_border = Stroke::new(1.0, glass_border_color());

    if locked || !open {
        let hint =
            match prefs.chat_hotkey {
                ChatHotkey::ShiftEnter => tr("Post danmaku ({key})")
                    .replace("{key}", &platform_hotkey_label("Shift+Enter")),
                ChatHotkey::CtrlEnter => tr("Post danmaku ({key})")
                    .replace("{key}", &platform_hotkey_label("Ctrl+Enter")),
                ChatHotkey::Disabled => tr("Post danmaku").to_owned(),
            };
        let font = egui::FontId::proportional(10.8 * s);
        let fg = alpha_mul(Color32::from_gray(208), alpha_f);
        let g = ui.painter().layout_no_wrap(hint, font, fg);
        let pill_w = (g.size().x + 24.0 * s).min((area.width() - 120.0).max(90.0));
        let pill_rect = Rect::from_min_size(pos2(left, bottom - pill_h), vec2(pill_w, pill_h));
        if pill_rect.top() < area.top() {
            return ChatBarResult {
                hit_rect: None,
                visual_rect: None,
                macros_rect: None,
                #[cfg(test)]
                close_btn: None,
                consumed_esc: false,
                repaint: RepaintNeed::None,
            };
        }
        if locked {
            let p = ui.painter().with_clip_rect(area);
            p.rect_filled(
                pill_rect,
                pill_h * 0.5,
                alpha_mul(glass_capsule_fill(), alpha_f),
            );
            p.rect_stroke(
                pill_rect,
                pill_h * 0.5,
                Stroke::new(1.0, alpha_mul(glass_border_color(), alpha_f)),
                egui::StrokeKind::Inside,
            );
            p.galley(pill_rect.center() - g.size() * 0.5, g, fg);
            return ChatBarResult {
                hit_rect: None,
                visual_rect: Some(pill_rect),
                macros_rect: None,
                #[cfg(test)]
                close_btn: None,
                consumed_esc: false,
                repaint: RepaintNeed::None,
            };
        }
        let actual = ui
            .scope_builder(egui::UiBuilder::new().max_rect(pill_rect), |ui| {
                ui.set_clip_rect(area);
                // click_and_drag prevents dragging over the collapsed pill from panning canvas.
                let (rect, resp) =
                    ui.allocate_exact_size(pill_rect.size(), Sense::click_and_drag());
                let p = ui.painter();
                let bg = if resp.hovered() {
                    Color32::from_rgba_unmultiplied(24, 27, 36, 224)
                } else {
                    glass_capsule_fill()
                };
                let bd = if resp.hovered() {
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 24))
                } else {
                    glass_border
                };
                p.rect_filled(rect, pill_h * 0.5, bg);
                p.rect_stroke(rect, pill_h * 0.5, bd, egui::StrokeKind::Inside);
                p.galley(
                    rect.center() - g.size() * 0.5,
                    g,
                    if resp.hovered() { TEXT_PRIMARY } else { fg },
                );
                if resp.clicked() {
                    open = true;
                    focus_now = true;
                }
                rect
            })
            .inner;
        let repaint = if prev_chat_bar.is_none_or(|r| !rects_close(r, actual)) {
            RepaintNeed::Immediate
        } else {
            RepaintNeed::None
        };
        if open {
            raid.mutate_draft(|d| {
                d.hud_chat_open = true;
                d.hud_chat_focus = focus_now;
                d.hud_status_menu_open = false;
                d.hud_support_open = false;
                d.hud_round_menu_open = false;
                d.hud_settings_menu_open = false;
                d.hud_reminders_open = false;
                d.hud_missing_plugins_open = false;
            });
        }
        return ChatBarResult {
            hit_rect: Some(actual),
            visual_rect: Some(actual),
            macros_rect: None,
            #[cfg(test)]
            close_btn: None,
            consumed_esc: false,
            repaint,
        };
    }

    if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        raid.mutate_draft(|d| {
            d.hud_chat_open = false;
            d.hud_chat_focus = false;
            d.hud_macros_open = false;
        });
        return ChatBarResult {
            hit_rect: None,
            visual_rect: None,
            macros_rect: None,
            #[cfg(test)]
            close_btn: None,
            consumed_esc: true,
            repaint: RepaintNeed::Immediate,
        };
    }

    let bar_w = (area.width() - (left - area.left()) - 108.0).clamp(220.0, 490.0 * ms);
    let bar_h = pill_h;
    let bar_rect = Rect::from_min_size(pos2(left, bottom - bar_h), vec2(bar_w, bar_h));
    if bar_rect.top() < area.top() {
        return ChatBarResult {
            hit_rect: None,
            visual_rect: None,
            macros_rect: None,
            #[cfg(test)]
            close_btn: None,
            consumed_esc: false,
            repaint: RepaintNeed::None,
        };
    }

    let _ = ui.interact(
        bar_rect,
        ui.id().with("raid_hud_chat_blocker"),
        Sense::click_and_drag(),
    );
    if macros_open
        && !prefs.quick_macros.is_empty()
        && let Some(prev_macros) = prev_chat_macros
    {
        let _ = ui.interact(
            prev_macros,
            ui.id().with("raid_hud_chat_macros_blocker"),
            Sense::click_and_drag(),
        );
    }

    let make_anchor = |enabled: bool| -> Option<Anchor> {
        enabled.then(|| {
            Anchor::from_stage_paths(
                cx.stage,
                comp.clone(),
                None,
                None,
                Some(time_flicks),
                None,
                None,
                None,
            )
        })
    };

    let mut send_text: Option<String> = None;
    let mut close_now = false;
    let mut repaint = RepaintNeed::None;
    let chat_input_id = ui.id().with("raid_hud_chat_input");
    let input_focused = ui.ctx().memory(|m| m.has_focus(chat_input_id));
    #[cfg(test)]
    let mut close_btn_rect: Option<Rect> = None;

    let chat_mx = (9.0 * ms).round().clamp(7.0, 16.0) as i8;
    let chat_my = (3.0 * s).round().clamp(2.0, 6.0) as i8;
    let chat_inner_h = (bar_h - (chat_my as f32) * 2.0 - 2.0).max(18.0);

    let actual_bar = ui
        .scope_builder(egui::UiBuilder::new().max_rect(bar_rect), |ui| {
            ui.set_clip_rect(area);
            apply_hud_visuals(ui);
            egui::Frame::NONE
                .fill(glass_chat_fill())
                .stroke(Stroke::new(1.0, glass_chat_border_color(input_focused)))
                .corner_radius(bar_h * 0.5)
                .inner_margin(egui::Margin::symmetric(chat_mx, chat_my))
                .show(ui, |ui| {
                    ui.set_height(chat_inner_h);
                    ui.spacing_mut().interact_size.y = chat_inner_h;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0 * ms;
                        let scope_label = match scope {
                            HudChatScope::Comp => tr("This room"),
                            HudChatScope::Global => tr("Global feed"),
                        };
                        let scope_accent = match scope {
                            HudChatScope::Comp => REGION_COLOR,
                            HudChatScope::Global => PIN_COLOR,
                        };
                        if hud_flat_scope_toggle(
                            ui,
                            scope_label,
                            scope_accent,
                            font_px,
                            chat_inner_h,
                            ms,
                        )
                        .clicked()
                        {
                            scope = match scope {
                                HudChatScope::Comp => HudChatScope::Global,
                                HudChatScope::Global => HudChatScope::Comp,
                            };
                            focus_now = true;
                        }

                        paint_hairline_v(ui, chat_inner_h * 0.56, 1.0);

                        let remaining_w = ui.available_width().max(60.0);
                        ui.allocate_ui_with_layout(
                            vec2(remaining_w, chat_inner_h),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 2.0 * ms;

                                let close_resp = hud_icon_button(
                                    ui,
                                    vec2(chat_inner_h, chat_inner_h),
                                    false,
                                    DANGER_ACCENT,
                                    tr("Cancel"),
                                    |painter, rect, color| {
                                        paint_close_x(painter, rect.center(), 9.5 * ms, color)
                                    },
                                );
                                #[cfg(test)]
                                {
                                    close_btn_rect = Some(close_resp.rect);
                                }
                                if close_resp.clicked() {
                                    close_now = true;
                                }

                                let send_enabled = !text.trim().is_empty();
                                if hud_flat_text_btn(
                                    ui,
                                    tr("Send"),
                                    send_enabled,
                                    font_px,
                                    chat_inner_h,
                                    ms,
                                )
                                .clicked()
                                {
                                    send_text = Some(text.trim().to_owned());
                                    close_now = true;
                                }

                                if hud_flat_toggle(
                                    ui,
                                    tr("Quick phrases"),
                                    macros_open,
                                    SLATE_ACCENT,
                                    font_px,
                                    chat_inner_h,
                                    ms,
                                )
                                .on_hover_text(tr("Quick macros"))
                                .clicked()
                                {
                                    macros_open = !macros_open;
                                    focus_now = true;
                                }

                                if hud_flat_toggle(
                                    ui,
                                    "@",
                                    attach_anchor,
                                    SLATE_ACCENT,
                                    font_px,
                                    chat_inner_h,
                                    ms,
                                )
                                .on_hover_text(tr("Attach current anchor"))
                                .clicked()
                                {
                                    attach_anchor = !attach_anchor;
                                    focus_now = true;
                                }

                                let input_w = (ui.available_width() - 4.0 * ms).max(40.0);
                                let input_resp = ui
                                    .allocate_ui_with_layout(
                                        vec2(input_w, chat_inner_h),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.add(
                                                egui::TextEdit::singleline(&mut text)
                                                    .id(chat_input_id)
                                                    .frame(egui::Frame::NONE)
                                                    .text_color(TEXT_PRIMARY)
                                                    .font(egui::FontId::proportional(11.0 * ms))
                                                    .hint_text(
                                                        egui::RichText::new(tr("Danmaku text..."))
                                                            .color(TEXT_INACTIVE),
                                                    )
                                                    .desired_width(input_w),
                                            )
                                        },
                                    )
                                    .inner;
                                if focus_now {
                                    input_resp.request_focus();
                                    focus_now = false;
                                }
                                if ime_active_or_consume_enter(ui, &input_resp, just_opened) {
                                    if !text.trim().is_empty() {
                                        send_text = Some(text.trim().to_owned());
                                    }
                                    close_now = true;
                                }
                            },
                        );
                    });
                })
                .response
                .rect
        })
        .inner;

    let mut union_rect = actual_bar;
    let mut macro_rect_opt = None;

    if macros_open && !prefs.quick_macros.is_empty() {
        let zh = is_zh();
        let macro_top = area.top() + 8.0;
        let macro_h = (actual_bar.top() - 6.0 - macro_top).max(24.0);
        let macro_bounds = Rect::from_min_size(pos2(left, macro_top), vec2(bar_w, macro_h));
        let macro_rect = ui
            .scope_builder(
                egui::UiBuilder::new()
                    .max_rect(macro_bounds)
                    .layout(egui::Layout::bottom_up(egui::Align::Min)),
                |ui| {
                    ui.set_clip_rect(area);
                    apply_hud_visuals(ui);
                    egui::Frame::NONE
                        .fill(glass_popover_fill())
                        .stroke(Stroke::new(1.0, glass_popover_border_color()))
                        .corner_radius(10.0 * ms)
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(5.0 * ms, 4.0 * ms);
                                for m in &prefs.quick_macros {
                                    let label = m.text(zh);
                                    if hud_action_pill(ui, label, false, SLATE_ACCENT, font_px, ms)
                                        .clicked()
                                    {
                                        send_text = Some(label.to_owned());
                                        close_now = true;
                                    }
                                }
                            });
                        })
                        .response
                        .rect
                },
            )
            .inner;
        if prev_chat_macros.is_none_or(|r| !rects_close(r, macro_rect)) {
            repaint.merge(RepaintNeed::Immediate);
        }
        macro_rect_opt = Some(macro_rect);
        union_rect = union_rect.union(macro_rect);
    }

    if let Some(msg) = send_text {
        let anchor = make_anchor(attach_anchor);
        match scope {
            HudChatScope::Comp => {
                raid.push_action(RaidUiAction::SendCompChat {
                    comp_ae_id,
                    comp_path: comp.clone(),
                    text: msg,
                    anchor,
                });
            }
            HudChatScope::Global => {
                raid.push_action(RaidUiAction::SendChat { text: msg, anchor });
            }
        }
        text.clear();
    }

    if close_now {
        ui.memory_mut(|m| m.surrender_focus(chat_input_id));
        open = false;
        macros_open = false;
        focus_now = false;
    }

    if open != orig_open
        || focus_now != orig_focus
        || scope != orig_scope
        || text != orig_text
        || attach_anchor != orig_attach
        || macros_open != orig_macros
    {
        raid.mutate_draft(|d| {
            d.hud_chat_open = open;
            d.hud_chat_focus = focus_now;
            d.hud_chat_scope = scope;
            d.hud_chat_text = text;
            d.hud_chat_attach_anchor = attach_anchor;
            d.hud_macros_open = macros_open;
        });
    }

    ChatBarResult {
        hit_rect: Some(union_rect),
        visual_rect: Some(union_rect),
        macros_rect: macro_rect_opt,
        #[cfg(test)]
        close_btn: close_btn_rect,
        consumed_esc: false,
        repaint,
    }
}
