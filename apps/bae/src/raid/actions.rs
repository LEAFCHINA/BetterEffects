//! Draining and applying [`RaidUiAction`] intents emitted by `bae-raid-ui`.

use bae_model::PrimPath;
use bae_model::loro::{LoroMap, LoroValue};
use bae_raid::records::{
    archive_resolved_in_map_by, upsert_batch_in_map, upsert_comp_chat_message_in_map,
};
use bae_raid::{RECORD_VERSION, RaidRecord, RecordError, save_raid_prefs, upsert_in_map};
use bae_raid_ui::{ChimeKind, RaidUi, RaidUiAction};
use bae_ui::Invocation;
use bae_ui::action::ids;
use serde_json::json;

use crate::document::Document;
use crate::i18n::tr;

use super::activity::status_key_of;
use super::notices::notice_invocation;
use super::{
    COLLABORATORS_PANEL, ManualStatusOverride, RaidDriver, STATUS_TAG_NEED_HELP,
    is_document_read_only,
};

impl RaidDriver {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_action(
        &mut self,
        action: RaidUiAction,
        raid_ui: &RaidUi,
        document: &mut Document,
        active_comp: Option<&(Option<i32>, PrimPath)>,
        local_id: &str,
        local_name: &str,
        now_ms: i64,
        invocations: &mut Vec<Invocation>,
        chimes: &mut Vec<ChimeKind>,
        records_changed: &mut bool,
    ) {
        match action {
            RaidUiAction::SetStatus { status } => match status {
                None => {
                    self.manual_status = ManualStatusOverride::None;
                    self.need_help_from_support = false;
                }
                Some(s) if !s.auto && s.caution => {
                    let comp = s
                        .busy_comp_path
                        .as_deref()
                        .and_then(|p| PrimPath::new(p).ok())
                        .map(|path| (s.busy_comp_ae_id, path))
                        .or_else(|| active_comp.cloned());
                    self.manual_status = match comp {
                        Some((ae_id, path)) => ManualStatusOverride::CautionComp { ae_id, path },
                        None => ManualStatusOverride::None,
                    };
                    self.need_help_from_support = false;
                }
                Some(s) if !s.auto && s.tag == STATUS_TAG_NEED_HELP => {
                    self.manual_status = ManualStatusOverride::NeedHelp;
                    self.need_help_from_support = false;
                }
                Some(s) if s.auto => {
                    self.manual_status = ManualStatusOverride::None;
                    self.need_help_from_support = false;
                }
                Some(s) => {
                    let key = status_key_of(&s);
                    self.manual_status = ManualStatusOverride::Custom(s.clone());
                    self.need_help_from_support = false;
                    if self.last_status_key.as_ref() != Some(&key) {
                        raid_ui.mutate_state(|state| {
                            state.set_local_status(s);
                        });
                        self.last_status_key = Some(key);
                    }
                }
            },
            RaidUiAction::SetCautionComp { comp, active } => {
                if active {
                    let target = comp
                        .map(|a| (a.comp_ae_id, a.comp_path))
                        .or_else(|| active_comp.cloned());
                    self.manual_status = match target {
                        Some((ae_id, path)) => ManualStatusOverride::CautionComp { ae_id, path },
                        None => ManualStatusOverride::None,
                    };
                    self.need_help_from_support = false;
                } else if matches!(self.manual_status, ManualStatusOverride::CautionComp { .. }) {
                    self.manual_status = ManualStatusOverride::None;
                }
            }
            RaidUiAction::SetNeedHelp(active) => {
                if active {
                    self.manual_status = ManualStatusOverride::NeedHelp;
                    self.need_help_from_support = false;
                } else if matches!(self.manual_status, ManualStatusOverride::NeedHelp) {
                    self.manual_status = ManualStatusOverride::None;
                    self.need_help_from_support = false;
                }
            }
            RaidUiAction::OpenSupport { message, anchor } => {
                raid_ui.mutate_state(|state| {
                    state.open_support(message, anchor, now_ms);
                });
                self.manual_status = ManualStatusOverride::NeedHelp;
                self.need_help_from_support = true;
            }
            RaidUiAction::ClaimSupport { ticket_id } => {
                raid_ui.mutate_state(|state| {
                    state.claim_support(&ticket_id, now_ms);
                });
            }
            RaidUiAction::CompleteSupport { ticket_id } => {
                let has_active = raid_ui.mutate_state(|state| {
                    state.complete_support(&ticket_id, now_ms);
                    state.local_has_active_support()
                });
                if !has_active && matches!(self.manual_status, ManualStatusOverride::NeedHelp) {
                    self.manual_status = ManualStatusOverride::None;
                    self.need_help_from_support = false;
                }
            }
            RaidUiAction::SendChat { text, anchor } => {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    raid_ui.mutate_state(|state| {
                        state.emit_chat(trimmed, anchor, now_ms);
                    });
                }
            }
            RaidUiAction::SendCompChat {
                comp_ae_id,
                comp_path,
                text,
                anchor,
            } => {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    let msg = raid_ui.mutate_state(|state| {
                        state.emit_comp_chat(
                            comp_ae_id,
                            comp_path.clone(),
                            trimmed.to_owned(),
                            anchor,
                            now_ms,
                        )
                    });
                    // Read-only sessions still broadcast ephemeral live danmaku via
                    // presence, without attempting a doomed persistent record write.
                    if is_document_read_only(document) {
                        return;
                    }
                    run_record_edit(
                        document,
                        "raid.comp_chat",
                        invocations,
                        records_changed,
                        |map| {
                            upsert_comp_chat_message_in_map(
                                map,
                                comp_ae_id,
                                &comp_path,
                                msg.clone(),
                                local_id,
                                now_ms,
                            )
                        },
                    );
                }
            }
            RaidUiAction::SendPing {
                slice_id,
                label,
                anchor,
            } => {
                raid_ui.mutate_state(|state| {
                    state.emit_ping(slice_id, label, anchor, now_ms);
                });
            }
            RaidUiAction::SendMentionPing {
                target_client_id,
                target_name,
                color,
                anchor,
            } => {
                raid_ui.mutate_state(|state| {
                    state.emit_mention_ping(target_client_id, target_name, color, anchor, now_ms);
                });
            }
            RaidUiAction::StartReadyCheck { prompt } => {
                raid_ui.mutate_state(|state| {
                    state.start_ready_check(prompt, now_ms);
                });
            }
            RaidUiAction::VoteReadyCheck {
                check_id,
                state: vote_state,
                reason,
            } => {
                raid_ui.mutate_state(|state| {
                    state.cast_ready_vote(check_id, vote_state, reason, now_ms);
                });
            }
            RaidUiAction::SendSummon { message, anchor } => {
                raid_ui.mutate_state(|state| {
                    state.emit_summon(message, anchor, now_ms);
                });
            }
            RaidUiAction::SetProjectStage { stage, reason } => {
                let history = raid_ui.read_state(|state| state.project_stage().history);
                let record =
                    RaidRecord::new_project_stage(stage, local_name, &reason, &history, now_ms);
                run_record_edit(
                    document,
                    "raid.stage.set",
                    invocations,
                    records_changed,
                    |map| upsert_in_map(map, &record),
                );
            }
            RaidUiAction::SetMemberAssignment { work } => {
                let record =
                    RaidRecord::new_member_assignment(local_id, local_name, work.trim(), now_ms);
                run_record_edit(
                    document,
                    "raid.assignment.set",
                    invocations,
                    records_changed,
                    |map| upsert_in_map(map, &record),
                );
            }
            RaidUiAction::UpsertRecord(record) => {
                run_record_edit(
                    document,
                    "raid.record.upsert",
                    invocations,
                    records_changed,
                    |map| upsert_in_map(map, &record),
                );
            }
            RaidUiAction::ArchiveResolved => {
                run_record_edit(
                    document,
                    "raid.record.archive",
                    invocations,
                    records_changed,
                    |map| archive_resolved_in_map_by(map, local_id, now_ms),
                );
            }
            RaidUiAction::ArchiveRoundAndAdvance {
                comp_ae_id,
                comp_path,
                current_round,
                next_label,
            } => {
                let current_round = current_round.max(1);
                let next_round = current_round.saturating_add(1);
                let resolved_next_label = if next_label.trim().is_empty() {
                    format!("V{next_round}")
                } else {
                    next_label.trim().to_owned()
                };
                if run_record_edit(
                    document,
                    "raid.round.archive",
                    invocations,
                    records_changed,
                    |map| {
                        let cur_default = RaidRecord::new_round_record(
                            comp_ae_id,
                            comp_path.clone(),
                            current_round,
                            format!("V{current_round}"),
                            local_id,
                            now_ms,
                        );
                        let mut cur =
                            read_record_from_map(map, &cur_default.id).unwrap_or(cur_default);
                        cur.archive_round(local_id, now_ms);

                        let next_default = RaidRecord::new_round_record(
                            comp_ae_id,
                            comp_path.clone(),
                            next_round,
                            &resolved_next_label,
                            local_id,
                            now_ms,
                        );
                        let mut batch: Vec<&RaidRecord> = vec![&cur];
                        if read_record_from_map(map, &next_default.id).is_none() {
                            batch.push(&next_default);
                        }
                        upsert_batch_in_map(map, &batch)
                    },
                ) {
                    raid_ui.mutate_draft(|d| {
                        d.set_viewing_round(&comp_path, comp_ae_id, None);
                    });
                    chimes.push(ChimeKind::AllClear);
                }
            }
            RaidUiAction::RenameRound {
                comp_ae_id,
                comp_path,
                round,
                label,
            } => {
                let round = round.max(1);
                let resolved_label = if label.trim().is_empty() {
                    format!("V{round}")
                } else {
                    label.trim().to_owned()
                };
                run_record_edit(
                    document,
                    "raid.round.rename",
                    invocations,
                    records_changed,
                    |map| {
                        let default_rec = RaidRecord::new_round_record(
                            comp_ae_id,
                            comp_path.clone(),
                            round,
                            &resolved_label,
                            local_id,
                            now_ms,
                        );
                        let mut rec =
                            read_record_from_map(map, &default_rec.id).unwrap_or(default_rec);
                        rec.title = resolved_label.clone();
                        rec.updated_ms = now_ms;
                        upsert_in_map(map, &rec)
                    },
                );
            }
            RaidUiAction::SavePrefs(next_prefs) => {
                if let Err(err) = save_raid_prefs(&next_prefs) {
                    invocations.push(notice_invocation(
                        tr("Could not save collaboration preferences: {reason}")
                            .replace("{reason}", &err.to_string()),
                        None,
                        None,
                    ));
                }
            }
            RaidUiAction::DismissBanner { key } => {
                raid_ui.mutate_state(|state| {
                    state.dismiss_banner(key);
                });
            }
            RaidUiAction::OpenBoardTab => {
                raid_ui.set_active_tab(0);
                invocations.push(Invocation::with_params(
                    ids::SHOW_PANEL,
                    json!({ "panel": COLLABORATORS_PANEL }),
                ));
            }
        }
    }
}

/// Execute a persistent `raid_records` mutation with shared error reporting.
pub(crate) fn run_record_edit<F>(
    document: &mut Document,
    label: &str,
    invocations: &mut Vec<Invocation>,
    records_changed: &mut bool,
    f: F,
) -> bool
where
    F: FnOnce(&LoroMap) -> Result<bool, RecordError>,
{
    let mut rec_err: Option<RecordError> = None;
    match document.edit_raid_records(label, |map| match f(map) {
        Ok(changed) => Ok(changed),
        Err(err) => {
            rec_err = Some(err);
            Ok(false)
        }
    }) {
        Ok(true) => {
            *records_changed = true;
            true
        }
        Ok(false) => {
            if let Some(err) = rec_err {
                invocations.push(notice_invocation(format_record_error(&err), None, None));
            }
            false
        }
        Err(err) => {
            invocations.push(notice_invocation(err, None, None));
            false
        }
    }
}

fn read_record_from_map(map: &LoroMap, id: &str) -> Option<RaidRecord> {
    let LoroValue::Map(entries) = map.get_value() else {
        return None;
    };
    let LoroValue::String(raw) = entries.get(id)? else {
        return None;
    };
    serde_json::from_str::<RaidRecord>(raw.as_str())
        .ok()
        .filter(|r| r.v == RECORD_VERSION)
}

fn format_record_error(err: &RecordError) -> String {
    match err {
        RecordError::RecordTooLarge { bytes, max } => {
            tr("Record is too large ({bytes} / {max} bytes).")
                .replace("{bytes}", &bytes.to_string())
                .replace("{max}", &max.to_string())
        }
        RecordError::TooManyReplies { count, max } => tr("Too many replies ({count} / {max}).")
            .replace("{count}", &count.to_string())
            .replace("{max}", &max.to_string()),
        RecordError::TooManyActive { count, max } => tr("Too many open records ({count} / {max}).")
            .replace("{count}", &count.to_string())
            .replace("{max}", &max.to_string()),
        other => other.to_string(),
    }
}
