//! Party tab (index 2): summon party button, inline editable assignment ("My assignment"),
//! and roster displaying Myself first followed by all online teammates with assignments.

use std::collections::BTreeMap;

use bae_motion::query;
use bae_raid::{Anchor, RaidConnectionState, ReadyVoteState, StatusSlot};
use bae_ui::presence::MemberMenu;
use bae_ui::theme::{self, color};
use bae_ui::{PanelContext, tr};
use egui::{Align2, Color32, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::common::{
    AMBER_ACCENT, connection_display, first_comp_path, ime_active_or_consume_enter, ink_on,
    status_display,
};
use crate::resource::{CollaboratorEntry, RaidUi, RaidUiAction};
use crate::tabs::FOLLOW_BUTTON_TEST;

const ROW_H: f32 = 44.0;
const FOLLOW_COL_W: f32 = 76.0;
const MENU_COL_W: f32 = 24.0;

pub(super) fn party_tab(
    ui: &mut Ui,
    cx: &mut PanelContext<'_>,
    raid: &RaidUi,
    entries: &[CollaboratorEntry],
    member_menu: MemberMenu,
    on_jump: &mut dyn FnMut(&str, &mut PanelContext<'_>),
    on_toggle_follow: &mut dyn FnMut(&str, &mut PanelContext<'_>),
) {
    let active_comp = raid
        .read_draft(|d| d.active_comp_hint.clone())
        .or_else(|| first_comp_path(cx.stage));
    let (connection, local_id, local_name, local_color, local_status, peer_statuses, assignments) =
        raid.read_state(|s| {
            let map = s
                .peers
                .iter()
                .filter_map(|(k, v)| v.status.clone().map(|st| (k.clone(), st)))
                .collect::<BTreeMap<_, _>>();
            let assignments = s
                .member_assignments()
                .into_iter()
                .map(|(k, v)| (k, v.work))
                .collect::<BTreeMap<_, _>>();
            (
                s.connection,
                s.local_client_id().to_owned(),
                s.local_name().to_owned(),
                s.local_color(),
                s.local_wire.status.clone(),
                map,
                assignments,
            )
        });

    if !connection.is_collab_active() {
        let solo_on = raid.read_draft(|d| d.solo_collab_enabled);
        egui::Frame::NONE
            .fill(Color32::from_rgb(28, 30, 36))
            .stroke(Stroke::new(1.0, color::DIVIDER))
            .corner_radius(4.0)
            .inner_margin(egui::Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(egui::RichText::new(tr("Solo collab mode")).small().strong());
                    if ui.small_button(tr("Teams & Connect...")).clicked() {
                        cx.invoke("collab.teams");
                    }
                    let toggle_label = if solo_on {
                        tr("Exit solo collab")
                    } else {
                        tr("Enable solo collab")
                    };
                    if ui.small_button(toggle_label).clicked() {
                        raid.mutate_draft(|d| d.solo_collab_enabled = !solo_on);
                    }
                });
            });
        ui.add_space(4.0);
    } else if connection != RaidConnectionState::Connected {
        let (dot_color, conn_label) = connection_display(connection);
        egui::Frame::NONE
            .fill(Color32::from_rgb(38, 32, 24))
            .stroke(Stroke::new(1.0, dot_color))
            .corner_radius(4.0)
            .inner_margin(egui::Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let dot = ui.allocate_exact_size(vec2(8.0, 12.0), Sense::hover()).0;
                    ui.painter().circle_filled(dot.center(), 3.5, dot_color);
                    ui.label(egui::RichText::new(conn_label).small().strong());
                    if connection == RaidConnectionState::Offline
                        && ui.small_button(tr("Teams & Connect...")).clicked()
                    {
                        cx.invoke("collab.teams");
                    }
                });
            });
        ui.add_space(4.0);
    }

    // Clean top bar: Summon party + Ready check toggle + inline editable My assignment.
    let (active_check, unassigned) = raid.read_state(|s| {
        (
            s.active_ready_check.clone(),
            s.ready_check_unassigned_online(),
        )
    });
    let (orig_rc_open, orig_prompt, orig_reason) = raid.read_draft(|d| {
        (
            d.ready_check_composer_open,
            d.ready_check_prompt.clone(),
            d.ready_vote_reason.clone(),
        )
    });
    let mut rc_open = orig_rc_open;
    let mut rc_prompt = orig_prompt.clone();
    let mut rc_reason = orig_reason.clone();
    let saved_my_work = assignments.get(&local_id).cloned().unwrap_or_default();
    let orig_draft = raid.read_draft(|d| d.my_assignment_draft.clone());
    let mut draft_work = orig_draft.clone().unwrap_or_else(|| saved_my_work.clone());
    let mut save_work = false;

    egui::Frame::NONE
        .fill(Color32::from_rgb(28, 30, 36))
        .stroke(Stroke::new(1.0, color::DIVIDER))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if let Some(comp) = active_comp.clone()
                    && ui.small_button(tr("Summon party")).clicked()
                {
                    let anchor = Anchor::from_stage_paths(
                        cx.stage, comp, None, None, None, None, None, None,
                    );
                    raid.push_action(RaidUiAction::SendSummon {
                        message: tr("Come look at this frame").to_owned(),
                        anchor,
                    });
                }
                let rc_active = active_check.is_some() || rc_open;
                if ui
                    .selectable_label(rc_active, egui::RichText::new(tr("Ready check")).small())
                    .clicked()
                {
                    rc_open = !rc_open;
                }
            });
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(tr("My assignment")).small().strong());
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut draft_work)
                        .hint_text(tr("e.g. 1-30"))
                        .desired_width((ui.available_width() - 56.0).max(70.0)),
                );
                let enter = ime_active_or_consume_enter(ui, &resp, false);
                let save_clicked = ui.small_button(tr("Save")).clicked();
                if enter || save_clicked {
                    save_work = true;
                }
            });
        });

    if rc_open || active_check.is_some() {
        ui.add_space(4.0);
        if !unassigned.is_empty() {
            egui::Frame::NONE
                .fill(Color32::from_rgb(48, 36, 22))
                .stroke(Stroke::new(1.0, AMBER_ACCENT))
                .corner_radius(4.0)
                .inner_margin(egui::Margin::symmetric(6, 4))
                .show(ui, |ui| {
                    let msg = tr("Members missing assignment: {names}")
                        .replace("{names}", &unassigned.join(", "));
                    ui.label(
                        egui::RichText::new(msg)
                            .small()
                            .color(Color32::from_rgb(255, 220, 168)),
                    );
                });
            ui.add_space(3.0);
        }
        if rc_open {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut rc_prompt)
                        .hint_text(tr("Export ready?"))
                        .desired_width((ui.available_width() - 88.0).max(80.0)),
                );
                if ui.small_button(tr("Start check")).clicked() {
                    let prompt = if rc_prompt.trim().is_empty() {
                        tr("Export ready?").to_owned()
                    } else {
                        rc_prompt.trim().to_owned()
                    };
                    raid.push_action(RaidUiAction::StartReadyCheck { prompt });
                    rc_prompt.clear();
                    rc_open = false;
                }
            });
        }
        if let Some(check) = active_check {
            let ready = check.ready_count();
            let not_ready = check.not_ready_count();
            let total_expected = entries
                .len()
                .saturating_add(1)
                .max(ready + not_ready)
                .max(1);
            let waiting = total_expected.saturating_sub(ready + not_ready);
            ui.add_space(3.0);
            egui::Frame::NONE
                .fill(Color32::from_rgb(32, 36, 34))
                .stroke(Stroke::new(1.0, Color32::from_rgb(86, 194, 113)))
                .corner_radius(4.0)
                .inner_margin(egui::Margin::same(6))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(format!("{}: {}", check.starter_name, check.prompt))
                            .small()
                            .strong(),
                    );
                    let (bar, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(bar, 2.0, Color32::from_rgb(60, 60, 66));
                    let r_w = bar.width() * (ready as f32 / total_expected as f32);
                    let n_w = bar.width() * (not_ready as f32 / total_expected as f32);
                    if r_w > 0.0 {
                        p.rect_filled(
                            Rect::from_min_size(bar.min, vec2(r_w, bar.height())),
                            2.0,
                            Color32::from_rgb(86, 194, 113),
                        );
                    }
                    if n_w > 0.0 {
                        p.rect_filled(
                            Rect::from_min_size(
                                pos2(bar.left() + r_w, bar.top()),
                                vec2(n_w, bar.height()),
                            ),
                            2.0,
                            Color32::from_rgb(235, 92, 82),
                        );
                    }
                    ui.label(
                        egui::RichText::new(format!(
                            "{}: {ready} · {}: {not_ready} · {}: {waiting}",
                            tr("Vote ready"),
                            tr("Not ready"),
                            tr("Waiting")
                        ))
                        .small()
                        .color(color::TEXT_DIM),
                    );
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut rc_reason)
                                .hint_text(tr("Optional reason..."))
                                .desired_width((ui.available_width() - 120.0).max(70.0)),
                        );
                        let reason =
                            (!rc_reason.trim().is_empty()).then(|| rc_reason.trim().to_owned());
                        if ui.small_button(tr("Vote ready")).clicked() {
                            raid.push_action(RaidUiAction::VoteReadyCheck {
                                check_id: check.check_id.clone(),
                                state: ReadyVoteState::Ready,
                                reason,
                            });
                        } else if ui.small_button(tr("Not ready")).clicked() {
                            raid.push_action(RaidUiAction::VoteReadyCheck {
                                check_id: check.check_id,
                                state: ReadyVoteState::NotReady,
                                reason,
                            });
                        }
                    });
                });
        }
    }

    if rc_open != orig_rc_open || rc_prompt != orig_prompt || rc_reason != orig_reason {
        raid.mutate_draft(|d| {
            d.ready_check_composer_open = rc_open;
            d.ready_check_prompt = rc_prompt;
            d.ready_vote_reason = rc_reason;
        });
    }

    if save_work {
        raid.push_action(RaidUiAction::SetMemberAssignment {
            work: draft_work.trim().to_owned(),
        });
        raid.mutate_draft(|d| d.my_assignment_draft = None);
    } else if draft_work != orig_draft.clone().unwrap_or_else(|| saved_my_work.clone()) {
        raid.mutate_draft(|d| d.my_assignment_draft = Some(draft_work));
    }

    ui.separator();

    let local_location = active_comp
        .as_ref()
        .map(|p| query::display_name_of(cx.stage, p))
        .unwrap_or_default();
    let local_color32 = Color32::from_rgb(local_color[0], local_color[1], local_color[2]);
    let local_display_name = tr("{name} (Me)").replace("{name}", &local_name);
    let my_work_label = if saved_my_work.trim().is_empty() {
        tr("Unassigned").to_owned()
    } else {
        saved_my_work.clone()
    };

    let has_menu_col =
        !matches!(member_menu, MemberMenu::Hidden) && entries.iter().any(|e| !e.is_agent);

    egui::ScrollArea::vertical()
        .id_salt("raid_party_roster_scroll")
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;

            // Myself always appears first.
            paint_roster_row(
                ui,
                local_color32,
                &local_display_name,
                &my_work_label,
                saved_my_work.trim().is_empty(),
                local_status.as_ref(),
                &local_location,
                None,
                has_menu_col,
                MemberMenu::Hidden,
                cx.resources,
            );

            if entries.is_empty() {
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(tr("Only you are editing."))
                        .small()
                        .color(color::TEXT_DIM),
                );
                return;
            }

            for entry in entries {
                let work = assignments
                    .get(&entry.id)
                    .map(String::as_str)
                    .filter(|w| !w.trim().is_empty());
                let work_label = work.unwrap_or(tr("Unassigned"));
                let row_menu = if entry.is_agent {
                    MemberMenu::Hidden
                } else {
                    member_menu
                };
                let (clicked_row, clicked_follow) = paint_roster_row(
                    ui,
                    entry.color,
                    &entry.name,
                    work_label,
                    work.is_none(),
                    peer_statuses.get(&entry.id),
                    &entry.location,
                    Some(entry),
                    has_menu_col,
                    row_menu,
                    cx.resources,
                );
                if clicked_follow {
                    on_toggle_follow(&entry.id, cx);
                } else if clicked_row {
                    if let Some(comp) = active_comp.clone() {
                        raid.mutate_draft(|d| {
                            if d.return_anchor.is_none() {
                                d.return_anchor = Some(Anchor::from_stage_paths(
                                    cx.stage, comp, None, None, None, None, None, None,
                                ));
                            }
                        });
                    }
                    on_jump(&entry.id, cx);
                }
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn paint_roster_row(
    ui: &mut Ui,
    dot_color: Color32,
    name: &str,
    work_label: &str,
    work_missing: bool,
    status: Option<&StatusSlot>,
    location: &str,
    peer_entry: Option<&CollaboratorEntry>,
    has_menu_col: bool,
    row_menu: MemberMenu,
    resources: &bae_app::Resources,
) -> (bool, bool) {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW_H));
    let resp = if let Some(entry) = peer_entry {
        ui.interact(
            rect,
            ui.id().with(("raid_person", entry.id.as_str())),
            Sense::click(),
        )
    } else {
        ui.interact(rect, ui.id().with("raid_person_self"), Sense::hover())
    };
    let p = ui.painter();
    if peer_entry.is_some() && resp.hovered() {
        p.rect_filled(rect, 0.0, color::HOVER);
    }
    p.circle_filled(pos2(rect.left() + 8.0, rect.top() + 14.0), 5.0, dot_color);
    let bold = theme::bold(ui.ctx(), theme::metrics::FONT_SIZE).unwrap_or_else(theme::body);
    let name_g = p.layout_no_wrap(name.to_owned(), bold, color::TEXT_STRONG);
    let name_x = rect.left() + 20.0;
    // Reserve the right-hand Follow (and optional member menu) columns on EVERY row
    // so status pills align vertically across self and peers.
    let right = rect.right() - if has_menu_col { MENU_COL_W } else { 0.0 };
    let max_top_x = right - FOLLOW_COL_W - 6.0;

    // Reserve the right-aligned status pill FIRST so narrow panels never hide it.
    let (pill_color, pill_label) = status_display(status);
    let is_auto = status.is_none_or(|st| st.auto);
    let text_color = if is_auto {
        pill_color
    } else {
        ink_on(pill_color)
    };
    let pill_g = p.layout_no_wrap(pill_label, theme::small(), text_color);
    let pill_size = pill_g.size() + vec2(8.0, 2.0);
    let pill_right = max_top_x;
    let pill_left = (pill_right - pill_size.x).max(name_x + 28.0);
    let pill_rect = Rect::from_min_size(pos2(pill_left, rect.top() + 7.0), pill_size);
    if is_auto {
        p.rect_stroke(
            pill_rect,
            3.0,
            Stroke::new(1.0, pill_color),
            egui::StrokeKind::Inside,
        );
    } else {
        p.rect_filled(pill_rect, 3.0, pill_color);
    }
    p.with_clip_rect(pill_rect)
        .galley(pill_rect.min + vec2(4.0, 1.0), pill_g, text_color);

    // Clip name and truncated assignment strictly to the space left of the status pill.
    let text_max_x = (pill_rect.left() - 6.0).max(name_x);
    let text_clip = rect.with_max_x(text_max_x);
    p.with_clip_rect(text_clip).galley(
        pos2(name_x, rect.top() + 14.0 - name_g.size().y / 2.0),
        name_g.clone(),
        color::TEXT_STRONG,
    );

    let work_x = name_x + name_g.size().x + 6.0;
    let avail_work_w = text_max_x - work_x;
    if avail_work_w > 10.0 {
        let work_col = if work_missing {
            color::TEXT_DIM
        } else {
            Color32::from_rgb(186, 212, 245)
        };
        let raw_work = format!("· {work_label}");
        let mut work_g = p.layout_no_wrap(raw_work.clone(), theme::small(), work_col);
        if work_g.size().x > avail_work_w {
            let mut chars: Vec<char> = raw_work.chars().collect();
            while !chars.is_empty() {
                chars.pop();
                let candidate = format!("{}…", chars.iter().collect::<String>());
                let g = p.layout_no_wrap(candidate, theme::small(), work_col);
                if g.size().x <= avail_work_w || chars.len() <= 1 {
                    work_g = g;
                    break;
                }
            }
        }
        p.with_clip_rect(text_clip).galley(
            pos2(work_x, rect.top() + 14.0 - work_g.size().y / 2.0),
            work_g,
            work_col,
        );
    }

    p.with_clip_rect(rect.with_max_x(max_top_x)).text(
        pos2(rect.left() + 20.0, rect.top() + 31.0),
        Align2::LEFT_CENTER,
        location,
        theme::small(),
        color::TEXT,
    );

    let mut clicked_follow = false;
    let mut clicked_row = false;
    if let Some(entry) = peer_entry {
        let button = Rect::from_min_max(
            pos2(right - FOLLOW_COL_W, rect.top() + 10.0),
            pos2(right - 4.0, rect.top() + 30.0),
        );
        clicked_follow = follow_button(ui, button, entry).clicked();
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                egui::Id::new((FOLLOW_BUTTON_TEST, entry.id.as_str())),
                button,
            );
        });
        let resp = bae_ui::Accessible::labeled(
            resp,
            egui::WidgetType::Button,
            &format!("{} {location}", entry.name),
        );
        let clicked_menu = if !matches!(row_menu, MemberMenu::Hidden) {
            paint_member_menu(ui, &resp, &entry.id, row_menu, resources)
        } else {
            false
        };
        if !clicked_follow && !clicked_menu && resp.clicked() {
            clicked_row = true;
        }
        resp.on_hover_text(tr("Click to go where they are."));
    }

    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, color::SEPARATOR),
    );
    (clicked_row, clicked_follow)
}

fn paint_member_menu(
    ui: &Ui,
    row: &egui::Response,
    person_id: &str,
    menu: MemberMenu,
    resources: &bae_app::Resources,
) -> bool {
    let area = Rect::from_center_size(
        pos2(row.rect.right() - MENU_COL_W / 2.0, row.rect.top() + 20.0),
        vec2(MENU_COL_W, 24.0),
    );
    let more = ui.interact(area, row.id.with("more"), Sense::click());
    let clicked = more.clicked();
    let more = bae_ui::Accessible::labeled(more, egui::WidgetType::Button, tr("Member options"))
        .on_hover_text(tr("Member options"));
    ui.painter().text(
        area.center(),
        Align2::CENTER_CENTER,
        "•••",
        theme::small(),
        color::TEXT,
    );
    let mut items = |ui: &mut Ui| match menu {
        MemberMenu::Folder => {
            ui.weak(tr(
                "To remove this person, revoke their folder permissions.",
            ));
        }
        MemberMenu::Owner(open) => {
            if ui.button(tr("Remove...")).clicked() {
                ui.close();
                open(resources, person_id);
            }
        }
        MemberMenu::Hidden => {}
    };
    bae_ui::native_menu::context_menu(row, &mut items);
    let popup = bae_ui::native_menu::on_press(&more, egui::Popup::menu(&more));
    bae_ui::native_menu::show_popup(popup, &mut items);
    clicked
}

fn follow_button(ui: &Ui, rect: Rect, entry: &CollaboratorEntry) -> egui::Response {
    let label = if entry.following {
        tr("Following")
    } else {
        tr("Follow")
    };
    let resp = ui.interact(
        rect,
        ui.id().with(("follow", entry.id.as_str())),
        Sense::click(),
    );
    let p = ui.painter();
    let (fill, ink) = if entry.following {
        (entry.color, ink_on(entry.color))
    } else if resp.hovered() {
        (color::HOVER, color::TEXT_STRONG)
    } else {
        (Color32::TRANSPARENT, color::TEXT)
    };
    p.rect_filled(rect, 3.0, fill);
    if !entry.following {
        p.rect_stroke(
            rect,
            3.0,
            Stroke::new(1.0, color::DIVIDER),
            egui::StrokeKind::Inside,
        );
    }
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        theme::small(),
        ink,
    );
    bae_ui::Accessible::labeled(
        resp,
        egui::WidgetType::Button,
        &format!("{label} {}", entry.name),
    )
}
