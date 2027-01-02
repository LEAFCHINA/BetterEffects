//! Pure read-only queries over persistent [`RaidRecord`] slices and shared comp matching.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use bae_model::PrimPath;

use crate::anchor::Anchor;
use crate::records::{
    ASSIGNMENT_KEY_PREFIX, AnnotatedCompSummary, COMP_CHAT_MSG_PREFIX, CompChatMessage,
    EXTRA_ASSIGNMENT_CLIENT_ID, EXTRA_ASSIGNMENT_MEMBER_NAME, EXTRA_PIN_NUMBER,
    EXTRA_PROJECT_STAGE, EXTRA_ROUND_ARCHIVED, EXTRA_ROUND_ARCHIVED_AT, EXTRA_ROUND_ARCHIVED_BY,
    EXTRA_STAGE_HISTORY, MAX_COMP_CHAT_MESSAGES, MemberAssignment, PROJECT_STAGE_RECORD_ID,
    ProjectStage, ProjectStageChange, ProjectStageInfo, RECORD_ASSIGNMENT, RECORD_COMP_CHAT,
    RECORD_COMP_CHAT_MSG, RECORD_PIN, RECORD_PROJECT_STAGE, RECORD_QUEST, RECORD_REGION,
    RECORD_ROUND, RaidRecord, RecordMention, RecordState, ReviewRoundInfo, comp_scope_key,
};
use crate::wire::ReadyVoteState;

use super::RaidState;
use super::types::{MAX_MENTION_TRACKED, MentionReminder};

pub(super) fn mention_key(record_id: &str, mention: &RecordMention) -> String {
    format!("{record_id}:{}:{}", mention.client_id, mention.ts_ms)
}

pub(super) fn mention_targets_local(
    mention: &RecordMention,
    local_id: &str,
    local_name: &str,
) -> bool {
    if !local_id.is_empty() && mention.client_id == local_id {
        return true;
    }
    let local_trimmed = local_name.trim();
    let target_trimmed = mention.name.trim();
    !local_trimmed.is_empty()
        && !target_trimmed.is_empty()
        && target_trimmed.to_lowercase() == local_trimmed.to_lowercase()
}

fn reminder_snippet(rec: &RaidRecord, ts_ms: i64) -> String {
    let raw = rec
        .replies
        .iter()
        .rev()
        .find(|r| r.ts_ms == ts_ms && !r.body.trim().is_empty())
        .map(|r| r.body.trim())
        .or_else(|| (!rec.body.trim().is_empty()).then_some(rec.body.trim()))
        .unwrap_or_else(|| rec.title.trim());
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(80).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// Match two composition identities preferring `ae_id` when both carry one,
/// falling back to exact `PrimPath` equality.
pub fn comp_matches(
    a_ae_id: Option<i32>,
    a_path: &PrimPath,
    b_ae_id: Option<i32>,
    b_path: &PrimPath,
) -> bool {
    match (a_ae_id, b_ae_id) {
        (Some(a), Some(b)) => a == b,
        _ => a_path == b_path,
    }
}

pub(super) fn anchor_matches_comp(
    anchor: &Anchor,
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
) -> bool {
    comp_matches(anchor.comp_ae_id, &anchor.comp_path, comp_ae_id, comp)
}

/// List review rounds for a composition sorted ascending by round number (always includes `V1`).
pub fn rounds_for(
    records: &[RaidRecord],
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
) -> Vec<ReviewRoundInfo> {
    let mut by_round: BTreeMap<u32, (ReviewRoundInfo, i64)> = BTreeMap::new();
    by_round.insert(
        1,
        (
            ReviewRoundInfo {
                round: 1,
                label: "V1".into(),
                archived: false,
                archived_by: None,
                archived_at_ms: None,
                record_id: None,
            },
            i64::MIN,
        ),
    );

    for rec in records {
        let Some(anchor) = rec.anchor.as_ref() else {
            continue;
        };
        if !anchor_matches_comp(anchor, comp, comp_ae_id) {
            continue;
        }
        match rec.kind.as_str() {
            RECORD_ROUND => {
                let round = rec.record_round();
                let label = if rec.title.trim().is_empty() {
                    format!("V{round}")
                } else {
                    rec.title.clone()
                };
                let archived = rec
                    .extra
                    .get(EXTRA_ROUND_ARCHIVED)
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false)
                    || rec.state == RecordState::Archived;
                let archived_by = rec
                    .extra
                    .get(EXTRA_ROUND_ARCHIVED_BY)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                let archived_at_ms = rec
                    .extra
                    .get(EXTRA_ROUND_ARCHIVED_AT)
                    .and_then(serde_json::Value::as_i64);
                let info = ReviewRoundInfo {
                    round,
                    label,
                    archived,
                    archived_by,
                    archived_at_ms,
                    record_id: Some(rec.id.clone()),
                };
                let should_replace = by_round.get(&round).is_none_or(|(prev, prev_ts)| {
                    prev.record_id.is_none()
                        || (info.archived && !prev.archived)
                        || (info.archived == prev.archived && rec.updated_ms >= *prev_ts)
                });
                if should_replace {
                    by_round.insert(round, (info, rec.updated_ms));
                }
            }
            RECORD_PIN | RECORD_REGION | RECORD_QUEST => {
                let round = rec.record_round();
                by_round.entry(round).or_insert_with(|| {
                    (
                        ReviewRoundInfo {
                            round,
                            label: format!("V{round}"),
                            archived: false,
                            archived_by: None,
                            archived_at_ms: None,
                            record_id: None,
                        },
                        i64::MIN,
                    )
                });
            }
            _ => {}
        }
    }

    by_round.into_values().map(|(info, _)| info).collect()
}

/// Return the active round number: highest unarchived round, or `max_round + 1` if all archived.
pub fn active_round_for(records: &[RaidRecord], comp: &PrimPath, comp_ae_id: Option<i32>) -> u32 {
    let rounds = rounds_for(records, comp, comp_ae_id);
    rounds
        .iter()
        .rev()
        .find(|r| !r.archived)
        .map(|r| r.round)
        .or_else(|| rounds.last().map(|r| r.round.saturating_add(1)))
        .unwrap_or(1)
}

/// Whether `round` is marked archived for the given composition.
pub fn is_round_archived(
    records: &[RaidRecord],
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    round: u32,
) -> bool {
    let target = round.max(1);
    rounds_for(records, comp, comp_ae_id)
        .into_iter()
        .find(|r| r.round == target)
        .is_some_and(|r| r.archived)
}

/// Next sequential annotation number across non-archived pins and regions in `(comp, round)`.
pub fn next_annotation_number_for(
    records: &[RaidRecord],
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
    round: u32,
) -> u32 {
    let target_round = round.max(1);
    let mut max_num = 0u32;
    let mut count = 0u32;
    for rec in records {
        if (rec.kind != RECORD_PIN && rec.kind != RECORD_REGION)
            || rec.state == RecordState::Archived
            || rec.record_round() != target_round
        {
            continue;
        }
        let matches = rec
            .anchor
            .as_ref()
            .is_some_and(|a| anchor_matches_comp(a, comp, comp_ae_id));
        if matches {
            count = count.saturating_add(1);
            if let Some(n) = rec
                .extra
                .get(EXTRA_PIN_NUMBER)
                .and_then(serde_json::Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
            {
                max_num = max_num.max(n);
            }
        }
    }
    max_num.max(count).saturating_add(1)
}

/// Merge per-message [`RECORD_COMP_CHAT_MSG`] records and legacy [`RECORD_COMP_CHAT`]
/// blobs for a composition, deduplicated by message id and capped at [`MAX_COMP_CHAT_MESSAGES`].
pub fn comp_chat_messages(
    records: &[RaidRecord],
    comp: &PrimPath,
    comp_ae_id: Option<i32>,
) -> Vec<CompChatMessage> {
    let legacy_id = RaidRecord::comp_chat_record_id(comp_ae_id, comp);
    let msg_prefix = format!(
        "{COMP_CHAT_MSG_PREFIX}{}:",
        comp_scope_key(comp_ae_id, comp)
    );
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for rec in records {
        let matches = match rec.kind.as_str() {
            RECORD_COMP_CHAT_MSG => {
                rec.id.starts_with(&msg_prefix)
                    || rec
                        .anchor
                        .as_ref()
                        .is_some_and(|a| anchor_matches_comp(a, comp, comp_ae_id))
            }
            RECORD_COMP_CHAT => {
                rec.id == legacy_id
                    || rec
                        .anchor
                        .as_ref()
                        .is_some_and(|a| anchor_matches_comp(a, comp, comp_ae_id))
            }
            _ => false,
        };
        if !matches {
            continue;
        }
        for msg in rec.comp_chat_messages() {
            if seen.insert(msg.id.clone()) {
                out.push(msg);
            }
        }
    }
    out.sort_by(|a, b| (a.ts_ms, &a.id).cmp(&(b.ts_ms, &b.id)));
    if out.len() > MAX_COMP_CHAT_MESSAGES {
        let excess = out.len() - MAX_COMP_CHAT_MESSAGES;
        out.drain(..excess);
    }
    out
}

/// Resolve the persistent project stage record (defaults to [`ProjectStage::InProgress`]).
pub fn project_stage(records: &[RaidRecord]) -> ProjectStageInfo {
    let best = records
        .iter()
        .filter(|r| r.kind == RECORD_PROJECT_STAGE)
        .max_by(|a, b| {
            (a.updated_ms, a.id == PROJECT_STAGE_RECORD_ID)
                .cmp(&(b.updated_ms, b.id == PROJECT_STAGE_RECORD_ID))
        });
    let Some(rec) = best else {
        return ProjectStageInfo {
            stage: ProjectStage::InProgress,
            updated_by: None,
            updated_ms: 0,
            history: Vec::new(),
        };
    };
    let stage = rec
        .extra
        .get(EXTRA_PROJECT_STAGE)
        .and_then(serde_json::Value::as_str)
        .and_then(ProjectStage::from_str_opt)
        .unwrap_or_default();
    let history: Vec<ProjectStageChange> = rec
        .extra
        .get(EXTRA_STAGE_HISTORY)
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| serde_json::from_value::<ProjectStageChange>(v.clone()).ok())
                .collect()
        })
        .unwrap_or_default();
    let updated_by = if !rec.author.trim().is_empty() {
        Some(rec.author.clone())
    } else {
        history.last().map(|h| h.by.clone())
    };
    ProjectStageInfo {
        stage,
        updated_by,
        updated_ms: rec.updated_ms,
        history,
    }
}

/// Collect the latest persistent work assignment per `client_id`.
pub fn member_assignments(records: &[RaidRecord]) -> BTreeMap<String, MemberAssignment> {
    let mut out: BTreeMap<String, MemberAssignment> = BTreeMap::new();
    for rec in records {
        if rec.kind != RECORD_ASSIGNMENT {
            continue;
        }
        let client_id = rec
            .extra
            .get(EXTRA_ASSIGNMENT_CLIENT_ID)
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                rec.id
                    .strip_prefix(ASSIGNMENT_KEY_PREFIX)
                    .filter(|s| !s.trim().is_empty())
            });
        let Some(client_id) = client_id else {
            continue;
        };
        let should_replace = out
            .get(client_id)
            .is_none_or(|prev| rec.updated_ms >= prev.updated_ms);
        if !should_replace {
            continue;
        }
        let member_name = rec
            .extra
            .get(EXTRA_ASSIGNMENT_MEMBER_NAME)
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| (!rec.title.trim().is_empty()).then_some(rec.title.as_str()))
            .unwrap_or(rec.author.as_str())
            .to_owned();
        out.insert(
            client_id.to_owned(),
            MemberAssignment {
                client_id: client_id.to_owned(),
                member_name,
                work: rec.body.trim().to_owned(),
                updated_ms: rec.updated_ms,
            },
        );
    }
    out
}

/// Return the non-empty work assignment text for `client_id`, if present.
pub fn assignment_for(records: &[RaidRecord], client_id: &str) -> Option<String> {
    member_assignments(records)
        .remove(client_id)
        .map(|a| a.work)
        .filter(|w| !w.trim().is_empty())
}

/// Sorted unique review round numbers across all records (always contains `1`).
pub fn all_rounds(records: &[RaidRecord]) -> Vec<u32> {
    let mut rounds = BTreeSet::new();
    rounds.insert(1);
    for rec in records {
        rounds.insert(rec.record_round());
    }
    rounds.into_iter().collect()
}

/// Summarize non-archived pins and regions per composition inside `round`.
pub fn annotated_comps_in_round(records: &[RaidRecord], round: u32) -> Vec<AnnotatedCompSummary> {
    let target = round.max(1);
    let mut by_comp: BTreeMap<String, (AnnotatedCompSummary, i64)> = BTreeMap::new();
    for rec in records {
        if (rec.kind != RECORD_PIN && rec.kind != RECORD_REGION)
            || rec.state == RecordState::Archived
            || rec.record_round() != target
        {
            continue;
        }
        let Some(anchor) = rec.anchor.as_ref() else {
            continue;
        };
        let key = comp_scope_key(anchor.comp_ae_id, &anchor.comp_path);
        let entry = by_comp.entry(key).or_insert_with(|| {
            (
                AnnotatedCompSummary {
                    comp_ae_id: anchor.comp_ae_id,
                    comp_path: anchor.comp_path.clone(),
                    unresolved: 0,
                    completed: 0,
                },
                rec.updated_ms,
            )
        });
        if rec.updated_ms >= entry.1 {
            entry.0.comp_path = anchor.comp_path.clone();
            entry.0.comp_ae_id = anchor.comp_ae_id;
            entry.1 = rec.updated_ms;
        }
        if rec.state == RecordState::Resolved {
            entry.0.completed = entry.0.completed.saturating_add(1);
        } else {
            entry.0.unresolved = entry.0.unresolved.saturating_add(1);
        }
    }
    let mut out: Vec<AnnotatedCompSummary> = by_comp.into_values().map(|(s, _)| s).collect();
    out.sort_by(|a, b| {
        (a.comp_path.as_str(), a.comp_ae_id).cmp(&(b.comp_path.as_str(), b.comp_ae_id))
    });
    out
}

impl RaidState {
    /// List review rounds for a composition sorted ascending by round number (always includes `V1`).
    pub fn rounds_for(&self, comp: &PrimPath, comp_ae_id: Option<i32>) -> Vec<ReviewRoundInfo> {
        rounds_for(&self.records, comp, comp_ae_id)
    }

    /// Return the active round number: highest unarchived round, or `max_round + 1` if all archived.
    pub fn active_round_for(&self, comp: &PrimPath, comp_ae_id: Option<i32>) -> u32 {
        active_round_for(&self.records, comp, comp_ae_id)
    }

    /// Whether `round` is marked archived for the given composition.
    pub fn is_round_archived(&self, comp: &PrimPath, comp_ae_id: Option<i32>, round: u32) -> bool {
        is_round_archived(&self.records, comp, comp_ae_id, round)
    }

    /// Next sequential annotation number across non-archived pins and regions in `(comp, round)`.
    pub fn next_annotation_number_for(
        &self,
        comp: &PrimPath,
        comp_ae_id: Option<i32>,
        round: u32,
    ) -> u32 {
        next_annotation_number_for(&self.records, comp, comp_ae_id, round)
    }

    /// Return the rolling persisted live-stream chat messages for a composition.
    pub fn comp_chat_messages(
        &self,
        comp: &PrimPath,
        comp_ae_id: Option<i32>,
    ) -> Vec<CompChatMessage> {
        comp_chat_messages(&self.records, comp, comp_ae_id)
    }

    /// Resolve the persistent project stage record (defaults to [`ProjectStage::InProgress`]).
    pub fn project_stage(&self) -> ProjectStageInfo {
        project_stage(&self.records)
    }

    /// Collect the latest persistent work assignment per `client_id`.
    pub fn member_assignments(&self) -> BTreeMap<String, MemberAssignment> {
        member_assignments(&self.records)
    }

    /// Return the non-empty work assignment text for `client_id`, if present.
    pub fn assignment_for(&self, client_id: &str) -> Option<String> {
        assignment_for(&self.records, client_id)
    }

    /// Sorted unique review round numbers across all records (always contains `1`).
    pub fn all_rounds(&self) -> Vec<u32> {
        all_rounds(&self.records)
    }

    /// Summarize non-archived pins and regions per composition inside `round`.
    pub fn annotated_comps_in_round(&self, round: u32) -> Vec<AnnotatedCompSummary> {
        annotated_comps_in_round(&self.records, round)
    }

    /// Display names of online members (local plus online peers) without a non-empty assignment.
    pub fn ready_check_unassigned_online(&self) -> Vec<String> {
        let assignments = self.member_assignments();
        let has_work = |id: &str| {
            assignments
                .get(id)
                .is_some_and(|a| !a.work.trim().is_empty())
        };
        let mut missing = Vec::new();
        if !has_work(&self.local_client_id) {
            missing.push(self.local_name.clone());
        }
        for peer in self.peers.values() {
            if !has_work(&peer.client_id) {
                missing.push(peer.name.clone());
            }
        }
        missing
    }

    /// Whether an active ready check exists, every online member has an assignment,
    /// there are zero `NotReady` votes, and every online member voted `Ready`.
    pub fn ready_check_passed(&self) -> bool {
        let Some(check) = self.active_ready_check.as_ref() else {
            return false;
        };
        if !self.ready_check_unassigned_online().is_empty() || check.not_ready_count() > 0 {
            return false;
        }
        std::iter::once(self.local_client_id.as_str())
            .chain(self.peers.keys().map(String::as_str))
            .all(|id| {
                check
                    .votes
                    .get(id)
                    .is_some_and(|v| v.state == ReadyVoteState::Ready)
            })
    }

    /// Return non-archived `@member` reminders targeting the local user, newest first.
    pub fn reminders_for_local(&self) -> Vec<MentionReminder> {
        let mut out = Vec::new();
        for rec in &self.records {
            if rec.state == RecordState::Archived {
                continue;
            }
            let record_number = rec
                .extra
                .get(EXTRA_PIN_NUMBER)
                .and_then(serde_json::Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0);
            let record_round = rec.record_round();
            for mention in rec.mentions() {
                if !mention_targets_local(&mention, &self.local_client_id, &self.local_name) {
                    continue;
                }
                let key = mention_key(&rec.id, &mention);
                if self.dismissed_mentions.contains(&key) {
                    continue;
                }
                let unread = !self.read_mentions.contains(&key);
                out.push(MentionReminder {
                    key,
                    record_id: rec.id.clone(),
                    record_kind: rec.kind.clone(),
                    record_number,
                    record_round,
                    title: rec.title.clone(),
                    snippet: reminder_snippet(rec, mention.ts_ms),
                    by_name: mention.by,
                    ts_ms: mention.ts_ms,
                    anchor: rec.anchor.clone(),
                    unread,
                });
            }
        }
        for ping_rem in &self.ping_reminders {
            if self.dismissed_mentions.contains(&ping_rem.key) {
                continue;
            }
            let mut item = ping_rem.clone();
            item.unread = !self.read_mentions.contains(&item.key);
            out.push(item);
        }
        out.sort_by(|a, b| (b.ts_ms, b.key.as_str()).cmp(&(a.ts_ms, a.key.as_str())));
        out
    }

    /// Count unread `@member` reminders targeting the local user.
    pub fn unread_reminder_count(&self) -> usize {
        self.reminders_for_local()
            .iter()
            .filter(|r| r.unread)
            .count()
    }

    /// Mark one reminder key as read (bounded FIFO at [`MAX_MENTION_TRACKED`]).
    pub fn mark_reminder_read(&mut self, key: &str) {
        if !self.read_mentions.insert(key.to_owned()) {
            return;
        }
        self.read_mentions_order.push_back(key.to_owned());
        while self.read_mentions_order.len() > MAX_MENTION_TRACKED {
            if let Some(old) = self.read_mentions_order.pop_front() {
                self.read_mentions.remove(&old);
            }
        }
    }

    /// Mark every current local reminder as read.
    pub fn mark_all_reminders_read(&mut self) {
        let keys: Vec<String> = self
            .reminders_for_local()
            .into_iter()
            .map(|r| r.key)
            .collect();
        for key in keys {
            self.mark_reminder_read(&key);
        }
    }

    /// Dismiss one reminder locally so it disappears and stops counting as unread
    /// (bounded FIFO at [`MAX_MENTION_TRACKED`]).
    pub fn dismiss_reminder(&mut self, key: &str) {
        self.mark_reminder_read(key);
        self.ping_reminders.retain(|r| r.key != key);
        if !self.dismissed_mentions.insert(key.to_owned()) {
            return;
        }
        self.dismissed_mentions_order.push_back(key.to_owned());
        while self.dismissed_mentions_order.len() > MAX_MENTION_TRACKED {
            if let Some(old) = self.dismissed_mentions_order.pop_front() {
                self.dismissed_mentions.remove(&old);
            }
        }
    }

    /// Dismiss every current local reminder so the popover becomes empty and unread hits zero.
    pub fn clear_all_reminders(&mut self) {
        let keys: Vec<String> = self
            .reminders_for_local()
            .into_iter()
            .map(|r| r.key)
            .collect();
        for key in keys {
            self.dismiss_reminder(&key);
        }
    }
}
