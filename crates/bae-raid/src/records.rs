//! Persistent, non-undoable collaboration records stored in `history.loro`'s `"raid_records"` map.

use std::collections::BTreeMap;
use std::fmt;

use bae_model::PrimPath;
use bae_model::loro::{LoroMap, LoroValue};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::anchor::Anchor;

/// Root map name inside `history.loro`.
pub const RAID_RECORDS_MAP: &str = "raid_records";
/// Current record schema version.
pub const RECORD_VERSION: u8 = 1;
/// Hard byte cap per serialized record JSON payload.
pub const MAX_RECORD_BYTES: usize = 8 * 1024;
/// Hard cap on replies per record.
pub const MAX_REPLIES: usize = 32;
/// Hard cap on non-archived active review records (excludes rounds and comp chat containers).
pub const MAX_ACTIVE_RECORDS: usize = 400;
/// Hard cap on rolling FIFO messages stored inside one `RECORD_COMP_CHAT` record.
pub const MAX_COMP_CHAT_MESSAGES: usize = 30;
/// Hard cap on audit-trail entries retained inside `extra["status_history"]`.
pub const MAX_STATUS_HISTORY: usize = 16;
/// Hard cap on simplified freehand region polygon vertices.
pub const MAX_REGION_POINTS: usize = 48;

/// Open record kind for viewer spatial pins.
pub const RECORD_PIN: &str = "pin";
/// Open record kind for viewer rectangular/freehand region annotations.
pub const RECORD_REGION: &str = "region";
/// Open record kind for review round metadata (`V1`, `V2`, `V3`, ...).
pub const RECORD_ROUND: &str = "round";
/// Open record kind for one compact rolling chat container per composition (legacy).
pub const RECORD_COMP_CHAT: &str = "comp_chat";
/// Open record kind for one collision-free per-message composition chat record.
pub const RECORD_COMP_CHAT_MSG: &str = "comp_chat_msg";
/// Key prefix for per-message composition chat records in `history.loro`.
pub const COMP_CHAT_MSG_PREFIX: &str = "comp_chat_msg:";
/// Open record kind for shot questboard tasks.
pub const RECORD_QUEST: &str = "quest";
/// Open record kind for advisory plugin download/version hints.
pub const RECORD_PLUGIN_HINT: &str = "plugin_hint";
/// Open record kind for the persistent project workflow stage.
pub const RECORD_PROJECT_STAGE: &str = "project_stage";
/// Deterministic record id holding the active project's stage.
pub const PROJECT_STAGE_RECORD_ID: &str = "project_stage";
/// Open record kind for persistent per-member work assignments.
pub const RECORD_ASSIGNMENT: &str = "assignment";
/// Key prefix for per-member assignment records in `history.loro`.
pub const ASSIGNMENT_KEY_PREFIX: &str = "assignment:";

/// Optional `extra` key for a spatial pin or region annotation's display number.
pub const EXTRA_PIN_NUMBER: &str = "number";
/// Optional `extra` key storing a record's review round number (defaults to `1`).
pub const EXTRA_ROUND: &str = "round";
/// Optional `extra` key storing a region rectangle `[x0, y0, x1, y1]` in comp pixels.
pub const EXTRA_REGION_RECT: &str = "rect";
/// Optional `extra` key storing simplified freehand region vertices `[[x, y], ...]`.
pub const EXTRA_REGION_POINTS: &str = "points";
/// Optional `extra` key holding the bounded [`StatusChange`] audit trail.
pub const EXTRA_STATUS_HISTORY: &str = "status_history";
/// `extra` key storing the serialized [`ProjectStage`] value.
pub const EXTRA_PROJECT_STAGE: &str = "stage";
/// `extra` key storing the bounded [`ProjectStageChange`] audit trail.
pub const EXTRA_STAGE_HISTORY: &str = "stage_history";
/// `extra` key storing the assigned collaborator's client id.
pub const EXTRA_ASSIGNMENT_CLIENT_ID: &str = "client_id";
/// `extra` key storing the assigned collaborator's display name.
pub const EXTRA_ASSIGNMENT_MEMBER_NAME: &str = "member_name";
/// Optional `extra` key storing [`RecordMention`] entries targeting collaborators.
pub const EXTRA_MENTIONS: &str = "mentions";
/// Hard cap on [`RecordMention`] entries retained on a single record.
pub const MAX_MENTIONS: usize = 32;
/// `extra` key holding rolling [`CompChatMessage`] entries on a `comp_chat` record.
pub const EXTRA_COMP_CHAT_MESSAGES: &str = "messages";
/// `extra` key marking a `round` record as archived.
pub const EXTRA_ROUND_ARCHIVED: &str = "archived";
/// `extra` key storing who archived a `round` record.
pub const EXTRA_ROUND_ARCHIVED_BY: &str = "archived_by";
/// `extra` key storing when a `round` record was archived (unix ms).
pub const EXTRA_ROUND_ARCHIVED_AT: &str = "archived_at_ms";
/// `extra` key identifying the target plugin in a `plugin_hint` record.
pub const EXTRA_PLUGIN_ID: &str = "plugin_id";
/// `extra` key holding an advisory download URL in a `plugin_hint` record.
pub const EXTRA_DOWNLOAD_URL: &str = "download_url";
/// `extra` key holding a recommended version in a `plugin_hint` record.
pub const EXTRA_RECOMMENDED_VERSION: &str = "recommended_version";

/// Lifecycle state of a [`RaidRecord`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordState {
    Open,
    InProgress,
    Review,
    Resolved,
    Archived,
}

impl RecordState {
    /// Whether this state counts against [`MAX_ACTIVE_RECORDS`].
    pub fn is_active(self) -> bool {
        !matches!(self, RecordState::Archived)
    }
}

/// Threaded reply on a [`RaidRecord`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub id: String,
    pub author: String,
    pub ts_ms: i64,
    pub body: String,
}

/// One `@member` mention attached to a [`RaidRecord`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordMention {
    pub client_id: String,
    pub name: String,
    pub by: String,
    pub ts_ms: i64,
}

/// One non-deletable status transition entry in a record's audit trail.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusChange {
    pub by: String,
    pub state: RecordState,
    pub ts_ms: i64,
}

/// One rolling live-stream chat message persisted in a composition's `comp_chat` record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompChatMessage {
    pub id: String,
    pub author: String,
    pub author_name: String,
    pub color: [u8; 3],
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<Anchor>,
    pub ts_ms: i64,
}

/// Persistent project-wide review and delivery stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectStage {
    #[default]
    InProgress,
    InReview,
    ReadyToRender,
    Approved,
}

impl ProjectStage {
    /// Ordered list of all workflow stages from start to final approval.
    pub const fn all() -> &'static [Self] {
        &[
            Self::InProgress,
            Self::InReview,
            Self::ReadyToRender,
            Self::Approved,
        ]
    }

    /// Return the next stage in the workflow, or `None` once [`Self::Approved`].
    pub const fn next(self) -> Option<Self> {
        match self {
            Self::InProgress => Some(Self::InReview),
            Self::InReview => Some(Self::ReadyToRender),
            Self::ReadyToRender => Some(Self::Approved),
            Self::Approved => None,
        }
    }

    /// Canonical snake_case string tag for this stage.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InProgress => "in_progress",
            Self::InReview => "in_review",
            Self::ReadyToRender => "ready_to_render",
            Self::Approved => "approved",
        }
    }

    /// Parse a stage from its canonical snake_case tag.
    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s {
            "in_progress" => Some(Self::InProgress),
            "in_review" => Some(Self::InReview),
            "ready_to_render" => Some(Self::ReadyToRender),
            "approved" => Some(Self::Approved),
            _ => None,
        }
    }
}

/// One entry in the project stage audit trail.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectStageChange {
    pub by: String,
    pub stage: ProjectStage,
    pub reason: String,
    pub ts_ms: i64,
}

/// Resolved project stage snapshot including bounded transition history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectStageInfo {
    pub stage: ProjectStage,
    pub updated_by: Option<String>,
    pub updated_ms: i64,
    pub history: Vec<ProjectStageChange>,
}

/// Persistent work assignment summary for one collaborator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberAssignment {
    pub client_id: String,
    pub member_name: String,
    pub work: String,
    pub updated_ms: i64,
}

/// Per-composition annotation summary inside one review round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnnotatedCompSummary {
    pub comp_ae_id: Option<i32>,
    pub comp_path: PrimPath,
    pub unresolved: usize,
    pub completed: usize,
}

/// Resolved metadata summary for one review round (`V1`, `V2`, `V3`, ...).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewRoundInfo {
    pub round: u32,
    pub label: String,
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_id: Option<String>,
}

/// A persistent collaboration record stored as JSON in `history.loro`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RaidRecord {
    pub v: u8,
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<Anchor>,
    pub title: String,
    pub body: String,
    pub state: RecordState,
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    pub created_ms: i64,
    pub updated_ms: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replies: Vec<Reply>,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl RaidRecord {
    /// Whether this record consumes the [`MAX_ACTIVE_RECORDS`] budget.
    ///
    /// Round metadata, composition chat, project stage, and member assignment
    /// records are excluded so they never starve open review items.
    pub fn counts_toward_active_cap(&self) -> bool {
        self.state.is_active()
            && self.kind != RECORD_ROUND
            && self.kind != RECORD_COMP_CHAT
            && self.kind != RECORD_COMP_CHAT_MSG
            && self.kind != RECORD_PROJECT_STAGE
            && self.kind != RECORD_ASSIGNMENT
    }

    /// Return the record's review round number (`extra["round"]`, defaulting to `1`).
    pub fn record_round(&self) -> u32 {
        self.extra
            .get(EXTRA_ROUND)
            .and_then(serde_json::Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&r| r >= 1)
            .unwrap_or(1)
    }

    /// Return the normalized region rectangle `[x0, y0, x1, y1]` in comp pixels, if valid.
    pub fn region_rect(&self) -> Option<[f64; 4]> {
        let arr = self.extra.get(EXTRA_REGION_RECT)?.as_array()?;
        if arr.len() != 4 {
            return None;
        }
        let x0 = arr[0].as_f64()?;
        let y0 = arr[1].as_f64()?;
        let x1 = arr[2].as_f64()?;
        let y1 = arr[3].as_f64()?;
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            return None;
        }
        Some([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)])
    }

    /// Return the simplified freehand region polygon vertices in comp pixels, if valid.
    pub fn region_points(&self) -> Option<Vec<[f32; 2]>> {
        let arr = self.extra.get(EXTRA_REGION_POINTS)?.as_array()?;
        let mut pts = Vec::with_capacity(arr.len());
        for entry in arr {
            let pair = entry.as_array()?;
            if pair.len() != 2 {
                return None;
            }
            let x = pair[0].as_f64()? as f32;
            let y = pair[1].as_f64()? as f32;
            if !(x.is_finite() && y.is_finite()) {
                return None;
            }
            pts.push([x, y]);
        }
        (!pts.is_empty()).then_some(pts)
    }

    /// Parse the bounded status audit trail from `extra["status_history"]`.
    pub fn status_history(&self) -> Vec<StatusChange> {
        let Some(arr) = self
            .extra
            .get(EXTRA_STATUS_HISTORY)
            .and_then(serde_json::Value::as_array)
        else {
            return Vec::new();
        };
        arr.iter()
            .filter_map(|v| serde_json::from_value::<StatusChange>(v.clone()).ok())
            .collect()
    }

    /// Update record state and append a bounded audit-trail entry (up to [`MAX_STATUS_HISTORY`]).
    pub fn transition_state(&mut self, new_state: RecordState, by: impl Into<String>, now_ms: i64) {
        self.state = new_state;
        self.updated_ms = now_ms;
        let mut history = self.status_history();
        history.push(StatusChange {
            by: by.into(),
            state: new_state,
            ts_ms: now_ms,
        });
        if history.len() > MAX_STATUS_HISTORY {
            let excess = history.len() - MAX_STATUS_HISTORY;
            history.drain(..excess);
        }
        let encoded = serde_json::to_value(history).unwrap_or_else(|_| serde_json::json!([]));
        self.extra.insert(EXTRA_STATUS_HISTORY.into(), encoded);
    }

    /// Parse `@member` mentions from `extra["mentions"]`.
    pub fn mentions(&self) -> Vec<RecordMention> {
        let Some(arr) = self
            .extra
            .get(EXTRA_MENTIONS)
            .and_then(serde_json::Value::as_array)
        else {
            return Vec::new();
        };
        arr.iter()
            .filter_map(|v| serde_json::from_value::<RecordMention>(v.clone()).ok())
            .collect()
    }

    /// Append a `@member` mention, deduplicating by `(client_id, ts_ms)` and capping at [`MAX_MENTIONS`].
    pub fn add_mention(&mut self, mention: RecordMention) {
        let mut list = self.mentions();
        if list
            .iter()
            .any(|m| m.client_id == mention.client_id && m.ts_ms == mention.ts_ms)
        {
            return;
        }
        list.push(mention);
        if list.len() > MAX_MENTIONS {
            let excess = list.len() - MAX_MENTIONS;
            list.drain(..excess);
        }
        let encoded = serde_json::to_value(list).unwrap_or_else(|_| serde_json::json!([]));
        self.extra.insert(EXTRA_MENTIONS.into(), encoded);
    }

    /// Create a spatial viewer pin record.
    pub fn new_pin(
        anchor: Anchor,
        title: impl Into<String>,
        body: impl Into<String>,
        author: impl Into<String>,
        now_ms: i64,
    ) -> Self {
        Self {
            v: RECORD_VERSION,
            id: Uuid::new_v4().to_string(),
            kind: RECORD_PIN.into(),
            anchor: Some(anchor),
            title: title.into(),
            body: body.into(),
            state: RecordState::Open,
            author: author.into(),
            assignee: None,
            created_ms: now_ms,
            updated_ms: now_ms,
            replies: Vec::new(),
            extra: serde_json::Map::new(),
        }
    }

    /// Create a numbered spatial viewer pin bound to a specific review round.
    pub fn new_pin_in_round(
        anchor: Anchor,
        title: impl Into<String>,
        body: impl Into<String>,
        author: impl Into<String>,
        round: u32,
        number: u32,
        now_ms: i64,
    ) -> Self {
        let mut rec = Self::new_pin(anchor, title, body, author, now_ms);
        rec.extra
            .insert(EXTRA_ROUND.into(), serde_json::json!(round.max(1)));
        rec.extra
            .insert(EXTRA_PIN_NUMBER.into(), serde_json::json!(number));
        rec
    }

    /// Create a numbered rectangular region annotation bound to a specific review round.
    #[allow(clippy::too_many_arguments)]
    pub fn new_region_in_round(
        anchor: Anchor,
        rect: [f64; 4],
        title: impl Into<String>,
        body: impl Into<String>,
        author: impl Into<String>,
        round: u32,
        number: u32,
        now_ms: i64,
    ) -> Self {
        let norm = normalize_rect(rect);
        let mut extra = serde_json::Map::new();
        extra.insert(EXTRA_REGION_RECT.into(), serde_json::json!(norm));
        extra.insert(EXTRA_ROUND.into(), serde_json::json!(round.max(1)));
        extra.insert(EXTRA_PIN_NUMBER.into(), serde_json::json!(number));
        Self {
            v: RECORD_VERSION,
            id: Uuid::new_v4().to_string(),
            kind: RECORD_REGION.into(),
            anchor: Some(anchor),
            title: title.into(),
            body: body.into(),
            state: RecordState::Open,
            author: author.into(),
            assignee: None,
            created_ms: now_ms,
            updated_ms: now_ms,
            replies: Vec::new(),
            extra,
        }
    }

    /// Create a numbered freehand region annotation bound to a specific review round.
    ///
    /// Simplifies `points` via Douglas-Peucker to at most [`MAX_REGION_POINTS`]
    /// vertices, stores coordinates rounded to 0.1 px in `extra["points"]`, and
    /// writes the axis-aligned bounding box to `extra["rect"]` for compatibility.
    #[allow(clippy::too_many_arguments)]
    pub fn new_freehand_region_in_round(
        anchor: Anchor,
        points: &[[f32; 2]],
        title: &str,
        body: &str,
        author: &str,
        number: u32,
        round: u32,
        now_ms: i64,
    ) -> Self {
        let simplified = simplify_freehand_points(points, MAX_REGION_POINTS);
        let rect = bounding_rect_f32(&simplified);
        let mut rec =
            Self::new_region_in_round(anchor, rect, title, body, author, round, number, now_ms);
        let rounded: Vec<[f64; 2]> = simplified
            .iter()
            .map(|&[x, y]| [round_tenth(x), round_tenth(y)])
            .collect();
        rec.extra
            .insert(EXTRA_REGION_POINTS.into(), serde_json::json!(rounded));
        rec
    }

    /// Create or update the deterministic persistent project stage record.
    pub fn new_project_stage(
        stage: ProjectStage,
        by: &str,
        reason: &str,
        prev_history: &[ProjectStageChange],
        now_ms: i64,
    ) -> Self {
        let mut history = prev_history.to_vec();
        history.push(ProjectStageChange {
            by: by.to_owned(),
            stage,
            reason: reason.to_owned(),
            ts_ms: now_ms,
        });
        if history.len() > MAX_STATUS_HISTORY {
            let excess = history.len() - MAX_STATUS_HISTORY;
            history.drain(..excess);
        }
        let mut extra = serde_json::Map::new();
        extra.insert(
            EXTRA_PROJECT_STAGE.into(),
            serde_json::Value::String(stage.as_str().to_owned()),
        );
        let encoded_history =
            serde_json::to_value(&history).unwrap_or_else(|_| serde_json::json!([]));
        extra.insert(EXTRA_STAGE_HISTORY.into(), encoded_history);
        Self {
            v: RECORD_VERSION,
            id: PROJECT_STAGE_RECORD_ID.into(),
            kind: RECORD_PROJECT_STAGE.into(),
            anchor: None,
            title: stage.as_str().into(),
            body: reason.to_owned(),
            state: RecordState::Open,
            author: by.to_owned(),
            assignee: None,
            created_ms: now_ms,
            updated_ms: now_ms,
            replies: Vec::new(),
            extra,
        }
    }

    /// Create or update a collaborator's deterministic persistent work assignment record.
    pub fn new_member_assignment(
        client_id: &str,
        member_name: &str,
        work: &str,
        now_ms: i64,
    ) -> Self {
        let mut extra = serde_json::Map::new();
        extra.insert(
            EXTRA_ASSIGNMENT_CLIENT_ID.into(),
            serde_json::Value::String(client_id.to_owned()),
        );
        extra.insert(
            EXTRA_ASSIGNMENT_MEMBER_NAME.into(),
            serde_json::Value::String(member_name.to_owned()),
        );
        Self {
            v: RECORD_VERSION,
            id: format!("{ASSIGNMENT_KEY_PREFIX}{client_id}"),
            kind: RECORD_ASSIGNMENT.into(),
            anchor: None,
            title: member_name.to_owned(),
            body: work.to_owned(),
            state: RecordState::Open,
            author: member_name.to_owned(),
            assignee: None,
            created_ms: now_ms,
            updated_ms: now_ms,
            replies: Vec::new(),
            extra,
        }
    }
    pub fn new_quest(
        anchor: Option<Anchor>,
        title: impl Into<String>,
        body: impl Into<String>,
        author: impl Into<String>,
        assignee: Option<String>,
        now_ms: i64,
    ) -> Self {
        Self {
            v: RECORD_VERSION,
            id: Uuid::new_v4().to_string(),
            kind: RECORD_QUEST.into(),
            anchor,
            title: title.into(),
            body: body.into(),
            state: RecordState::Open,
            author: author.into(),
            assignee,
            created_ms: now_ms,
            updated_ms: now_ms,
            replies: Vec::new(),
            extra: serde_json::Map::new(),
        }
    }

    /// Create a shot questboard record bound to a specific review round.
    pub fn new_quest_in_round(
        anchor: Option<Anchor>,
        title: impl Into<String>,
        body: impl Into<String>,
        author: impl Into<String>,
        assignee: Option<String>,
        round: u32,
        now_ms: i64,
    ) -> Self {
        let mut rec = Self::new_quest(anchor, title, body, author, assignee, now_ms);
        rec.extra
            .insert(EXTRA_ROUND.into(), serde_json::json!(round.max(1)));
        rec
    }

    /// Create a deterministic review round metadata record for a composition.
    pub fn new_round_record(
        comp_ae_id: Option<i32>,
        comp_path: PrimPath,
        round: u32,
        label: impl Into<String>,
        author: impl Into<String>,
        now_ms: i64,
    ) -> Self {
        let round = round.max(1);
        let id = format!("round:{}:{round}", comp_scope_key(comp_ae_id, &comp_path));
        let mut extra = serde_json::Map::new();
        extra.insert(EXTRA_ROUND.into(), serde_json::json!(round));
        extra.insert(EXTRA_ROUND_ARCHIVED.into(), serde_json::json!(false));
        Self {
            v: RECORD_VERSION,
            id,
            kind: RECORD_ROUND.into(),
            anchor: Some(comp_only_anchor(comp_ae_id, comp_path)),
            title: label.into(),
            body: String::new(),
            state: RecordState::Open,
            author: author.into(),
            assignee: None,
            created_ms: now_ms,
            updated_ms: now_ms,
            replies: Vec::new(),
            extra,
        }
    }

    /// Mark a review round metadata record as archived with author and timestamp.
    pub fn archive_round(&mut self, by: impl Into<String>, now_ms: i64) {
        let by = by.into();
        self.state = RecordState::Archived;
        self.updated_ms = now_ms;
        self.extra
            .insert(EXTRA_ROUND_ARCHIVED.into(), serde_json::json!(true));
        self.extra
            .insert(EXTRA_ROUND_ARCHIVED_BY.into(), serde_json::json!(by));
        self.extra
            .insert(EXTRA_ROUND_ARCHIVED_AT.into(), serde_json::json!(now_ms));
    }

    /// Deterministic record id for a composition's legacy rolling live-stream chat container.
    pub fn comp_chat_record_id(comp_ae_id: Option<i32>, comp_path: &PrimPath) -> String {
        format!("comp_chat:{}", comp_scope_key(comp_ae_id, comp_path))
    }

    /// Deterministic key for a single collision-free composition chat message record.
    pub fn comp_chat_msg_id(comp_ae_id: Option<i32>, comp_path: &PrimPath, msg_id: &str) -> String {
        comp_chat_msg_key(comp_ae_id, comp_path, msg_id)
    }

    /// Construct a collision-free per-message [`RECORD_COMP_CHAT_MSG`] record.
    pub fn new_comp_chat_message_record(
        comp_ae_id: Option<i32>,
        comp_path: PrimPath,
        msg: CompChatMessage,
        author: &str,
        now_ms: i64,
    ) -> RaidRecord {
        let id = comp_chat_msg_key(comp_ae_id, &comp_path, &msg.id);
        let anchor = match msg.anchor.clone() {
            Some(mut a) => {
                a.comp_ae_id = comp_ae_id;
                a.comp_path = comp_path;
                a
            }
            None => comp_only_anchor(comp_ae_id, comp_path),
        };
        let mut extra = serde_json::Map::new();
        let encoded = serde_json::to_value(vec![msg]).unwrap_or_else(|_| serde_json::json!([]));
        extra.insert(EXTRA_COMP_CHAT_MESSAGES.into(), encoded);
        Self {
            v: RECORD_VERSION,
            id,
            kind: RECORD_COMP_CHAT_MSG.into(),
            anchor: Some(anchor),
            title: String::new(),
            body: String::new(),
            state: RecordState::Open,
            author: author.to_owned(),
            assignee: None,
            created_ms: now_ms,
            updated_ms: now_ms,
            replies: Vec::new(),
            extra,
        }
    }

    /// Parse rolling [`CompChatMessage`] entries from `extra["messages"]`.
    pub fn comp_chat_messages(&self) -> Vec<CompChatMessage> {
        let Some(arr) = self
            .extra
            .get(EXTRA_COMP_CHAT_MESSAGES)
            .and_then(serde_json::Value::as_array)
        else {
            return Vec::new();
        };
        arr.iter()
            .filter_map(|v| serde_json::from_value::<CompChatMessage>(v.clone()).ok())
            .collect()
    }

    /// Append a message to a composition's rolling `comp_chat` record.
    ///
    /// Enforces deduplication by `msg.id`, keeps at most [`MAX_COMP_CHAT_MESSAGES`]
    /// messages in FIFO order, and trims oldest messages automatically so the
    /// serialized record stays within [`MAX_RECORD_BYTES`].
    pub fn append_comp_chat_message(
        existing: Option<&RaidRecord>,
        comp_ae_id: Option<i32>,
        comp_path: PrimPath,
        msg: CompChatMessage,
        author: &str,
        now_ms: i64,
    ) -> RaidRecord {
        let id = Self::comp_chat_record_id(comp_ae_id, &comp_path);
        let mut record = existing.cloned().unwrap_or_else(|| Self {
            v: RECORD_VERSION,
            id: id.clone(),
            kind: RECORD_COMP_CHAT.into(),
            anchor: Some(comp_only_anchor(comp_ae_id, comp_path.clone())),
            title: String::new(),
            body: String::new(),
            state: RecordState::Open,
            author: author.to_owned(),
            assignee: None,
            created_ms: now_ms,
            updated_ms: now_ms,
            replies: Vec::new(),
            extra: serde_json::Map::new(),
        });
        record.v = RECORD_VERSION;
        record.id = id;
        record.kind = RECORD_COMP_CHAT.into();
        record.state = RecordState::Open;
        record.anchor = Some(comp_only_anchor(comp_ae_id, comp_path));
        record.updated_ms = now_ms;

        let mut messages = record.comp_chat_messages();
        if !messages.iter().any(|m| m.id == msg.id) {
            messages.push(msg);
        }
        if messages.len() > MAX_COMP_CHAT_MESSAGES {
            let excess = messages.len() - MAX_COMP_CHAT_MESSAGES;
            messages.drain(..excess);
        }
        loop {
            let encoded = serde_json::to_value(&messages).unwrap_or_else(|_| serde_json::json!([]));
            record
                .extra
                .insert(EXTRA_COMP_CHAT_MESSAGES.into(), encoded);
            let bytes = serde_json::to_string(&record)
                .map(|s| s.len())
                .unwrap_or(usize::MAX);
            if bytes <= MAX_RECORD_BYTES || messages.is_empty() {
                break;
            }
            messages.remove(0);
        }
        record
    }

    /// Create an advisory plugin hint record (never triggers downloads).
    pub fn new_plugin_hint(
        plugin_id: impl Into<String>,
        plugin_name: impl Into<String>,
        download_url: impl Into<String>,
        recommended_version: Option<String>,
        author: impl Into<String>,
        now_ms: i64,
    ) -> Self {
        let plugin_id = plugin_id.into();
        let download_url = download_url.into();
        let mut extra = serde_json::Map::new();
        extra.insert(
            EXTRA_PLUGIN_ID.into(),
            serde_json::Value::String(plugin_id.clone()),
        );
        extra.insert(
            EXTRA_DOWNLOAD_URL.into(),
            serde_json::Value::String(download_url.clone()),
        );
        if let Some(ver) = recommended_version.filter(|s| !s.trim().is_empty()) {
            extra.insert(
                EXTRA_RECOMMENDED_VERSION.into(),
                serde_json::Value::String(ver),
            );
        }
        Self {
            v: RECORD_VERSION,
            id: Uuid::new_v4().to_string(),
            kind: RECORD_PLUGIN_HINT.into(),
            anchor: None,
            title: plugin_name.into(),
            body: download_url,
            state: RecordState::Open,
            author: author.into(),
            assignee: None,
            created_ms: now_ms,
            updated_ms: now_ms,
            replies: Vec::new(),
            extra,
        }
    }
}

fn normalize_rect(rect: [f64; 4]) -> [f64; 4] {
    [
        rect[0].min(rect[2]),
        rect[1].min(rect[3]),
        rect[0].max(rect[2]),
        rect[1].max(rect[3]),
    ]
}

fn round_tenth(v: f32) -> f64 {
    let r = (f64::from(v) * 10.0).round() / 10.0;
    if r == 0.0 { 0.0 } else { r }
}

fn bounding_rect_f32(points: &[[f32; 2]]) -> [f64; 4] {
    let Some(&[first_x, first_y]) = points.first() else {
        return [0.0, 0.0, 0.0, 0.0];
    };
    let mut min_x = f64::from(first_x);
    let mut min_y = f64::from(first_y);
    let mut max_x = min_x;
    let mut max_y = min_y;
    for &[x, y] in &points[1..] {
        let xf = f64::from(x);
        let yf = f64::from(y);
        min_x = min_x.min(xf);
        min_y = min_y.min(yf);
        max_x = max_x.max(xf);
        max_y = max_y.max(yf);
    }
    [
        (min_x * 10.0).round() / 10.0,
        (min_y * 10.0).round() / 10.0,
        (max_x * 10.0).round() / 10.0,
        (max_y * 10.0).round() / 10.0,
    ]
}

fn point_segment_dist_sq(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f64 {
    let ax = f64::from(a[0]);
    let ay = f64::from(a[1]);
    let bx = f64::from(b[0]);
    let by = f64::from(b[1]);
    let px = f64::from(p[0]);
    let py = f64::from(p[1]);
    let dx = bx - ax;
    let dy = by - ay;
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq <= f64::EPSILON {
        0.0
    } else {
        (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0)
    };
    let cx = ax + t * dx;
    let cy = ay + t * dy;
    let ex = px - cx;
    let ey = py - cy;
    ex * ex + ey * ey
}

fn douglas_peucker(points: &[[f32; 2]], epsilon: f64) -> Vec<[f32; 2]> {
    let len = points.len();
    if len <= 2 {
        return points.to_vec();
    }
    let eps_sq = epsilon * epsilon;
    let mut keep = vec![false; len];
    keep[0] = true;
    keep[len - 1] = true;
    let mut stack = vec![(0usize, len - 1)];
    while let Some((start, end)) = stack.pop() {
        if end <= start + 1 {
            continue;
        }
        let a = points[start];
        let b = points[end];
        let mut max_dist_sq = -1.0f64;
        let mut split_idx = start;
        for (i, &p) in points.iter().enumerate().take(end).skip(start + 1) {
            let d_sq = point_segment_dist_sq(p, a, b);
            if d_sq > max_dist_sq {
                max_dist_sq = d_sq;
                split_idx = i;
            }
        }
        if max_dist_sq > eps_sq && split_idx > start && split_idx < end {
            keep[split_idx] = true;
            stack.push((start, split_idx));
            stack.push((split_idx, end));
        }
    }
    points
        .iter()
        .enumerate()
        .filter_map(|(i, &p)| keep[i].then_some(p))
        .collect()
}

fn simplify_freehand_points(points: &[[f32; 2]], max_points: usize) -> Vec<[f32; 2]> {
    let clean: Vec<[f32; 2]> = points
        .iter()
        .copied()
        .filter(|p| p[0].is_finite() && p[1].is_finite())
        .collect();
    if clean.len() <= max_points || clean.len() <= 2 {
        return clean;
    }
    let [min_x, min_y, max_x, max_y] = bounding_rect_f32(&clean);
    let mut hi = (max_x - min_x).hypot(max_y - min_y).max(1.0);
    let mut lo = 0.0f64;
    let mut best = douglas_peucker(&clean, hi);
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        let candidate = douglas_peucker(&clean, mid);
        if candidate.len() <= max_points {
            best = candidate;
            hi = mid;
        } else {
            lo = mid;
        }
    }
    if best.len() > max_points {
        let step = (best.len() as f64 - 1.0) / (max_points.saturating_sub(1).max(1) as f64);
        best = (0..max_points)
            .filter_map(|i| best.get(((i as f64) * step).round() as usize).copied())
            .collect();
    }
    best
}

/// Build the canonical scope key (`ae:<id>` when available, else `path:<prim_path>`).
pub fn comp_scope_key(comp_ae_id: Option<i32>, comp_path: &PrimPath) -> String {
    match comp_ae_id {
        Some(id) => format!("ae:{id}"),
        None => format!("path:{}", comp_path.as_str()),
    }
}

/// Build the collision-free `history.loro` key for one composition chat message.
pub fn comp_chat_msg_key(comp_ae_id: Option<i32>, comp_path: &PrimPath, msg_id: &str) -> String {
    format!(
        "{COMP_CHAT_MSG_PREFIX}{}:{msg_id}",
        comp_scope_key(comp_ae_id, comp_path)
    )
}

/// Compute a deterministic 64-bit FNV-1a hash over ordered record map entries.
pub fn hash_entries(entries: &BTreeMap<String, String>) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for (k, v) in entries {
        for b in k.bytes().chain([0]).chain(v.bytes()).chain([0]) {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

fn comp_only_anchor(comp_ae_id: Option<i32>, comp_path: PrimPath) -> Anchor {
    Anchor {
        comp_ae_id,
        comp_path,
        layer_ae_id: None,
        layer_path: None,
        property: None,
        time_flicks: None,
        viewport_pos: None,
        zoom: None,
        follow_peer: None,
    }
}

/// Guardrail and storage errors returned by record map helpers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordError {
    UnsupportedVersion(u8),
    EmptyId,
    RecordTooLarge { bytes: usize, max: usize },
    TooManyReplies { count: usize, max: usize },
    TooManyActive { count: usize, max: usize },
    Serialize(String),
    Loro(String),
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecordError::UnsupportedVersion(v) => write!(f, "unsupported record version {v}"),
            RecordError::EmptyId => f.write_str("record id must not be empty"),
            RecordError::RecordTooLarge { bytes, max } => {
                write!(f, "record size {bytes} bytes exceeds limit {max}")
            }
            RecordError::TooManyReplies { count, max } => {
                write!(f, "reply count {count} exceeds limit {max}")
            }
            RecordError::TooManyActive { count, max } => {
                write!(f, "active record count {count} exceeds limit {max}")
            }
            RecordError::Serialize(msg) => write!(f, "record serialization failed: {msg}"),
            RecordError::Loro(msg) => write!(f, "loro map operation failed: {msg}"),
        }
    }
}

impl std::error::Error for RecordError {}

/// Parse valid v1 records from map string entries, skipping malformed or unknown-version items.
pub fn parse_entries(entries: &BTreeMap<String, String>) -> Vec<RaidRecord> {
    entries
        .values()
        .filter_map(|raw| parse_record_str(raw))
        .collect()
}

fn parse_record_str(raw: &str) -> Option<RaidRecord> {
    let record: RaidRecord = serde_json::from_str(raw).ok()?;
    (record.v == RECORD_VERSION).then_some(record)
}

/// Insert or update `record` in `map`, enforcing version, size, reply, and active-count caps.
///
/// Returns `Ok(false)` when an identical serialized payload is already stored.
pub fn upsert_in_map(map: &LoroMap, record: &RaidRecord) -> Result<bool, RecordError> {
    upsert_batch_in_map(map, &[record])
}

/// Atomically validate, serialize, and insert/update all `records` in `map`.
///
/// Every record is validated against version, id, reply-count, byte-size, and
/// combined active-record caps before any `map.insert` is executed, so any
/// failure leaves `map` completely untouched. Returns `Ok(true)` if at least
/// one entry changed.
pub fn upsert_batch_in_map(map: &LoroMap, records: &[&RaidRecord]) -> Result<bool, RecordError> {
    if records.is_empty() {
        return Ok(false);
    }

    let mut staged: BTreeMap<&str, (String, bool)> = BTreeMap::new();
    for record in records {
        if record.v != RECORD_VERSION {
            return Err(RecordError::UnsupportedVersion(record.v));
        }
        if record.id.trim().is_empty() {
            return Err(RecordError::EmptyId);
        }
        if record.replies.len() > MAX_REPLIES {
            return Err(RecordError::TooManyReplies {
                count: record.replies.len(),
                max: MAX_REPLIES,
            });
        }
        let json =
            serde_json::to_string(record).map_err(|e| RecordError::Serialize(e.to_string()))?;
        if json.len() > MAX_RECORD_BYTES {
            return Err(RecordError::RecordTooLarge {
                bytes: json.len(),
                max: MAX_RECORD_BYTES,
            });
        }
        staged.insert(
            record.id.as_str(),
            (json, record.counts_toward_active_cap()),
        );
    }

    let mut to_insert: Vec<(&str, &str)> = Vec::new();
    if let LoroValue::Map(entries) = map.get_value() {
        let mut introduces_active = false;
        for (&id, (json, counts_active)) in &staged {
            let prev = match entries.get(id) {
                Some(LoroValue::String(s)) => Some(s.as_str()),
                _ => None,
            };
            if prev == Some(json.as_str()) {
                continue;
            }
            if *counts_active {
                let was_active = prev
                    .and_then(parse_record_str)
                    .is_some_and(|r| r.counts_toward_active_cap());
                if !was_active {
                    introduces_active = true;
                }
            }
            to_insert.push((id, json.as_str()));
        }

        if introduces_active {
            let other_active = entries
                .iter()
                .filter(|(k, _)| !staged.contains_key(k.as_str()))
                .filter_map(|(_, v)| match v {
                    LoroValue::String(s) => parse_record_str(s.as_str()),
                    _ => None,
                })
                .filter(RaidRecord::counts_toward_active_cap)
                .count();
            let batch_active = staged.values().filter(|(_, active)| *active).count();
            let projected_active = other_active.saturating_add(batch_active);
            if projected_active > MAX_ACTIVE_RECORDS {
                return Err(RecordError::TooManyActive {
                    count: projected_active,
                    max: MAX_ACTIVE_RECORDS,
                });
            }
        }
    } else {
        for (&id, (json, _)) in &staged {
            to_insert.push((id, json.as_str()));
        }
    }

    if to_insert.is_empty() {
        return Ok(false);
    }
    for (id, json) in to_insert {
        map.insert(id, json)
            .map_err(|e| RecordError::Loro(e.to_string()))?;
    }
    Ok(true)
}

/// Insert one collision-free per-message comp chat record under
/// `comp_chat_msg:<scope>:<msg_id>` and prune the oldest per-message records
/// for that scope past [`MAX_COMP_CHAT_MESSAGES`].
///
/// Pre-validates and serializes the new record before performing any insert or
/// delete. Legacy `comp_chat:<scope>` blobs are left intact so older readers
/// continue to see them.
pub fn upsert_comp_chat_message_in_map(
    map: &LoroMap,
    comp_ae_id: Option<i32>,
    comp_path: &PrimPath,
    msg: CompChatMessage,
    author: &str,
    now_ms: i64,
) -> Result<bool, RecordError> {
    if msg.id.trim().is_empty() {
        return Err(RecordError::EmptyId);
    }
    let scope_prefix = format!(
        "{COMP_CHAT_MSG_PREFIX}{}:",
        comp_scope_key(comp_ae_id, comp_path)
    );
    let msg_ts_ms = msg.ts_ms;
    let msg_id = msg.id.clone();
    let record = RaidRecord::new_comp_chat_message_record(
        comp_ae_id,
        comp_path.clone(),
        msg,
        author,
        now_ms,
    );
    let json = serde_json::to_string(&record).map_err(|e| RecordError::Serialize(e.to_string()))?;
    if json.len() > MAX_RECORD_BYTES {
        return Err(RecordError::RecordTooLarge {
            bytes: json.len(),
            max: MAX_RECORD_BYTES,
        });
    }

    let mut already_identical = false;
    let mut scoped_msgs: Vec<(i64, String, String)> = Vec::new();
    if let LoroValue::Map(entries) = map.get_value() {
        if let Some(LoroValue::String(existing)) = entries.get(&record.id)
            && existing.as_str() == json.as_str()
        {
            already_identical = true;
        }
        for (key, value) in entries.iter() {
            if !key.starts_with(&scope_prefix) {
                continue;
            }
            if let LoroValue::String(s) = value
                && let Some(parsed) = parse_record_str(s.as_str())
                && parsed.kind == RECORD_COMP_CHAT_MSG
            {
                let (ts, id) = parsed
                    .comp_chat_messages()
                    .into_iter()
                    .next()
                    .map(|m| (m.ts_ms, m.id))
                    .unwrap_or_else(|| (parsed.created_ms, parsed.id.clone()));
                if key.as_str() != record.id.as_str() {
                    scoped_msgs.push((ts, id, key.to_string()));
                }
            }
        }
    }

    scoped_msgs.push((msg_ts_ms, msg_id, record.id.clone()));
    scoped_msgs.sort_by(|a, b| (a.0, &a.1, &a.2).cmp(&(b.0, &b.1, &b.2)));

    let to_prune: Vec<String> = if scoped_msgs.len() > MAX_COMP_CHAT_MESSAGES {
        let excess = scoped_msgs.len() - MAX_COMP_CHAT_MESSAGES;
        scoped_msgs
            .into_iter()
            .take(excess)
            .filter(|(_, _, key)| key != &record.id)
            .map(|(_, _, key)| key)
            .collect()
    } else {
        Vec::new()
    };

    if already_identical && to_prune.is_empty() {
        return Ok(false);
    }

    if !already_identical {
        map.insert(&record.id, json.as_str())
            .map_err(|e| RecordError::Loro(e.to_string()))?;
    }
    for key in to_prune {
        map.delete(&key)
            .map_err(|e| RecordError::Loro(e.to_string()))?;
    }
    Ok(true)
}

/// Transition all `Resolved` records in `map` to `Archived` with `updated_ms = now_ms`,
/// appending a status-history entry attributed to `by`.
///
/// If appending the audit-trail entry pushes a record past [`MAX_RECORD_BYTES`],
/// oldest entries in `extra["status_history"]` are trimmed first (keeping the
/// new `Archived` entry). Pre-validates and serializes every updated record
/// before performing any `map.insert`; returns [`RecordError::RecordTooLarge`]
/// without mutating `map` if even a single-entry audit trail does not fit.
pub fn archive_resolved_in_map_by(
    map: &LoroMap,
    by: &str,
    now_ms: i64,
) -> Result<bool, RecordError> {
    let LoroValue::Map(entries) = map.get_value() else {
        return Ok(false);
    };
    let mut to_update = Vec::new();
    for (key, value) in entries.iter() {
        if let LoroValue::String(s) = value
            && let Some(mut record) = parse_record_str(s.as_str())
            && record.state == RecordState::Resolved
        {
            record.transition_state(RecordState::Archived, by, now_ms);
            let json = serialize_archived_record(&mut record)?;
            to_update.push((key.to_string(), json));
        }
    }
    if to_update.is_empty() {
        return Ok(false);
    }
    for (key, json) in to_update {
        map.insert(&key, json.as_str())
            .map_err(|e| RecordError::Loro(e.to_string()))?;
    }
    Ok(true)
}

fn serialize_archived_record(record: &mut RaidRecord) -> Result<String, RecordError> {
    let mut json =
        serde_json::to_string(record).map_err(|e| RecordError::Serialize(e.to_string()))?;
    if json.len() <= MAX_RECORD_BYTES {
        return Ok(json);
    }
    let mut history = record.status_history();
    while json.len() > MAX_RECORD_BYTES && history.len() > 1 {
        history.remove(0);
        let encoded =
            serde_json::to_value(&history).map_err(|e| RecordError::Serialize(e.to_string()))?;
        record.extra.insert(EXTRA_STATUS_HISTORY.into(), encoded);
        json = serde_json::to_string(record).map_err(|e| RecordError::Serialize(e.to_string()))?;
    }
    if json.len() > MAX_RECORD_BYTES {
        return Err(RecordError::RecordTooLarge {
            bytes: json.len(),
            max: MAX_RECORD_BYTES,
        });
    }
    Ok(json)
}

/// Transition all `Resolved` records in `map` to `Archived` with `updated_ms = now_ms`.
pub fn archive_resolved_in_map(map: &LoroMap, now_ms: i64) -> Result<bool, RecordError> {
    archive_resolved_in_map_by(map, "system", now_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bae_model::PrimPath;
    use bae_model::loro::LoroDoc;

    fn read_map(map: &LoroMap) -> BTreeMap<String, String> {
        let LoroValue::Map(entries) = map.get_value() else {
            return BTreeMap::new();
        };
        entries
            .iter()
            .filter_map(|(k, v)| match v {
                LoroValue::String(s) => Some((k.to_string(), s.to_string())),
                _ => None,
            })
            .collect()
    }

    fn sample_anchor() -> Anchor {
        Anchor {
            comp_ae_id: Some(1),
            comp_path: PrimPath::new("/comps/main").unwrap(),
            layer_ae_id: None,
            layer_path: None,
            property: None,
            time_flicks: Some(0),
            viewport_pos: Some([10.0, 20.0]),
            zoom: None,
            follow_peer: None,
        }
    }

    #[test]
    fn crud_archive_prune_and_skip_malformed() {
        let doc = LoroDoc::new();
        let map = doc.get_map(RAID_RECORDS_MAP);

        let pin = RaidRecord::new_pin(sample_anchor(), "Pin 1", "Fix edge", "user:a", 100);
        let mut quest = RaidRecord::new_quest(
            None,
            "Quest 1",
            "Export",
            "user:a",
            Some("user:b".into()),
            100,
        );
        quest.state = RecordState::Resolved;
        let hint = RaidRecord::new_plugin_hint(
            "com.example.glow",
            "Glow Pro",
            "https://example.invalid/glow",
            Some("1.4.0".into()),
            "user:a",
            100,
        );

        assert!(upsert_in_map(&map, &pin).unwrap());
        assert!(!upsert_in_map(&map, &pin).unwrap());
        assert!(upsert_in_map(&map, &quest).unwrap());
        assert!(upsert_in_map(&map, &hint).unwrap());

        map.insert("bad", "{not json").unwrap();
        map.insert("future", r#"{"v":99,"id":"future"}"#).unwrap();

        let parsed = parse_entries(&read_map(&map));
        assert_eq!(parsed.len(), 3);

        assert!(archive_resolved_in_map_by(&map, "alice", 500).unwrap());
        assert!(!archive_resolved_in_map_by(&map, "bob", 600).unwrap());

        let remaining = parse_entries(&read_map(&map));
        assert_eq!(remaining.len(), 3);
        let archived = remaining
            .iter()
            .find(|r| r.id == quest.id)
            .expect("archived quest");
        assert_eq!(archived.state, RecordState::Archived);
        assert_eq!(archived.updated_ms, 500);
        let hist = archived.status_history();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].by, "alice");
        assert_eq!(hist[0].state, RecordState::Archived);
        assert_eq!(hist[0].ts_ms, 500);
    }

    #[test]
    fn upsert_batch_is_atomic_and_archive_rejects_oversized_without_partial_write() {
        let doc = LoroDoc::new();
        let map = doc.get_map(RAID_RECORDS_MAP);

        let good = RaidRecord::new_quest(None, "Good", "ok", "u", None, 10);
        let bad = RaidRecord::new_pin(
            sample_anchor(),
            "Huge",
            "x".repeat(MAX_RECORD_BYTES),
            "u",
            11,
        );

        // Second record fails validation: first record MUST NOT be inserted.
        assert!(matches!(
            upsert_batch_in_map(&map, &[&good, &bad]),
            Err(RecordError::RecordTooLarge { .. })
        ));
        assert!(read_map(&map).is_empty());

        // Valid batch inserts all entries and reports no-op on identical retry.
        let r1 = RaidRecord::new_quest(None, "Q1", "a", "u", None, 10);
        let r2 = RaidRecord::new_quest(None, "Q2", "b", "u", None, 11);
        assert!(upsert_batch_in_map(&map, &[&r1, &r2]).unwrap());
        assert!(!upsert_batch_in_map(&map, &[&r1, &r2]).unwrap());
        assert_eq!(read_map(&map).len(), 2);

        // Archive batch fails cleanly without mutating earlier Resolved records if one record overflows.
        let mut ok_resolved = RaidRecord::new_quest(None, "Done", "ok", "u", None, 12);
        ok_resolved.id = "00-ok".into();
        ok_resolved.state = RecordState::Resolved;
        let mut near_limit = RaidRecord::new_quest(None, "Tight", "", "u", None, 13);
        near_limit.id = "zz-tight".into();
        near_limit.state = RecordState::Resolved;
        let base_len = serde_json::to_string(&near_limit).unwrap().len();
        near_limit.body = "a".repeat(MAX_RECORD_BYTES - base_len);
        assert!(upsert_batch_in_map(&map, &[&ok_resolved, &near_limit]).unwrap());

        assert!(matches!(
            archive_resolved_in_map_by(&map, "alice", 99),
            Err(RecordError::RecordTooLarge { .. })
        ));
        let after = parse_entries(&read_map(&map));
        let still_resolved = after.iter().find(|r| r.id == "00-ok").unwrap();
        assert_eq!(still_resolved.state, RecordState::Resolved);
        assert!(still_resolved.status_history().is_empty());
    }

    #[test]
    fn archive_trims_oldest_status_history_on_near_limit_resolved_record() {
        let doc = LoroDoc::new();
        let map = doc.get_map(RAID_RECORDS_MAP);

        let mut near = RaidRecord::new_quest(None, "NearLimit", "", "alice", None, 10);
        near.id = "near-1".into();
        for i in 0..8 {
            let st = if i % 2 == 0 {
                RecordState::InProgress
            } else {
                RecordState::Review
            };
            near.transition_state(st, format!("user_{i}"), 20 + i);
        }
        near.transition_state(RecordState::Resolved, "reviewer", 100);
        let base_len = serde_json::to_string(&near).unwrap().len();
        near.body = "x".repeat(MAX_RECORD_BYTES - base_len);
        assert_eq!(
            serde_json::to_string(&near).unwrap().len(),
            MAX_RECORD_BYTES
        );
        assert!(upsert_in_map(&map, &near).unwrap());

        assert!(archive_resolved_in_map_by(&map, "lead", 200).unwrap());
        let archived_raw = read_map(&map)["near-1"].clone();
        assert!(archived_raw.len() <= MAX_RECORD_BYTES);
        let archived: RaidRecord = serde_json::from_str(&archived_raw).unwrap();
        assert_eq!(archived.state, RecordState::Archived);
        let hist = archived.status_history();
        assert!(hist.len() < 10);
        let last = hist.last().expect("final archived entry kept");
        assert_eq!(last.by, "lead");
        assert_eq!(last.state, RecordState::Archived);
        assert_eq!(last.ts_ms, 200);
    }

    #[test]
    fn comp_chat_msg_keys_merge_without_collision_and_prune_past_cap() {
        let comp = PrimPath::new("/comps/main").unwrap();
        let doc_a = LoroDoc::new();
        let doc_b = LoroDoc::new();
        let map_a = doc_a.get_map(RAID_RECORDS_MAP);
        let map_b = doc_b.get_map(RAID_RECORDS_MAP);

        let m_a = CompChatMessage {
            id: "a-1".into(),
            author: "alice".into(),
            author_name: "Alice".into(),
            color: [255, 100, 100],
            text: "Hello from Alice".into(),
            anchor: None,
            ts_ms: 100,
        };
        let m_b = CompChatMessage {
            id: "b-1".into(),
            author: "bob".into(),
            author_name: "Bob".into(),
            color: [100, 200, 255],
            text: "Hello from Bob".into(),
            anchor: None,
            ts_ms: 100,
        };

        assert!(
            upsert_comp_chat_message_in_map(&map_a, Some(7), &comp, m_a, "alice", 100).unwrap()
        );
        assert!(upsert_comp_chat_message_in_map(&map_b, Some(7), &comp, m_b, "bob", 100).unwrap());

        doc_a
            .import(&doc_b.export(bae_model::loro::ExportMode::Snapshot).unwrap())
            .unwrap();
        let merged = read_map(&map_a);
        assert!(merged.contains_key(&comp_chat_msg_key(Some(7), &comp, "a-1")));
        assert!(merged.contains_key(&comp_chat_msg_key(Some(7), &comp, "b-1")));

        // Writing beyond MAX_COMP_CHAT_MESSAGES prunes only the oldest per-message records.
        for i in 0..(MAX_COMP_CHAT_MESSAGES + 4) {
            let msg = CompChatMessage {
                id: format!("seq-{i:02}"),
                author: "alice".into(),
                author_name: "Alice".into(),
                color: [255, 100, 100],
                text: format!("msg {i}"),
                anchor: None,
                ts_ms: 200 + i as i64,
            };
            assert!(
                upsert_comp_chat_message_in_map(
                    &map_a,
                    Some(7),
                    &comp,
                    msg,
                    "alice",
                    200 + i as i64
                )
                .unwrap()
            );
        }
        let after_prune = read_map(&map_a);
        let msg_keys: Vec<_> = after_prune
            .keys()
            .filter(|k| k.starts_with(COMP_CHAT_MSG_PREFIX))
            .collect();
        assert_eq!(msg_keys.len(), MAX_COMP_CHAT_MESSAGES);
        assert!(!after_prune.contains_key(&comp_chat_msg_key(Some(7), &comp, "a-1")));
        assert!(!after_prune.contains_key(&comp_chat_msg_key(Some(7), &comp, "b-1")));
        assert!(after_prune.contains_key(&comp_chat_msg_key(Some(7), &comp, "seq-33")));

        // Reject oversized message without mutating the map.
        let before_entries = read_map(&map_a);
        let huge_msg = CompChatMessage {
            id: "huge".into(),
            author: "alice".into(),
            author_name: "Alice".into(),
            color: [0, 0, 0],
            text: "z".repeat(MAX_RECORD_BYTES),
            anchor: None,
            ts_ms: 999,
        };
        assert!(matches!(
            upsert_comp_chat_message_in_map(&map_a, Some(7), &comp, huge_msg, "alice", 999),
            Err(RecordError::RecordTooLarge { .. })
        ));
        assert_eq!(read_map(&map_a), before_entries);

        // Verify deterministic hash_entries agrees on identical ordered maps.
        assert_eq!(
            hash_entries(&before_entries),
            hash_entries(&read_map(&map_a))
        );
    }

    #[test]
    fn guardrails_reject_oversize_replies_and_active_cap() {
        let doc = LoroDoc::new();
        let map = doc.get_map(RAID_RECORDS_MAP);

        // Oversized record (> 8 KiB)
        let huge =
            RaidRecord::new_pin(sample_anchor(), "Big", "x".repeat(MAX_RECORD_BYTES), "u", 1);
        assert!(matches!(
            upsert_in_map(&map, &huge),
            Err(RecordError::RecordTooLarge { .. })
        ));

        // Too many replies (> 32)
        let mut chatty = RaidRecord::new_quest(None, "Chatty", "", "u", None, 1);
        for i in 0..=MAX_REPLIES {
            chatty.replies.push(Reply {
                id: format!("r{i}"),
                author: "u".into(),
                ts_ms: i as i64,
                body: "hi".into(),
            });
        }
        assert!(matches!(
            upsert_in_map(&map, &chatty),
            Err(RecordError::TooManyReplies { .. })
        ));

        // Active cap (200)
        for i in 0..MAX_ACTIVE_RECORDS {
            let mut rec = RaidRecord::new_quest(None, format!("Q{i}"), "", "u", None, 1);
            rec.id = format!("q-{i}");
            assert!(upsert_in_map(&map, &rec).unwrap());
        }
        let mut overflow = RaidRecord::new_quest(None, "Overflow", "", "u", None, 1);
        overflow.id = "q-overflow".into();
        assert!(matches!(
            upsert_in_map(&map, &overflow),
            Err(RecordError::TooManyActive { .. })
        ));

        // Archived records are still permitted past the active cap.
        overflow.state = RecordState::Archived;
        assert!(upsert_in_map(&map, &overflow).unwrap());

        // Updating an already-active record in place succeeds at the cap.
        let mut existing = RaidRecord::new_quest(None, "Updated", "", "u", None, 2);
        existing.id = "q-0".into();
        assert!(upsert_in_map(&map, &existing).unwrap());

        // Round metadata and comp chat containers do not consume the active cap.
        let round = RaidRecord::new_round_record(
            Some(1),
            PrimPath::new("/comps/main").unwrap(),
            1,
            "V1",
            "u",
            2,
        );
        assert!(upsert_in_map(&map, &round).unwrap());
        let chat = RaidRecord::append_comp_chat_message(
            None,
            Some(1),
            PrimPath::new("/comps/main").unwrap(),
            CompChatMessage {
                id: "c1".into(),
                author: "u".into(),
                author_name: "U".into(),
                color: [1, 2, 3],
                text: "hi".into(),
                anchor: None,
                ts_ms: 2,
            },
            "u",
            2,
        );
        assert!(upsert_in_map(&map, &chat).unwrap());
    }

    #[test]
    fn region_round_audit_trail_and_rolling_comp_chat() {
        let comp = PrimPath::new("/comps/main").unwrap();
        let pin = RaidRecord::new_pin_in_round(sample_anchor(), "Pin", "Note", "alice", 2, 5, 100);
        assert_eq!(pin.record_round(), 2);
        assert_eq!(pin.extra[EXTRA_PIN_NUMBER], 5);

        let default_pin = RaidRecord::new_pin(sample_anchor(), "Legacy", "", "alice", 100);
        assert_eq!(default_pin.record_round(), 1);

        let mut region = RaidRecord::new_region_in_round(
            sample_anchor(),
            [300.0, 200.0, 100.0, 50.0],
            "Edge halo",
            "Clean up matte",
            "alice",
            3,
            7,
            100,
        );
        assert_eq!(region.kind, RECORD_REGION);
        assert_eq!(region.record_round(), 3);
        assert_eq!(region.region_rect(), Some([100.0, 50.0, 300.0, 200.0]));

        // Non-finite region rect returns None safely.
        region.extra.insert(
            EXTRA_REGION_RECT.into(),
            serde_json::json!([0.0, "bad", 1.0, 2.0]),
        );
        assert_eq!(region.region_rect(), None);

        // Status audit trail appends and stays bounded at MAX_STATUS_HISTORY.
        for i in 0..(MAX_STATUS_HISTORY + 4) {
            let next_state = if i % 2 == 0 {
                RecordState::InProgress
            } else {
                RecordState::Review
            };
            region.transition_state(next_state, format!("u{i}"), 200 + i as i64);
        }
        let history = region.status_history();
        assert_eq!(history.len(), MAX_STATUS_HISTORY);
        assert_eq!(history.first().unwrap().by, "u4");
        assert_eq!(
            history.last().unwrap().by,
            format!("u{}", MAX_STATUS_HISTORY + 3)
        );
        assert_eq!(region.state, RecordState::Review);

        // Round creation & archiving.
        let mut round = RaidRecord::new_round_record(Some(7), comp.clone(), 1, "V1", "alice", 10);
        assert_eq!(round.id, "round:ae:7:1");
        round.archive_round("bob", 50);
        assert_eq!(round.state, RecordState::Archived);
        assert_eq!(round.extra[EXTRA_ROUND_ARCHIVED], true);
        assert_eq!(round.extra[EXTRA_ROUND_ARCHIVED_BY], "bob");
        assert_eq!(round.extra[EXTRA_ROUND_ARCHIVED_AT], 50);

        // Rolling comp chat: deterministic ids, dedup by id, FIFO 30 cap.
        assert_eq!(
            RaidRecord::comp_chat_record_id(Some(7), &comp),
            "comp_chat:ae:7"
        );
        assert_eq!(
            RaidRecord::comp_chat_record_id(None, &comp),
            "comp_chat:path:/comps/main"
        );

        let mut chat_rec: Option<RaidRecord> = None;
        for i in 0..(MAX_COMP_CHAT_MESSAGES + 5) {
            let msg = CompChatMessage {
                id: format!("m-{i}"),
                author: "u".into(),
                author_name: "Alice".into(),
                color: [10, 20, 30],
                text: format!("msg {i}"),
                anchor: None,
                ts_ms: 100 + i as i64,
            };
            chat_rec = Some(RaidRecord::append_comp_chat_message(
                chat_rec.as_ref(),
                Some(7),
                comp.clone(),
                msg,
                "u",
                100 + i as i64,
            ));
        }
        let rec = chat_rec.unwrap();
        let msgs = rec.comp_chat_messages();
        assert_eq!(msgs.len(), MAX_COMP_CHAT_MESSAGES);
        assert_eq!(msgs.first().unwrap().id, "m-5");
        assert_eq!(
            msgs.last().unwrap().id,
            format!("m-{}", MAX_COMP_CHAT_MESSAGES + 4)
        );

        // Duplicate id is ignored.
        let dup = RaidRecord::append_comp_chat_message(
            Some(&rec),
            Some(7),
            comp.clone(),
            msgs.last().unwrap().clone(),
            "u",
            999,
        );
        assert_eq!(dup.comp_chat_messages().len(), MAX_COMP_CHAT_MESSAGES);

        // Byte-size cap trims oldest messages automatically so upsert stays valid.
        let mut big_rec: Option<RaidRecord> = None;
        for i in 0..10 {
            let msg = CompChatMessage {
                id: format!("big-{i}"),
                author: "u".into(),
                author_name: "Alice".into(),
                color: [10, 20, 30],
                text: "z".repeat(1_200),
                anchor: None,
                ts_ms: 1_000 + i as i64,
            };
            big_rec = Some(RaidRecord::append_comp_chat_message(
                big_rec.as_ref(),
                Some(7),
                comp.clone(),
                msg,
                "u",
                1_000 + i as i64,
            ));
        }
        let big = big_rec.unwrap();
        let serialized_len = serde_json::to_string(&big).unwrap().len();
        assert!(serialized_len <= MAX_RECORD_BYTES);
        assert!(big.comp_chat_messages().len() < 10);
        assert_eq!(big.comp_chat_messages().last().unwrap().id, "big-9");
    }

    #[test]
    fn project_stage_assignment_and_cap_exclusion() {
        assert_eq!(
            ProjectStage::all(),
            &[
                ProjectStage::InProgress,
                ProjectStage::InReview,
                ProjectStage::ReadyToRender,
                ProjectStage::Approved,
            ]
        );
        assert_eq!(
            ProjectStage::InProgress.next(),
            Some(ProjectStage::InReview)
        );
        assert_eq!(
            ProjectStage::InReview.next(),
            Some(ProjectStage::ReadyToRender)
        );
        assert_eq!(
            ProjectStage::ReadyToRender.next(),
            Some(ProjectStage::Approved)
        );
        assert_eq!(ProjectStage::Approved.next(), None);
        for &stage in ProjectStage::all() {
            assert_eq!(ProjectStage::from_str_opt(stage.as_str()), Some(stage));
        }
        assert_eq!(ProjectStage::from_str_opt("unknown"), None);

        let mut prev = Vec::new();
        for i in 0..(MAX_STATUS_HISTORY + 3) {
            let stage = ProjectStage::all()[i % 4];
            let rec = RaidRecord::new_project_stage(
                stage,
                &format!("u{i}"),
                &format!("reason-{i}"),
                &prev,
                100 + i as i64,
            );
            assert_eq!(rec.id, PROJECT_STAGE_RECORD_ID);
            assert_eq!(rec.kind, RECORD_PROJECT_STAGE);
            assert!(!rec.counts_toward_active_cap());
            prev = serde_json::from_value(rec.extra[EXTRA_STAGE_HISTORY].clone()).unwrap();
        }
        assert_eq!(prev.len(), MAX_STATUS_HISTORY);
        assert_eq!(prev.first().unwrap().by, "u3");
        assert_eq!(
            prev.last().unwrap().by,
            format!("u{}", MAX_STATUS_HISTORY + 2)
        );

        let assign = RaidRecord::new_member_assignment("peer-1", "Alice", "1-30", 500);
        assert_eq!(assign.id, "assignment:peer-1");
        assert_eq!(assign.kind, RECORD_ASSIGNMENT);
        assert_eq!(assign.body, "1-30");
        assert_eq!(assign.extra[EXTRA_ASSIGNMENT_CLIENT_ID], "peer-1");
        assert_eq!(assign.extra[EXTRA_ASSIGNMENT_MEMBER_NAME], "Alice");
        assert!(!assign.counts_toward_active_cap());
    }

    #[test]
    fn freehand_region_simplifies_to_48_vertices_and_sets_bounding_rect() {
        let dense: Vec<[f32; 2]> = (0..200)
            .map(|i| {
                let theta = (i as f32 / 199.0) * std::f32::consts::TAU;
                [100.123 + theta.cos() * 40.0, 200.456 + theta.sin() * 25.0]
            })
            .collect();
        let mut rec = RaidRecord::new_freehand_region_in_round(
            sample_anchor(),
            &dense,
            "Lasso",
            "Tighten glow",
            "alice",
            9,
            2,
            1_000,
        );
        assert_eq!(rec.kind, RECORD_REGION);
        assert_eq!(rec.extra[EXTRA_PIN_NUMBER], 9);
        assert_eq!(rec.record_round(), 2);

        let pts = rec.region_points().expect("freehand points");
        assert!(pts.len() <= MAX_REGION_POINTS);
        assert!(pts.len() >= 12);
        // Coordinates are rounded to 0.1px.
        for &[x, y] in &pts {
            assert!(((x * 10.0).round() - x * 10.0).abs() < 1e-3);
            assert!(((y * 10.0).round() - y * 10.0).abs() < 1e-3);
        }
        let rect = rec.region_rect().expect("bounding rect");
        assert!(rect[0] <= 61.0 && rect[2] >= 139.0);
        assert!(rect[1] <= 176.0 && rect[3] >= 224.0);

        // Malformed or f32-overflowing points payload returns None safely.
        rec.extra.insert(
            EXTRA_REGION_POINTS.into(),
            serde_json::json!([[1.0, "bad"]]),
        );
        assert_eq!(rec.region_points(), None);
        rec.extra.insert(
            EXTRA_REGION_POINTS.into(),
            serde_json::json!([[1e39_f64, 1.0]]),
        );
        assert_eq!(rec.region_points(), None);
    }

    #[test]
    fn record_mentions_roundtrip_dedup_and_cap() {
        let mut pin = RaidRecord::new_pin(sample_anchor(), "Edge", "Check rim", "Bob", 1_000);
        assert!(pin.mentions().is_empty());

        let m1 = RecordMention {
            client_id: "alice".into(),
            name: "Alice".into(),
            by: "Bob".into(),
            ts_ms: 1_000,
        };
        pin.add_mention(m1.clone());
        pin.add_mention(m1.clone());
        assert_eq!(pin.mentions(), vec![m1]);

        for i in 1..=(MAX_MENTIONS + 4) {
            pin.add_mention(RecordMention {
                client_id: format!("u{i}"),
                name: format!("User {i}"),
                by: "Bob".into(),
                ts_ms: 1_000 + i as i64,
            });
        }
        let list = pin.mentions();
        assert_eq!(list.len(), MAX_MENTIONS);
        assert_eq!(list.first().unwrap().client_id, "u5");
        assert_eq!(
            list.last().unwrap().client_id,
            format!("u{}", MAX_MENTIONS + 4)
        );

        let json = serde_json::to_string(&pin).unwrap();
        let decoded: RaidRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.mentions(), list);
    }
}
