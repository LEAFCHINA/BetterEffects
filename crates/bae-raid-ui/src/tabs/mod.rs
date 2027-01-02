//! Narrow-width (260-320px) tabbed host inside `CollaboratorsPanel`:
//! 0 = Annotations, 1 = Party, 2 = Chat, plus plug-in `RaidTab`s.

mod chat;
mod comp;
mod party;
mod plugins;
mod project;

use bae_raid::{RECORD_PIN, RECORD_QUEST, RECORD_REGION};
use bae_ui::presence::MemberMenu;
use bae_ui::{PanelContext, tr};
use egui::Ui;

use crate::common::is_unresolved_state;
use crate::resource::{BUILTIN_TAB_COUNT, CollaboratorEntry, HudChatScope, RaidUi, RaidUiAction};

/// Test key storing each collaborator row's Follow button rect (matches `bae-ui-motion`).
pub const FOLLOW_BUTTON_TEST: &str = "presence.follow_button.rect";

/// Render the 4-tab collaboration UI inside `CollaboratorsPanel`.
pub fn collaborators_panel_ui(
    ui: &mut Ui,
    cx: &mut PanelContext<'_>,
    raid: &RaidUi,
    entries: &[CollaboratorEntry],
    member_menu: MemberMenu,
    on_jump: &mut dyn FnMut(&str, &mut PanelContext<'_>),
    on_toggle_follow: &mut dyn FnMut(&str, &mut PanelContext<'_>),
) {
    let prefs = bae_raid::current_raid_prefs();
    let active_tab = raid.active_tab();
    let (chat_badge, annotations_badge, party_badge, has_unread) = raid.read_state(|s| {
        let unread = s.unread_comms.saturating_add(s.unread_pings);
        let unresolved = s
            .records
            .iter()
            .filter(|r| {
                matches!(r.kind.as_str(), RECORD_PIN | RECORD_REGION | RECORD_QUEST)
                    && is_unresolved_state(r.state)
            })
            .count();
        let missing = s.plugin_report.required_missing.len();
        (
            unread,
            missing.saturating_add(unresolved),
            usize::from(s.active_ready_check.is_some()),
            s.unread_comms > 0 || s.unread_pings > 0,
        )
    });
    let viewing_global_chat =
        active_tab == 2 && raid.read_draft(|d| d.chat_scope == HudChatScope::Global);
    if viewing_global_chat && has_unread {
        raid.mutate_state(|s| s.mark_comms_read());
    }

    egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            let extra_headers = raid.extra_tab_headers();

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if tab_chip(ui, tr("Annotations"), annotations_badge, active_tab == 0).clicked() {
                    raid.set_active_tab(0);
                }
                if tab_chip(ui, tr("Party"), party_badge, active_tab == 1).clicked() {
                    raid.set_active_tab(1);
                }
                if tab_chip(ui, tr("Chat"), chat_badge, active_tab == 2).clicked() {
                    raid.set_active_tab(2);
                    if has_unread && raid.read_draft(|d| d.chat_scope == HudChatScope::Global) {
                        raid.mutate_state(|s| s.mark_comms_read());
                    }
                }
                for (i, (_id, title, badge)) in extra_headers.iter().enumerate() {
                    let tab_idx = BUILTIN_TAB_COUNT + i;
                    if tab_chip(ui, title, *badge, active_tab == tab_idx).clicked() {
                        raid.set_active_tab(tab_idx);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let pins_tip = if prefs.show_pins_overlay {
                        tr("Hide spatial pins")
                    } else {
                        tr("Show spatial pins")
                    };
                    if ui
                        .selectable_label(prefs.show_pins_overlay, tr("HUD Pins"))
                        .on_hover_text(pins_tip)
                        .clicked()
                    {
                        let mut next = (*prefs).clone();
                        next.show_pins_overlay = !next.show_pins_overlay;
                        raid.push_action(RaidUiAction::SavePrefs(next));
                    }
                    let dm_tip = if prefs.show_danmaku {
                        tr("Hide danmaku")
                    } else {
                        tr("Show danmaku")
                    };
                    if ui
                        .selectable_label(prefs.show_danmaku, tr("Danmaku"))
                        .on_hover_text(dm_tip)
                        .clicked()
                    {
                        let mut next = (*prefs).clone();
                        next.show_danmaku = !next.show_danmaku;
                        raid.push_action(RaidUiAction::SavePrefs(next));
                    }
                    let mute_tip = if prefs.mute {
                        tr("Unmute chimes")
                    } else {
                        tr("Mute chimes")
                    };
                    if ui
                        .selectable_label(!prefs.mute, tr("HUD Sound"))
                        .on_hover_text(mute_tip)
                        .clicked()
                    {
                        let mut next = (*prefs).clone();
                        next.mute = !next.mute;
                        raid.push_action(RaidUiAction::SavePrefs(next));
                    }
                });
            });

            ui.separator();

            match raid.active_tab() {
                0 => project::annotations_tab(ui, cx, raid),
                1 => party::party_tab(
                    ui,
                    cx,
                    raid,
                    entries,
                    member_menu,
                    on_jump,
                    on_toggle_follow,
                ),
                2 => chat::chat_tab(ui, cx, raid, &prefs),
                idx => raid.render_extra_tab(idx - BUILTIN_TAB_COUNT, ui, cx),
            }
        });
}

fn tab_chip(ui: &mut Ui, label: &str, badge: usize, selected: bool) -> egui::Response {
    let text = if badge > 0 {
        format!("{label} ({badge})")
    } else {
        label.to_owned()
    };
    ui.selectable_label(selected, egui::RichText::new(text).small())
}
