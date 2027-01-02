//! Unified Annotations tab (index 0): single-row filter + memo + round menu toolbar,
//! optional project memos, comp-grouped spatial annotation accordion (active comp expanded
//! first, others collapsed), and collapsible plugin checkup bar at the bottom.

use std::collections::BTreeMap;

use bae_model::PrimPath;
use bae_motion::query;
use bae_raid::{RECORD_PIN, RECORD_QUEST, RECORD_REGION, RaidRecord, RecordState, Reply};
use bae_ui::theme::color;
use bae_ui::{PanelContext, tr};
use egui::{Color32, Stroke, Ui, vec2};

use crate::common::{
    AMBER_ACCENT, anchor_matches_comp, first_comp_path, ime_active_or_consume_enter,
    is_unresolved_state, record_badge_label, record_state_label,
};
use crate::resource::{BoardFilter, RaidDraft, RaidUi, RaidUiAction, anchor_for_record, now_ms};
use crate::tabs::comp::{render_comp_annotation_rows, render_round_menu_button};
use crate::tabs::plugins::plugin_checkup_section;

pub(super) fn annotations_tab(ui: &mut Ui, cx: &mut PanelContext<'_>, raid: &RaidUi) {
    let now = now_ms();
    let active_comp = raid
        .read_draft(|d| d.active_comp_hint.clone())
        .or_else(|| first_comp_path(cx.stage));
    let active_comp_ae_id = active_comp
        .as_ref()
        .and_then(|c| cx.stage.ae_id(c))
        .and_then(|id| i32::try_from(id).ok());

    let (all_rounds, active_round, has_resolved_memos) = raid.read_state(|s| {
        let rounds = s.all_rounds();
        let latest = rounds.last().copied().unwrap_or(1);
        let active_r = active_comp
            .as_ref()
            .map_or(latest, |c| s.active_round_for(c, active_comp_ae_id));
        let done_memos = s
            .records
            .iter()
            .any(|r| r.kind == RECORD_QUEST && r.state == RecordState::Resolved);
        (rounds, active_r, done_memos)
    });
    let latest_round = all_rounds.last().copied().unwrap_or(1);
    let viewing_round = raid.read_draft(|d| {
        active_comp.as_ref().map_or_else(
            || d.project_viewing_round.unwrap_or(latest_round).max(1),
            |c| d.viewing_round_for(c, active_comp_ae_id, active_round),
        )
    });
    let is_archived = active_comp.as_ref().is_some_and(|c| {
        raid.read_state(|s| s.is_round_archived(c, active_comp_ae_id, viewing_round))
    });

    let (orig_filter, orig_composer_open) =
        raid.read_draft(|d| (d.board_filter, d.quest_composer_open));
    let mut filter = orig_filter;
    let mut composer_open = orig_composer_open;

    egui::ScrollArea::vertical()
        .id_salt("raid_annotations_tab_scroll")
        .show(ui, |ui| {
            // Single compact toolbar row: filters on the left, + Memo & V{n} ▾ on the right.
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 3.0);
                for (f, label) in [
                    (BoardFilter::Open, tr("Unresolved")),
                    (BoardFilter::ThisComp, tr("This comp")),
                    (BoardFilter::All, tr("All")),
                ] {
                    if ui
                        .selectable_label(filter == f, egui::RichText::new(label).small())
                        .clicked()
                    {
                        filter = f;
                    }
                }
                if ui
                    .selectable_label(
                        composer_open,
                        egui::RichText::new(format!("+ {}", tr("Add memo"))).small(),
                    )
                    .clicked()
                {
                    composer_open = !composer_open;
                }
                render_round_menu_button(
                    ui,
                    raid,
                    active_comp.as_ref(),
                    active_comp_ae_id,
                    viewing_round,
                    active_round,
                    has_resolved_memos,
                );
            });

            if filter != orig_filter || composer_open != orig_composer_open {
                raid.mutate_draft(|d| {
                    d.board_filter = filter;
                    d.quest_composer_open = composer_open;
                });
            }

            if is_archived && let Some(comp) = active_comp.as_ref() {
                ui.add_space(3.0);
                egui::Frame::NONE
                    .fill(Color32::from_rgb(56, 40, 22))
                    .stroke(Stroke::new(1.0, AMBER_ACCENT))
                    .corner_radius(4.0)
                    .inner_margin(egui::Margin::symmetric(6, 4))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let label = tr("Read-only · V{n} archived")
                                .replace("{n}", &viewing_round.to_string());
                            ui.label(
                                egui::RichText::new(label)
                                    .small()
                                    .color(Color32::from_rgb(255, 220, 168)),
                            );
                            let back = tr("Back to V{n}").replace("{n}", &active_round.to_string());
                            if ui.small_button(back).clicked() {
                                raid.mutate_draft(|d| {
                                    d.project_viewing_round = None;
                                    d.set_viewing_round(comp, active_comp_ae_id, None);
                                });
                            }
                        });
                    });
            }

            ui.separator();

            if composer_open {
                memo_composer(ui, cx, raid, active_comp.as_ref(), active_comp_ae_id, now);
                ui.add_space(4.0);
            }

            let active_fps = active_comp
                .as_ref()
                .and_then(|c| query::comp_info(cx.stage, c))
                .map_or(24.0, |i| i.frame_rate.as_f64());
            let has_memos = memos_section(
                ui,
                cx,
                raid,
                filter,
                active_comp.as_ref(),
                active_comp_ae_id,
                active_fps,
                now,
            );
            if has_memos {
                ui.separator();
            }

            comp_grouped_annotations(
                ui,
                cx,
                raid,
                filter,
                active_comp.as_ref(),
                active_comp_ae_id,
                viewing_round,
                now,
            );

            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);
            plugin_checkup_section(ui, raid, now);
        });
}

fn memo_composer(
    ui: &mut Ui,
    cx: &PanelContext<'_>,
    raid: &RaidUi,
    active_comp: Option<&PrimPath>,
    active_comp_ae_id: Option<i32>,
    now: i64,
) {
    let local_name = raid.read_state(|s| s.local_name().to_owned());
    let (orig_title, orig_body) =
        raid.read_draft(|d| (d.quest_title.clone(), d.quest_body.clone()));
    let mut q_title = orig_title.clone();
    let mut q_body = orig_body.clone();
    let mut close = false;

    egui::Frame::NONE
        .fill(Color32::from_rgb(30, 30, 34))
        .stroke(Stroke::new(1.0, color::DIVIDER))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut q_title)
                    .hint_text(tr("Memo title..."))
                    .desired_width(f32::INFINITY),
            );
            ui.add(
                egui::TextEdit::singleline(&mut q_body)
                    .hint_text(tr("Details (optional)..."))
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!q_title.trim().is_empty(), egui::Button::new(tr("Create")))
                    .clicked()
                {
                    let active_round = active_comp.map_or(1, |comp| {
                        raid.read_state(|s| s.active_round_for(comp, active_comp_ae_id))
                    });
                    let anchor = active_comp.map(|comp| {
                        bae_raid::Anchor::from_stage_paths(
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
                    let rec = RaidRecord::new_quest_in_round(
                        anchor,
                        q_title.trim(),
                        q_body.trim(),
                        &local_name,
                        None,
                        active_round,
                        now,
                    );
                    raid.push_action(RaidUiAction::UpsertRecord(rec));
                    q_title.clear();
                    q_body.clear();
                    close = true;
                }
                if ui.small_button(tr("Cancel")).clicked() {
                    close = true;
                }
            });
        });

    if close || q_title != orig_title || q_body != orig_body {
        raid.mutate_draft(|d| {
            d.quest_title = q_title;
            d.quest_body = q_body;
            if close {
                d.quest_composer_open = false;
            }
        });
    }
}

/// Optional project memos list: hidden completely (0 px) when no matching memos exist.
#[allow(clippy::too_many_arguments)]
fn memos_section(
    ui: &mut Ui,
    cx: &mut PanelContext<'_>,
    raid: &RaidUi,
    filter: BoardFilter,
    active_comp: Option<&PrimPath>,
    active_comp_ae_id: Option<i32>,
    fps: f64,
    now: i64,
) -> bool {
    let memos = raid.read_state(|s| {
        s.records
            .iter()
            .filter(|r| r.kind == RECORD_QUEST)
            .filter(|r| match filter {
                BoardFilter::Open => is_unresolved_state(r.state),
                BoardFilter::All => r.state != RecordState::Archived,
                BoardFilter::ThisComp => {
                    r.state != RecordState::Archived
                        && active_comp.is_some_and(|c| {
                            r.anchor
                                .as_ref()
                                .is_some_and(|a| anchor_matches_comp(a, c, active_comp_ae_id))
                        })
                }
            })
            .cloned()
            .collect::<Vec<_>>()
    });
    if memos.is_empty() {
        return false;
    }

    let local_name = raid.read_state(|s| s.local_name().to_owned());
    let (orig_expanded, orig_reply_draft) = raid.read_draft(|d| {
        let reply = d
            .expanded_record_id
            .as_deref()
            .and_then(|id| d.reply_drafts.get(id).cloned())
            .unwrap_or_default();
        (d.expanded_record_id.clone(), reply)
    });
    let mut expanded = orig_expanded.clone();
    let mut expanded_reply = orig_reply_draft.clone();
    let mut reply_target_id: Option<String> = orig_expanded.clone();

    ui.strong(egui::RichText::new(tr("Project memos")).small());
    ui.add_space(2.0);
    for rec in memos {
        let badge = format!("[{}]", record_badge_label(&rec));
        let is_open = expanded.as_deref() == Some(rec.id.as_str());
        let readonly = rec.state == RecordState::Archived;
        egui::Frame::NONE
            .fill(Color32::from_rgb(30, 30, 34))
            .stroke(Stroke::new(1.0, color::DIVIDER))
            .corner_radius(4.0)
            .inner_margin(egui::Margin::same(6))
            .show(ui, |ui| {
                if ui
                    .selectable_label(
                        is_open,
                        egui::RichText::new(format!("{badge} {}", rec.title))
                            .small()
                            .strong(),
                    )
                    .clicked()
                {
                    expanded = if is_open { None } else { Some(rec.id.clone()) };
                    if !is_open {
                        reply_target_id = Some(rec.id.clone());
                        expanded_reply = raid
                            .read_draft(|d| d.reply_drafts.get(&rec.id).cloned())
                            .unwrap_or_default();
                    }
                }
                if let Some(anchor) = anchor_for_record(&rec)
                    && ui.small_button(anchor.format_chip(cx.stage, fps)).clicked()
                {
                    let inv = anchor.to_goto_invocation();
                    cx.invoke_with(&inv.id, inv.params);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(3.0, 2.0);
                    for st in [
                        RecordState::Open,
                        RecordState::InProgress,
                        RecordState::Review,
                        RecordState::Resolved,
                    ] {
                        let active = rec.state == st;
                        let resp = ui.add_enabled(
                            !readonly,
                            egui::Button::selectable(
                                active,
                                egui::RichText::new(record_state_label(st)).small(),
                            ),
                        );
                        if resp.clicked() && !active {
                            let mut updated = rec.clone();
                            updated.transition_state(st, &local_name, now);
                            raid.push_action(RaidUiAction::UpsertRecord(updated));
                        }
                    }
                });
                if is_open {
                    if !rec.body.is_empty() {
                        ui.label(egui::RichText::new(&rec.body).small());
                    }
                    if !rec.replies.is_empty() {
                        ui.label(
                            egui::RichText::new(
                                tr("Replies ({n})").replace("{n}", &rec.replies.len().to_string()),
                            )
                            .small()
                            .color(color::TEXT_DIM),
                        );
                        for reply in &rec.replies {
                            ui.label(
                                egui::RichText::new(format!("{}: {}", reply.author, reply.body))
                                    .small(),
                            );
                        }
                    }
                    if !readonly && reply_target_id.as_deref() == Some(rec.id.as_str()) {
                        ui.horizontal(|ui| {
                            let r_resp = ui.add(
                                egui::TextEdit::singleline(&mut expanded_reply)
                                    .hint_text(tr("Reply..."))
                                    .desired_width((ui.available_width() - 62.0).max(60.0)),
                            );
                            let clicked = ui
                                .add_enabled(
                                    !expanded_reply.trim().is_empty(),
                                    egui::Button::new(tr("Reply")),
                                )
                                .clicked();
                            let enter = ime_active_or_consume_enter(ui, &r_resp, false)
                                && !expanded_reply.trim().is_empty();
                            if clicked || enter {
                                let mut updated = rec.clone();
                                updated.replies.push(Reply {
                                    id: format!("{now}:{}", updated.replies.len()),
                                    author: local_name.clone(),
                                    ts_ms: now,
                                    body: expanded_reply.trim().to_owned(),
                                });
                                updated.updated_ms = now;
                                raid.push_action(RaidUiAction::UpsertRecord(updated));
                                expanded_reply.clear();
                                r_resp.request_focus();
                            }
                        });
                    }
                }
            });
        ui.add_space(3.0);
    }

    let reply_dirty = reply_target_id == orig_expanded && expanded_reply != orig_reply_draft;
    if expanded != orig_expanded || reply_dirty {
        raid.mutate_draft(|d| {
            d.expanded_record_id = expanded;
            if let Some(id) = reply_target_id
                && reply_dirty
            {
                if expanded_reply.is_empty() {
                    d.reply_drafts.remove(&id);
                } else {
                    d.reply_drafts.insert(id, expanded_reply);
                }
            }
        });
    }
    true
}

struct CompGroup {
    key: String,
    comp_path: PrimPath,
    comp_ae_id: Option<i32>,
    display_name: String,
    is_active: bool,
    unresolved: usize,
    completed: usize,
    records: Vec<RaidRecord>,
}

#[allow(clippy::too_many_arguments)]
fn comp_grouped_annotations(
    ui: &mut Ui,
    cx: &mut PanelContext<'_>,
    raid: &RaidUi,
    filter: BoardFilter,
    active_comp: Option<&PrimPath>,
    active_comp_ae_id: Option<i32>,
    viewing_round: u32,
    now: i64,
) {
    let mut map: BTreeMap<String, CompGroup> = BTreeMap::new();
    raid.read_state(|s| {
        for r in &s.records {
            if r.kind != RECORD_PIN && r.kind != RECORD_REGION {
                continue;
            }
            if r.record_round() != viewing_round {
                continue;
            }
            let Some(anchor) = &r.anchor else {
                continue;
            };
            let matches_active =
                active_comp.is_some_and(|ac| anchor_matches_comp(anchor, ac, active_comp_ae_id));
            let keep = match filter {
                BoardFilter::Open => is_unresolved_state(r.state),
                BoardFilter::ThisComp => matches_active && r.state != RecordState::Archived,
                BoardFilter::All => r.state != RecordState::Archived,
            };
            if !keep {
                continue;
            }
            let key = RaidDraft::comp_round_key(&anchor.comp_path, anchor.comp_ae_id);
            let entry = map.entry(key.clone()).or_insert_with(|| {
                let raw_name = query::display_name_of(cx.stage, &anchor.comp_path);
                let display_name = if raw_name.trim().is_empty() {
                    anchor
                        .comp_path
                        .as_str()
                        .rsplit('/')
                        .next()
                        .unwrap_or("Comp")
                        .to_owned()
                } else {
                    raw_name
                };
                CompGroup {
                    key,
                    comp_path: anchor.comp_path.clone(),
                    comp_ae_id: anchor.comp_ae_id,
                    display_name,
                    is_active: matches_active,
                    unresolved: 0,
                    completed: 0,
                    records: Vec::new(),
                }
            });
            if is_unresolved_state(r.state) {
                entry.unresolved += 1;
            } else if r.state == RecordState::Resolved {
                entry.completed += 1;
            }
            entry.records.push(r.clone());
        }
    });

    let mut groups: Vec<CompGroup> = map.into_values().collect();
    groups.sort_by(|a, b| {
        b.is_active
            .cmp(&a.is_active)
            .then_with(|| b.unresolved.cmp(&a.unresolved))
            .then_with(|| a.display_name.cmp(&b.display_name))
    });

    if groups.is_empty() {
        let empty = match filter {
            BoardFilter::Open => tr("No open annotations."),
            BoardFilter::ThisComp | BoardFilter::All => tr("No annotations in this version."),
        };
        ui.label(egui::RichText::new(empty).small().color(color::TEXT_DIM));
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(tr("Hint: Shift+Alt+Middle on canvas to pin or lasso."))
                .small()
                .color(color::TEXT_DIM),
        );
        return;
    }

    let toggled = raid.read_draft(|d| d.toggled_comp_groups.clone());
    for group in groups {
        let is_toggled = toggled.contains(&group.key);
        let expanded = if group.is_active {
            !is_toggled
        } else {
            is_toggled
        };
        let comp_archived = raid
            .read_state(|s| s.is_round_archived(&group.comp_path, group.comp_ae_id, viewing_round));
        let fps =
            query::comp_info(cx.stage, &group.comp_path).map_or(24.0, |i| i.frame_rate.as_f64());

        let open_txt = tr("{n} open").replace("{n}", &group.unresolved.to_string());
        let done_txt = tr("{n} done").replace("{n}", &group.completed.to_string());
        let hdr_stroke = if group.is_active {
            Color32::from_rgb(86, 132, 196)
        } else {
            color::DIVIDER
        };

        egui::Frame::NONE
            .fill(if group.is_active {
                Color32::from_rgb(32, 36, 44)
            } else {
                Color32::from_rgb(28, 29, 34)
            })
            .stroke(Stroke::new(1.0, hdr_stroke))
            .corner_radius(4.0)
            .inner_margin(egui::Margin::symmetric(6, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let arrow = if expanded { "▾" } else { "▸" };
                    if ui
                        .small_button(egui::RichText::new(arrow).small())
                        .clicked()
                    {
                        raid.mutate_draft(|d| {
                            if !d.toggled_comp_groups.remove(&group.key) {
                                d.toggled_comp_groups.insert(group.key.clone());
                            }
                        });
                    }
                    let title = if group.is_active {
                        format!("{} ({})", group.display_name, tr("Current"))
                    } else {
                        group.display_name.clone()
                    };
                    if ui
                        .selectable_label(false, egui::RichText::new(title).small().strong())
                        .clicked()
                    {
                        if !group.is_active {
                            raid.mutate_draft(|d| {
                                if d.return_anchor.is_none()
                                    && let Some(prev) = active_comp
                                {
                                    d.return_anchor = Some(bae_raid::Anchor::from_stage_paths(
                                        cx.stage,
                                        prev.clone(),
                                        None,
                                        None,
                                        None,
                                        None,
                                        None,
                                        None,
                                    ));
                                }
                                d.active_comp_hint = Some(group.comp_path.clone());
                                d.set_viewing_round(
                                    &group.comp_path,
                                    group.comp_ae_id,
                                    Some(viewing_round),
                                );
                                // Clear manual toggle so the newly active comp opens automatically.
                                d.toggled_comp_groups.remove(&group.key);
                            });
                            let anchor = bae_raid::Anchor {
                                comp_ae_id: group.comp_ae_id,
                                comp_path: group.comp_path.clone(),
                                layer_ae_id: None,
                                layer_path: None,
                                property: None,
                                time_flicks: None,
                                viewport_pos: None,
                                zoom: None,
                                follow_peer: None,
                            };
                            let inv = anchor.to_goto_invocation();
                            cx.invoke_with(&inv.id, inv.params);
                        } else {
                            raid.mutate_draft(|d| {
                                if !d.toggled_comp_groups.remove(&group.key) {
                                    d.toggled_comp_groups.insert(group.key.clone());
                                }
                            });
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(done_txt)
                                .small()
                                .color(Color32::from_rgb(132, 224, 162)),
                        );
                        ui.label(egui::RichText::new(open_txt).small().color(
                            if group.unresolved > 0 {
                                AMBER_ACCENT
                            } else {
                                color::TEXT_DIM
                            },
                        ));
                    });
                });
            });

        if expanded {
            ui.add_space(3.0);
            ui.indent(("raid_comp_group_body", group.key.as_str()), |ui| {
                render_comp_annotation_rows(
                    ui,
                    cx,
                    raid,
                    &group.comp_path,
                    group.comp_ae_id,
                    &group.records,
                    active_comp,
                    viewing_round,
                    comp_archived,
                    fps,
                    now,
                );
            });
        }
        ui.add_space(4.0);
    }
}
