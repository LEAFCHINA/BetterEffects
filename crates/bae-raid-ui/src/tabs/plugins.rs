//! Annotations tab subsection for advisory missing-plugin checkups and manual download hints.

use bae_raid::RaidRecord;
use bae_ui::theme::color;
use bae_ui::tr;
use egui::{Color32, Stroke, Ui};

use crate::resource::{PluginHintDraft, RaidUi, RaidUiAction};

pub(super) fn plugin_checkup_section(ui: &mut Ui, raid: &RaidUi, now: i64) {
    let report = raid.read_state(|s| s.plugin_report.clone());
    if report.required_missing.is_empty() && report.peer_only.is_empty() {
        egui::Frame::NONE
            .fill(Color32::from_rgb(28, 44, 34))
            .stroke(Stroke::new(1.0, Color32::from_rgb(68, 168, 102)))
            .corner_radius(4.0)
            .inner_margin(egui::Margin::symmetric(8, 3))
            .show(ui, |ui| {
                ui.set_width(ui.available_width().max(80.0));
                ui.horizontal(|ui| {
                    let (dot, _) =
                        ui.allocate_exact_size(egui::vec2(8.0, 12.0), egui::Sense::hover());
                    ui.painter()
                        .circle_filled(dot.center(), 3.0, Color32::from_rgb(86, 208, 132));
                    ui.label(
                        egui::RichText::new(tr("All plugins aligned"))
                            .small()
                            .color(Color32::from_rgb(156, 232, 174)),
                    );
                });
            });
        return;
    }

    let (orig_expanded, orig_peer_open, orig_hint_editor) = raid.read_draft(|d| {
        (
            d.plugin_checkup_expanded,
            d.peer_only_expanded,
            d.plugin_hint_editor.clone(),
        )
    });
    let mut expanded = orig_expanded;
    let mut peer_only_open = orig_peer_open;
    let mut hint_editor = orig_hint_editor.clone();

    let missing_count = report.required_missing.len();
    let has_missing = missing_count > 0;
    let arrow = if expanded { "▾" } else { "▸" };
    let (hdr_text, hdr_fill, hdr_stroke, hdr_fg, dot_color) = if has_missing {
        (
            format!(
                "{arrow} {}",
                tr("Plugin checkup · {n} missing").replace("{n}", &missing_count.to_string())
            ),
            Color32::from_rgb(48, 26, 26),
            Color32::from_rgb(206, 86, 78),
            Color32::from_rgb(255, 178, 170),
            Color32::from_rgb(235, 92, 82),
        )
    } else {
        (
            format!(
                "{arrow} {}",
                tr("Plugin checkup · {n} peer-only")
                    .replace("{n}", &report.peer_only.len().to_string())
            ),
            Color32::from_rgb(44, 37, 22),
            Color32::from_rgb(198, 158, 56),
            Color32::from_rgb(250, 220, 148),
            Color32::from_rgb(235, 184, 62),
        )
    };

    let hdr_resp = egui::Frame::NONE
        .fill(hdr_fill)
        .stroke(Stroke::new(1.0, hdr_stroke))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().max(80.0));
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 12.0), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.0, dot_color);
                ui.label(egui::RichText::new(hdr_text).small().strong().color(hdr_fg));
            });
        })
        .response;
    if ui
        .interact(
            hdr_resp.rect,
            ui.id().with("raid_plugin_checkup_toggle"),
            egui::Sense::click(),
        )
        .clicked()
    {
        expanded = !expanded;
    }

    if expanded {
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(tr(
                "Advisory only: BAE never downloads plugins automatically.",
            ))
            .small()
            .color(color::TEXT_DIM),
        );

        if !report.required_missing.is_empty() {
            egui::Frame::NONE
                .fill(Color32::from_rgb(52, 26, 26))
                .stroke(Stroke::new(1.0, Color32::from_rgb(235, 92, 82)))
                .corner_radius(4.0)
                .inner_margin(egui::Margin::same(6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width().max(80.0));
                    ui.label(
                        egui::RichText::new(
                            tr("Required plugins missing ({n})")
                                .replace("{n}", &missing_count.to_string()),
                        )
                        .small()
                        .strong()
                        .color(Color32::from_rgb(255, 168, 160)),
                    );
                    for req in &report.required_missing {
                        ui.separator();
                        ui.label(egui::RichText::new(&req.display_name).small().strong());
                        if let Some(ver) = req
                            .recommended_version
                            .as_deref()
                            .or(req.expected_version.as_deref())
                        {
                            ui.label(
                                egui::RichText::new(
                                    tr("Expected version: {v}").replace("{v}", ver),
                                )
                                .small()
                                .color(color::TEXT_DIM),
                            );
                        }
                        if !req.installed_by_peers.is_empty() {
                            ui.label(
                                egui::RichText::new(
                                    tr("Installed by: {peers}")
                                        .replace("{peers}", &req.installed_by_peers.join(", ")),
                                )
                                .small(),
                            );
                        }
                        if let Some(hint) = &req.download_hint {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(egui::RichText::new(hint).small());
                                if ui.small_button(tr("Copy hint")).clicked() {
                                    ui.ctx().copy_text(hint.clone());
                                }
                            });
                        }
                        if ui.small_button(tr("Edit hint")).clicked() {
                            hint_editor = Some(PluginHintDraft {
                                plugin_id: req.id.clone(),
                                plugin_name: req.display_name.clone(),
                                download_url: req.download_hint.clone().unwrap_or_default(),
                                recommended_version: req
                                    .recommended_version
                                    .clone()
                                    .or_else(|| req.expected_version.clone())
                                    .unwrap_or_default(),
                            });
                        }
                        if let Some(draft) = hint_editor.as_mut().filter(|d| d.plugin_id == req.id)
                        {
                            ui.add(
                                egui::TextEdit::singleline(&mut draft.download_url)
                                    .hint_text(tr("Download URL or manual instruction"))
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut draft.recommended_version)
                                    .hint_text(tr("Recommended version (optional)"))
                                    .desired_width(f32::INFINITY),
                            );
                            let mut save = false;
                            let mut cancel = false;
                            ui.horizontal(|ui| {
                                if ui.small_button(tr("Save hint")).clicked() {
                                    save = true;
                                }
                                if ui.small_button(tr("Cancel")).clicked() {
                                    cancel = true;
                                }
                            });
                            if save {
                                let ver = (!draft.recommended_version.trim().is_empty())
                                    .then(|| draft.recommended_version.trim().to_owned());
                                let local_name = raid.read_state(|s| s.local_name().to_owned());
                                let rec = RaidRecord::new_plugin_hint(
                                    draft.plugin_id.clone(),
                                    draft.plugin_name.clone(),
                                    draft.download_url.trim().to_owned(),
                                    ver,
                                    &local_name,
                                    now,
                                );
                                raid.push_action(RaidUiAction::UpsertRecord(rec));
                                hint_editor = None;
                            } else if cancel {
                                hint_editor = None;
                            }
                        }
                    }
                });
        }

        if !report.peer_only.is_empty() {
            ui.add_space(4.0);
            egui::Frame::NONE
                .fill(Color32::from_rgb(48, 40, 22))
                .stroke(Stroke::new(1.0, Color32::from_rgb(235, 184, 62)))
                .corner_radius(4.0)
                .inner_margin(egui::Margin::same(6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width().max(80.0));
                    let hdr = tr("Peer-only plugins ({n})")
                        .replace("{n}", &report.peer_only.len().to_string());
                    if ui.selectable_label(peer_only_open, hdr).clicked() {
                        peer_only_open = !peer_only_open;
                    }
                    if peer_only_open {
                        for po in &report.peer_only {
                            ui.separator();
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} ({})",
                                    po.entry.name, po.entry.version
                                ))
                                .small(),
                            );
                            ui.label(
                                egui::RichText::new(
                                    tr("Peers: {peers}")
                                        .replace("{peers}", &po.peer_names.join(", ")),
                                )
                                .small()
                                .color(color::TEXT_DIM),
                            );
                            if let Some(hint) = &po.download_hint {
                                ui.label(egui::RichText::new(hint).small());
                            }
                        }
                    }
                });
        }
    }

    if expanded != orig_expanded
        || peer_only_open != orig_peer_open
        || hint_editor != orig_hint_editor
    {
        raid.mutate_draft(|d| {
            d.plugin_checkup_expanded = expanded;
            d.peer_only_expanded = peer_only_open;
            d.plugin_hint_editor = hint_editor;
        });
    }
}
