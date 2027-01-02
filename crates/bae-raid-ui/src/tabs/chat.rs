//! Unified Chat tab (index 3): segmented toggle between current composition chat
//! (default) and global channel (with unread badge), quick macros, and IME-safe composer.

use bae_motion::query;
use bae_raid::{Anchor, MAX_COMP_CHAT_MESSAGES, RaidPrefs};
use bae_ui::theme::color;
use bae_ui::{PanelContext, tr};
use egui::{Color32, Sense, Ui, vec2};

use crate::common::{first_comp_path, format_age, ime_active_or_consume_enter};
use crate::i18n::is_zh;
use crate::resource::{HudChatScope, RaidUi, RaidUiAction, now_ms};

struct FeedMessage {
    author_name: String,
    color: [u8; 3],
    ts_ms: i64,
    text: String,
    anchor: Option<Anchor>,
}

pub(super) fn chat_tab(ui: &mut Ui, cx: &mut PanelContext<'_>, raid: &RaidUi, prefs: &RaidPrefs) {
    let now = now_ms();
    let zh = is_zh();
    let active_comp = raid
        .read_draft(|d| d.active_comp_hint.clone())
        .or_else(|| first_comp_path(cx.stage));
    let active_comp_ae_id = active_comp
        .as_ref()
        .and_then(|c| cx.stage.ae_id(c))
        .and_then(|id| i32::try_from(id).ok());
    let fps = active_comp
        .as_ref()
        .and_then(|c| query::comp_info(cx.stage, c))
        .map_or(24.0, |i| i.frame_rate.as_f64());

    let (orig_scope, orig_draft, orig_attach) = raid.read_draft(|d| {
        let draft = match d.chat_scope {
            HudChatScope::Comp => d.comp_chat_text.clone(),
            HudChatScope::Global => d.chat_draft.clone(),
        };
        let attach = match d.chat_scope {
            HudChatScope::Comp => d.comp_chat_attach_anchor,
            HudChatScope::Global => d.attach_anchor,
        };
        (d.chat_scope, draft, attach)
    });
    let mut scope = orig_scope;
    let mut draft = orig_draft.clone();
    let mut attach_anchor = orig_attach;
    let global_unread = raid.read_state(|s| s.unread_comms.saturating_add(s.unread_pings));

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if ui
            .selectable_label(scope == HudChatScope::Comp, tr("This room"))
            .clicked()
        {
            scope = HudChatScope::Comp;
        }
        let global_label = if global_unread > 0 {
            format!("{} ({global_unread})", tr("Global channel"))
        } else {
            tr("Global channel").to_owned()
        };
        if ui
            .selectable_label(scope == HudChatScope::Global, global_label)
            .clicked()
        {
            scope = HudChatScope::Global;
            if global_unread > 0 {
                raid.mutate_state(|s| s.mark_comms_read());
            }
        }
    });
    if scope != orig_scope {
        let (new_draft, new_attach) = raid.mutate_draft(|d| {
            d.chat_scope = scope;
            match scope {
                HudChatScope::Comp => (d.comp_chat_text.clone(), d.comp_chat_attach_anchor),
                HudChatScope::Global => (d.chat_draft.clone(), d.attach_anchor),
            }
        });
        draft = new_draft;
        attach_anchor = new_attach;
    }
    ui.separator();

    if !prefs.quick_macros.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            for m in &prefs.quick_macros {
                let text = m.text(zh);
                if ui.small_button(text).clicked() {
                    let anchor =
                        attach_anchor
                            .then_some(active_comp.as_ref())
                            .flatten()
                            .map(|comp| {
                                Anchor::from_stage_paths(
                                    cx.stage,
                                    comp.clone(),
                                    None,
                                    None,
                                    None,
                                    None,
                                    None,
                                    None,
                                )
                            });
                    match scope {
                        HudChatScope::Comp => {
                            if let Some(comp) = active_comp.clone() {
                                raid.push_action(RaidUiAction::SendCompChat {
                                    comp_ae_id: active_comp_ae_id,
                                    comp_path: comp,
                                    text: text.to_owned(),
                                    anchor,
                                });
                            }
                        }
                        HudChatScope::Global => {
                            raid.push_action(RaidUiAction::SendChat {
                                text: text.to_owned(),
                                anchor,
                            });
                        }
                    }
                }
            }
        });
        ui.separator();
    }

    match scope {
        HudChatScope::Comp => {
            let Some(comp) = active_comp else {
                ui.label(egui::RichText::new(tr("No active composition.")).color(color::TEXT_DIM));
                return;
            };
            let comp_name = query::display_name_of(cx.stage, &comp);
            let messages = raid.read_state(|s| {
                s.comp_chat_messages(&comp, active_comp_ae_id)
                    .into_iter()
                    .map(|m| FeedMessage {
                        author_name: m.author_name,
                        color: m.color,
                        ts_ms: m.ts_ms,
                        text: m.text,
                        anchor: m.anchor,
                    })
                    .collect::<Vec<_>>()
            });
            ui.horizontal_wrapped(|ui| {
                ui.strong(&comp_name);
                ui.label(
                    egui::RichText::new(format!("({}/{MAX_COMP_CHAT_MESSAGES})", messages.len()))
                        .small()
                        .color(color::TEXT_DIM),
                );
            });
            ui.label(
                egui::RichText::new(
                    tr("Rolling last {n} messages")
                        .replace("{n}", &MAX_COMP_CHAT_MESSAGES.to_string()),
                )
                .small()
                .color(color::TEXT_DIM),
            );
            if let Some(text) = render_chat_feed_and_composer(
                ui,
                cx,
                egui::Id::new(("raid_comp_chat_scroll", comp.as_str())),
                &messages,
                tr("No comp chat messages yet."),
                &mut draft,
                &mut attach_anchor,
                fps,
                now,
            ) {
                let anchor = attach_anchor.then(|| {
                    Anchor::from_stage_paths(
                        cx.stage,
                        comp.clone(),
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                    )
                });
                raid.push_action(RaidUiAction::SendCompChat {
                    comp_ae_id: active_comp_ae_id,
                    comp_path: comp,
                    text,
                    anchor,
                });
            }
            if draft != orig_draft || attach_anchor != orig_attach {
                raid.mutate_draft(|d| {
                    d.comp_chat_text = draft;
                    d.comp_chat_attach_anchor = attach_anchor;
                });
            }
        }
        HudChatScope::Global => {
            let messages = raid.read_state(|s| {
                s.chat
                    .iter()
                    .map(|m| FeedMessage {
                        author_name: m.author_name.clone(),
                        color: m.color,
                        ts_ms: m.ts_ms,
                        text: m.text.clone(),
                        anchor: m.anchor.clone(),
                    })
                    .collect::<Vec<_>>()
            });
            if let Some(text) = render_chat_feed_and_composer(
                ui,
                cx,
                egui::Id::new("raid_global_comms_scroll"),
                &messages,
                tr("No messages yet."),
                &mut draft,
                &mut attach_anchor,
                fps,
                now,
            ) {
                let anchor = attach_anchor
                    .then_some(active_comp.as_ref())
                    .flatten()
                    .map(|comp| {
                        Anchor::from_stage_paths(
                            cx.stage,
                            comp.clone(),
                            None,
                            None,
                            None,
                            None,
                            None,
                            None,
                        )
                    });
                raid.push_action(RaidUiAction::SendChat { text, anchor });
            }
            if draft != orig_draft || attach_anchor != orig_attach {
                raid.mutate_draft(|d| {
                    d.chat_draft = draft;
                    d.attach_anchor = attach_anchor;
                });
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_chat_feed_and_composer(
    ui: &mut Ui,
    cx: &mut PanelContext<'_>,
    scroll_id: egui::Id,
    messages: &[FeedMessage],
    empty_label: &str,
    draft: &mut String,
    attach_anchor: &mut bool,
    fps: f64,
    now: i64,
) -> Option<String> {
    let composer_h = 30.0;
    let scroll_h = (ui.available_height() - composer_h).max(60.0);
    egui::ScrollArea::vertical()
        .id_salt(scroll_id)
        .max_height(scroll_h)
        .stick_to_bottom(true)
        .show(ui, |ui| {
            if messages.is_empty() {
                ui.label(
                    egui::RichText::new(empty_label)
                        .small()
                        .color(color::TEXT_DIM),
                );
                return;
            }
            for msg in messages {
                ui.horizontal_wrapped(|ui| {
                    let dot = ui.allocate_exact_size(vec2(8.0, 12.0), Sense::hover()).0;
                    ui.painter().circle_filled(
                        dot.center(),
                        3.5,
                        Color32::from_rgb(msg.color[0], msg.color[1], msg.color[2]),
                    );
                    ui.label(egui::RichText::new(&msg.author_name).small().strong());
                    ui.label(
                        egui::RichText::new(format_age(now, msg.ts_ms))
                            .small()
                            .color(color::TEXT_DIM),
                    );
                });
                ui.label(egui::RichText::new(&msg.text).small());
                if let Some(anchor) = &msg.anchor
                    && ui.small_button(anchor.format_chip(cx.stage, fps)).clicked()
                {
                    let inv = anchor.to_goto_invocation();
                    cx.invoke_with(&inv.id, inv.params);
                }
                ui.add_space(4.0);
            }
        });

    ui.separator();
    let mut submitted = None;
    ui.horizontal(|ui| {
        if ui
            .selectable_label(*attach_anchor, "@")
            .on_hover_text(tr("Attach current anchor"))
            .clicked()
        {
            *attach_anchor = !*attach_anchor;
        }
        let resp = ui.add(
            egui::TextEdit::singleline(draft)
                .hint_text(tr("Message..."))
                .desired_width((ui.available_width() - 62.0).max(80.0)),
        );
        let send_clicked = ui
            .add_enabled(!draft.trim().is_empty(), egui::Button::new(tr("Send")))
            .clicked();
        let enter_send = ime_active_or_consume_enter(ui, &resp, false) && !draft.trim().is_empty();
        if send_clicked || enter_send {
            submitted = Some(draft.trim().to_owned());
            draft.clear();
            resp.request_focus();
        }
    });
    submitted
}
