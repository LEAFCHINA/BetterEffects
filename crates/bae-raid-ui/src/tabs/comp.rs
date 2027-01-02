//! Shared review-round menu button and spatial annotation row renderer used by
//! the unified Annotations tab (`tabs/project.rs`).

use bae_model::PrimPath;
use bae_raid::{Anchor, RaidRecord, RecordState, Reply};
use bae_ui::theme::color;
use bae_ui::{PanelContext, tr};
use egui::{Color32, Stroke, Ui, vec2};

use crate::common::{
    AMBER_ACCENT, DANGER_ACCENT, SPOTLIGHT_MS, display_author, format_age,
    ime_active_or_consume_enter, is_local_record_author, record_badge_label, record_state_label,
};
use crate::resource::{PinPopupState, RaidUi, RaidUiAction, anchor_for_record};

/// Compact `V{n} ▾` dropdown allowing version switching, archiving into the next round,
/// and archiving resolved project memos without occupying permanent vertical chrome.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_round_menu_button(
    ui: &mut Ui,
    raid: &RaidUi,
    comp: Option<&PrimPath>,
    comp_ae_id: Option<i32>,
    viewing_round: u32,
    active_round: u32,
    has_resolved_memos: bool,
) {
    let (all_rounds, comp_rounds) = raid.read_state(|s| {
        let comp_rounds = comp
            .map(|c| s.rounds_for(c, comp_ae_id))
            .unwrap_or_default();
        (s.all_rounds(), comp_rounds)
    });
    let latest_round = all_rounds.last().copied().unwrap_or(1);
    let is_archived = comp
        .is_some_and(|c| raid.read_state(|s| s.is_round_archived(c, comp_ae_id, viewing_round)));
    let orig_next_label = raid.read_draft(|d| d.round_next_label.clone());
    let mut next_label = orig_next_label.clone();

    let btn_text = format!("V{viewing_round} ▾");
    ui.menu_button(egui::RichText::new(btn_text).small(), |ui| {
        ui.set_min_width(180.0);
        ui.strong(egui::RichText::new(tr("Review rounds")).small());
        ui.separator();

        for &r in &all_rounds {
            let info = comp_rounds.iter().find(|info| info.round == r);
            let label = info.map_or_else(|| format!("V{r}"), |i| i.label.clone());
            let suffix = if info.is_some_and(|i| i.archived) {
                format!(" · {}", tr("Archived"))
            } else if r == active_round {
                format!(" · {}", tr("Current"))
            } else {
                String::new()
            };
            if ui
                .selectable_label(
                    r == viewing_round,
                    egui::RichText::new(format!("{label}{suffix}")).small(),
                )
                .clicked()
            {
                raid.mutate_draft(|d| {
                    d.project_viewing_round = (r != latest_round).then_some(r);
                    if let Some(c) = comp {
                        let sel = (r != active_round).then_some(r);
                        d.set_viewing_round(c, comp_ae_id, sel);
                    }
                });
                ui.close();
            }
        }

        if let Some(c) = comp {
            ui.separator();
            if is_archived {
                let back = tr("Back to current V{n}").replace("{n}", &active_round.to_string());
                if ui.small_button(back).clicked() {
                    raid.mutate_draft(|d| {
                        d.project_viewing_round = None;
                        d.set_viewing_round(c, comp_ae_id, None);
                    });
                    ui.close();
                }
            } else {
                let next_round = active_round.saturating_add(1);
                ui.add(
                    egui::TextEdit::singleline(&mut next_label)
                        .hint_text(tr("Next label (optional)"))
                        .desired_width(f32::INFINITY),
                );
                let btn = tr("Archive V{n} -> V{next}")
                    .replace("{n}", &active_round.to_string())
                    .replace("{next}", &next_round.to_string());
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(btn)
                                .small()
                                .color(Color32::from_rgb(255, 224, 178)),
                        )
                        .fill(Color32::from_rgb(66, 46, 26))
                        .stroke(Stroke::new(1.0, AMBER_ACCENT)),
                    )
                    .clicked()
                {
                    let label = if next_label.trim().is_empty() {
                        format!("V{next_round}")
                    } else {
                        next_label.trim().to_owned()
                    };
                    raid.push_action(RaidUiAction::ArchiveRoundAndAdvance {
                        comp_ae_id,
                        comp_path: c.clone(),
                        current_round: active_round,
                        next_label: label,
                    });
                    next_label.clear();
                    raid.mutate_draft(|d| {
                        d.project_viewing_round = None;
                        d.set_viewing_round(c, comp_ae_id, None);
                    });
                    ui.close();
                }
            }
        }

        if has_resolved_memos {
            ui.separator();
            if ui.small_button(tr("Archive done memos")).clicked() {
                raid.push_action(RaidUiAction::ArchiveResolved);
                ui.close();
            }
        }
    });

    if next_label != orig_next_label {
        raid.mutate_draft(|d| d.round_next_label = next_label);
    }
}

/// Render spatial pin and freehand lasso cards for a single composition inside the accordion.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_comp_annotation_rows(
    ui: &mut Ui,
    cx: &mut PanelContext<'_>,
    raid: &RaidUi,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    records: &[RaidRecord],
    active_comp: Option<&PrimPath>,
    viewing_round: u32,
    is_archived: bool,
    fps: f64,
    now: i64,
) {
    let (local_client_id, local_name) =
        raid.read_state(|s| (s.local_client_id().to_owned(), s.local_name().to_owned()));
    let (orig_expanded, orig_reply_draft, orig_pending_delete) = raid.read_draft(|d| {
        let reply = d
            .expanded_record_id
            .as_deref()
            .and_then(|id| d.reply_drafts.get(id).cloned())
            .unwrap_or_default();
        (
            d.expanded_record_id.clone(),
            reply,
            d.pending_delete_record_id.clone(),
        )
    });
    let mut expanded = orig_expanded.clone();
    let mut expanded_reply = orig_reply_draft.clone();
    let mut reply_target_id: Option<String> = orig_expanded.clone();
    let mut pending_delete = orig_pending_delete.clone();
    let mut deleted_ids: Vec<String> = Vec::new();

    let jump_to_record = |raid: &RaidUi, cx: &mut PanelContext<'_>, rec: &RaidRecord| {
        if let Some(anchor) = anchor_for_record(rec) {
            raid.mutate_draft(|d| {
                if active_comp.is_some_and(|ac| ac != comp) {
                    if d.return_anchor.is_none()
                        && let Some(prev) = active_comp
                    {
                        d.return_anchor = Some(Anchor::from_stage_paths(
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
                    d.active_comp_hint = Some(comp.clone());
                    d.set_viewing_round(comp, comp_ae_id, Some(viewing_round));
                }
                d.spotlight_record = Some((rec.id.clone(), now + SPOTLIGHT_MS));
            });
            let inv = anchor.to_goto_invocation();
            cx.invoke_with(&inv.id, inv.params);
        }
    };

    for rec in records {
        if rec.state == RecordState::Archived {
            continue;
        }
        let badge = format!("[{}]", record_badge_label(rec));
        let is_open = expanded.as_deref() == Some(rec.id.as_str());
        let rec_readonly = is_archived || rec.state == RecordState::Archived;
        let author = display_author(&rec.author, &local_name);
        let meta = tr("Marked by {author} · {age}")
            .replace("{author}", &author)
            .replace("{age}", &format_age(now, rec.created_ms));
        let delete_immediate = is_local_record_author(&rec.author, &local_client_id, &local_name)
            || rec.state == RecordState::Resolved;
        let delete_armed = pending_delete.as_deref() == Some(rec.id.as_str());

        egui::Frame::NONE
            .fill(Color32::from_rgb(30, 30, 34))
            .stroke(Stroke::new(1.0, color::DIVIDER))
            .corner_radius(4.0)
            .inner_margin(egui::Margin::same(6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width().max(80.0));
                ui.horizontal(|ui| {
                    if !rec_readonly {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let del_btn = if delete_armed {
                                egui::Button::new(
                                    egui::RichText::new(tr("Confirm?"))
                                        .small()
                                        .color(Color32::from_rgb(255, 224, 220)),
                                )
                                .fill(Color32::from_rgb(138, 44, 40))
                                .stroke(Stroke::new(1.0, DANGER_ACCENT))
                            } else {
                                egui::Button::new(
                                    egui::RichText::new(tr("Delete"))
                                        .small()
                                        .color(Color32::from_rgb(220, 148, 142)),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::new(
                                    1.0,
                                    Color32::from_rgba_unmultiplied(235, 92, 82, 90),
                                ))
                            };
                            if ui.add(del_btn).clicked() {
                                if delete_immediate || delete_armed {
                                    let mut updated = rec.clone();
                                    updated.transition_state(
                                        RecordState::Archived,
                                        &local_name,
                                        now,
                                    );
                                    raid.push_action(RaidUiAction::UpsertRecord(updated));
                                    deleted_ids.push(rec.id.clone());
                                    if expanded.as_deref() == Some(rec.id.as_str()) {
                                        expanded = None;
                                    }
                                    pending_delete = None;
                                } else {
                                    pending_delete = Some(rec.id.clone());
                                }
                            }
                            let title_w = ui.available_width().max(40.0);
                            ui.allocate_ui_with_layout(
                                vec2(title_w, ui.spacing().interact_size.y),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::Button::selectable(
                                                is_open,
                                                egui::RichText::new(format!(
                                                    "{badge} {}",
                                                    rec.title
                                                ))
                                                .small()
                                                .strong(),
                                            )
                                            .truncate(),
                                        )
                                        .clicked()
                                    {
                                        if pending_delete.as_deref() != Some(rec.id.as_str()) {
                                            pending_delete = None;
                                        }
                                        expanded =
                                            if is_open { None } else { Some(rec.id.clone()) };
                                        if !is_open {
                                            reply_target_id = Some(rec.id.clone());
                                            expanded_reply = raid
                                                .read_draft(|d| {
                                                    d.reply_drafts.get(&rec.id).cloned()
                                                })
                                                .unwrap_or_default();
                                        }
                                        jump_to_record(raid, cx, rec);
                                    }
                                },
                            );
                        });
                    } else if ui
                        .add(
                            egui::Button::selectable(
                                is_open,
                                egui::RichText::new(format!("{badge} {}", rec.title))
                                    .small()
                                    .strong(),
                            )
                            .truncate(),
                        )
                        .clicked()
                    {
                        if pending_delete.as_deref() != Some(rec.id.as_str()) {
                            pending_delete = None;
                        }
                        expanded = if is_open { None } else { Some(rec.id.clone()) };
                        if !is_open {
                            reply_target_id = Some(rec.id.clone());
                            expanded_reply = raid
                                .read_draft(|d| d.reply_drafts.get(&rec.id).cloned())
                                .unwrap_or_default();
                        }
                        jump_to_record(raid, cx, rec);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(meta).small().color(color::TEXT_DIM));
                    if let Some(anchor) = anchor_for_record(rec)
                        && ui.small_button(anchor.format_chip(cx.stage, fps)).clicked()
                    {
                        jump_to_record(raid, cx, rec);
                    }
                });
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
                            !rec_readonly,
                            egui::Button::selectable(
                                active,
                                egui::RichText::new(record_state_label(st)).small(),
                            ),
                        );
                        if resp.clicked() && !active {
                            if pending_delete.as_deref() != Some(rec.id.as_str()) {
                                pending_delete = None;
                            }
                            let mut updated = rec.clone();
                            updated.transition_state(st, &local_name, now);
                            raid.push_action(RaidUiAction::UpsertRecord(updated));
                        }
                    }
                });
                if is_open {
                    if let Some(last) = rec.status_history().last() {
                        let audit = tr("{by} -> {state} · {age}")
                            .replace("{by}", &last.by)
                            .replace("{state}", record_state_label(last.state))
                            .replace("{age}", &format_age(now, last.ts_ms));
                        ui.label(egui::RichText::new(audit).small().color(color::TEXT_DIM));
                    }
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
                    if !rec_readonly && reply_target_id.as_deref() == Some(rec.id.as_str()) {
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
        ui.add_space(4.0);
    }

    let reply_dirty = reply_target_id == orig_expanded && expanded_reply != orig_reply_draft;
    if !deleted_ids.is_empty()
        || expanded != orig_expanded
        || pending_delete != orig_pending_delete
        || reply_dirty
    {
        raid.mutate_draft(|d| {
            for id in &deleted_ids {
                d.reply_drafts.remove(id);
                if d.spotlight_record
                    .as_ref()
                    .is_some_and(|(sid, _)| sid == id)
                {
                    d.spotlight_record = None;
                }
                if matches!(
                    &d.pin_popup,
                    Some(PinPopupState::Viewing { record_id, .. }) if record_id == id
                ) {
                    d.pin_popup = None;
                }
            }
            d.expanded_record_id = expanded;
            d.pending_delete_record_id = pending_delete;
            if let Some(id) = reply_target_id
                && reply_dirty
                && !deleted_ids.contains(&id)
            {
                if expanded_reply.is_empty() {
                    d.reply_drafts.remove(&id);
                } else {
                    d.reply_drafts.insert(id, expanded_reply);
                }
            }
        });
    }
}
