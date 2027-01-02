//! Client-side raid state aggregator: dedup, TTL decay, tallies, badges, and priority banner.

mod banner;
mod ingest;
mod likes;
pub mod queries;
mod types;

use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use bae_model::PrimPath;
use uuid::Uuid;

use crate::anchor::Anchor;
use crate::plugins::MissingPluginReport;
use crate::records::{CompChatMessage, RaidRecord, RecordState};
use crate::wire::{
    ActiveSupportWire, CHAT_SCOPE_COMP, CHAT_SCOPE_GLOBAL, ChatPayload, EVENT_CHAT, EVENT_PING,
    EVENT_READY_CHECK, EVENT_SUMMON, EventEnvelope, PingPayload, PluginInventory, RaidWireV1,
    ReadyVote, ReadyVoteState, StatusSlot, SupportActionKind, SupportActionWire,
    plugin_inventory_hash,
};

use ingest::SeenSeqWindow;
pub use queries::comp_matches;
pub use types::{
    ActivePing, ActiveReadyCheck, ActiveSummon, CHAT_TTL_MS, COMP_DANMAKU_MS, ChatMessage,
    DanmakuChannel, DanmakuItem, FloatingHeart, GLOBAL_DANMAKU_LANES, GLOBAL_DANMAKU_MS,
    HEART_VISUAL_MS, IncomingNotification, LIKE_COMBO_WINDOW_MS, LIKE_TTL_MS,
    LIKE_WIRE_COALESCE_MS, LOCAL_CLIENT_ID, MAX_CHAT_MESSAGES, MAX_DANMAKU_ITEMS,
    MAX_FLOATING_HEARTS, MentionReminder, PING_TTL_MS, PLUGIN_USED_TTL_MS, PeerRaidSnapshot,
    PriorityBanner, READY_CHECK_TTL_MS, RaidConnectionState, RemotePeerInput, SUMMON_TTL_MS,
    SUPPORT_COMPLETE_RETAIN_MS, SupportTicket, SupportTicketState,
};
use types::{MAX_MENTION_TRACKED, MAX_PING_REMINDERS, MAX_SEEN_DANMAKU_IDS};

static SESSION_COUNTER: AtomicU64 = AtomicU64::new(1);

fn generate_session_id() -> u64 {
    let mut hasher = RandomState::new().build_hasher();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    hasher.write_u128(nanos);
    hasher.write_u32(std::process::id());
    hasher.write_u64(SESSION_COUNTER.fetch_add(1, Ordering::Relaxed));
    let id = hasher.finish();
    if id == 0 { 1 } else { id }
}

/// Aggregated local and remote raid state.
pub struct RaidState {
    local_client_id: String,
    local_name: String,
    local_color: [u8; 3],
    session_id: u64,
    next_seq: u64,
    local_inventory: Option<PluginInventory>,
    local_plugin_hash: Option<u64>,
    pub connection: RaidConnectionState,
    pub local_wire: RaidWireV1,
    pub peers: BTreeMap<String, PeerRaidSnapshot>,
    pub active_pings: Vec<ActivePing>,
    pub chat: VecDeque<ChatMessage>,
    pub danmaku: VecDeque<DanmakuItem>,
    pub active_ready_check: Option<ActiveReadyCheck>,
    pub active_summon: Option<ActiveSummon>,
    pub support_tickets: Vec<SupportTicket>,
    pub ping_reminders: Vec<MentionReminder>,
    pub records: Vec<RaidRecord>,
    pub plugin_report: MissingPluginReport,
    pub unread_comms: usize,
    pub unread_pings: usize,
    /// Cumulative ephemeral session likes received or emitted in this room (never undoable).
    pub session_likes: u64,
    /// Current local rapid-like streak combo count.
    pub local_like_combo: u32,
    /// Timestamp (ms) of the most recent local like click.
    pub last_local_like_ms: i64,
    /// Active and staggered floating-heart particles rendered over the viewer.
    pub hearts: VecDeque<FloatingHeart>,
    pending_like_count: u32,
    pending_like_comp: Option<(Option<i32>, PrimPath)>,
    last_like_flush_ms: i64,
    heart_seq: u64,
    next_global_lane: usize,
    seen_danmaku_ids: HashSet<String>,
    seen_danmaku_order: VecDeque<String>,
    dismissed_banners: HashSet<String>,
    dismissed_banner_order: VecDeque<String>,
    seen_events: HashMap<String, SeenSeqWindow>,
    peer_plugin_cache: HashMap<(String, u64), PluginInventory>,
    support_first_seen: HashMap<String, i64>,
    support_first_seen_order: VecDeque<String>,
    seen_support_ids: HashSet<String>,
    seen_support_order: VecDeque<String>,
    peer_active_supports: BTreeMap<String, ActiveSupportWire>,
    peer_support_actions: BTreeMap<String, Vec<SupportActionWire>>,
    read_mentions: HashSet<String>,
    read_mentions_order: VecDeque<String>,
    dismissed_mentions: HashSet<String>,
    dismissed_mentions_order: VecDeque<String>,
    notified_mentions: HashSet<String>,
    notified_mentions_order: VecDeque<String>,
    records_initialized: bool,
}

impl Default for RaidState {
    fn default() -> Self {
        Self::new()
    }
}

impl RaidState {
    /// Construct a fresh [`RaidState`] with default local identity and a random non-zero `session_id`.
    pub fn new() -> Self {
        let session_id = generate_session_id();
        let local_wire = RaidWireV1 {
            session_id,
            ..RaidWireV1::default()
        };
        Self {
            local_client_id: LOCAL_CLIENT_ID.into(),
            local_name: "You".into(),
            local_color: [86, 166, 245],
            session_id,
            next_seq: 1,
            local_inventory: None,
            local_plugin_hash: None,
            connection: RaidConnectionState::Solo,
            local_wire,
            peers: BTreeMap::new(),
            active_pings: Vec::new(),
            chat: VecDeque::new(),
            danmaku: VecDeque::new(),
            active_ready_check: None,
            active_summon: None,
            support_tickets: Vec::new(),
            ping_reminders: Vec::new(),
            records: Vec::new(),
            plugin_report: MissingPluginReport::default(),
            unread_comms: 0,
            unread_pings: 0,
            session_likes: 0,
            local_like_combo: 0,
            last_local_like_ms: i64::MIN,
            hearts: VecDeque::new(),
            pending_like_count: 0,
            pending_like_comp: None,
            last_like_flush_ms: i64::MIN,
            heart_seq: 1,
            next_global_lane: 0,
            seen_danmaku_ids: HashSet::new(),
            seen_danmaku_order: VecDeque::new(),
            dismissed_banners: HashSet::new(),
            dismissed_banner_order: VecDeque::new(),
            seen_events: HashMap::new(),
            peer_plugin_cache: HashMap::new(),
            support_first_seen: HashMap::new(),
            support_first_seen_order: VecDeque::new(),
            seen_support_ids: HashSet::new(),
            seen_support_order: VecDeque::new(),
            peer_active_supports: BTreeMap::new(),
            peer_support_actions: BTreeMap::new(),
            read_mentions: HashSet::new(),
            read_mentions_order: VecDeque::new(),
            dismissed_mentions: HashSet::new(),
            dismissed_mentions_order: VecDeque::new(),
            notified_mentions: HashSet::new(),
            notified_mentions_order: VecDeque::new(),
            records_initialized: false,
        }
    }

    /// Return the active non-zero per-session wire nonce.
    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    /// Update the local user identity attached to outgoing local events and votes.
    pub fn set_local_identity(
        &mut self,
        client_id: impl Into<String>,
        name: impl Into<String>,
        color: [u8; 3],
    ) {
        self.local_client_id = client_id.into();
        self.local_name = name.into();
        self.local_color = color;
    }

    /// Return the local collaborator client id attached to outgoing events.
    pub fn local_client_id(&self) -> &str {
        &self.local_client_id
    }

    /// Return the local collaborator display name attached to outgoing events.
    pub fn local_name(&self) -> &str {
        &self.local_name
    }

    /// Return the local collaborator RGB color attached to outgoing events.
    pub fn local_color(&self) -> [u8; 3] {
        self.local_color
    }

    /// Update the active project's collaboration connection state.
    pub fn set_connection(&mut self, conn: RaidConnectionState) {
        self.connection = conn;
    }

    /// Whether collaboration is active for the current project (`connection != Solo`).
    pub fn is_collab_active(&self) -> bool {
        self.connection.is_collab_active()
    }

    /// Return the deterministic hash of the current local plugin inventory, if set.
    pub fn local_plugin_hash(&self) -> Option<u64> {
        self.local_plugin_hash
    }

    /// Borrow the local wire payload currently staged for outbound presence.
    pub fn local_wire(&self) -> &RaidWireV1 {
        &self.local_wire
    }

    /// Build an outbound wire snapshot stamped with `session_id`, `plugin_hash`,
    /// and a throttle-safe `sent_ms` derived from the newest unexpired event
    /// timestamp (or active support `created_ms` when `events` is empty).
    ///
    /// Keeping `sent_ms` stable across ticks preserves presence equality checks
    /// while unexpired events sit in the ring buffer; callers may override
    /// `sent_ms` with live wall-clock time on the outbound clone at actual send.
    /// Full `plugins` payloads are included only when `include_plugins` is `true` so
    /// steady-state cursor ticks stay small while peers reuse their hash-keyed cache.
    pub fn local_wire_for_send(&self, now_ms: i64, include_plugins: bool) -> RaidWireV1 {
        let mut wire = self.local_wire.clone();
        wire.prune_expired(now_ms);
        wire.session_id = self.session_id;
        wire.sent_ms = wire
            .events
            .iter()
            .map(|e| e.ts_ms)
            .max()
            .or_else(|| wire.active_support.as_ref().map(|s| s.created_ms));
        wire.plugin_hash = self.local_plugin_hash;
        wire.plugins = if include_plugins {
            self.local_inventory
                .clone()
                .or_else(|| self.local_wire.plugins.clone())
        } else {
            None
        };
        wire
    }

    /// Clear all project-scoped collaboration state while preserving local identity and plugins.
    pub fn reset_for_project(&mut self) {
        self.peers.clear();
        self.active_pings.clear();
        self.chat.clear();
        self.danmaku.clear();
        self.hearts.clear();
        self.active_ready_check = None;
        self.active_summon = None;
        self.support_tickets.clear();
        self.ping_reminders.clear();
        self.session_likes = 0;
        self.local_like_combo = 0;
        self.last_local_like_ms = i64::MIN;
        self.pending_like_count = 0;
        self.pending_like_comp = None;
        self.last_like_flush_ms = i64::MIN;
        self.unread_comms = 0;
        self.unread_pings = 0;
        self.next_global_lane = 0;
        self.seen_danmaku_ids.clear();
        self.seen_danmaku_order.clear();
        self.dismissed_banners.clear();
        self.dismissed_banner_order.clear();
        self.seen_events.clear();
        self.peer_plugin_cache.clear();
        self.support_first_seen.clear();
        self.support_first_seen_order.clear();
        self.seen_support_ids.clear();
        self.seen_support_order.clear();
        self.peer_active_supports.clear();
        self.peer_support_actions.clear();
        self.read_mentions.clear();
        self.read_mentions_order.clear();
        self.dismissed_mentions.clear();
        self.dismissed_mentions_order.clear();
        self.notified_mentions.clear();
        self.notified_mentions_order.clear();
        self.records_initialized = false;
        self.records.clear();
        self.plugin_report = MissingPluginReport::default();

        let prev_session = self.session_id;
        let mut next_session = generate_session_id();
        if next_session == prev_session {
            next_session = prev_session.wrapping_add(1).max(1);
        }
        self.session_id = next_session;
        self.next_seq = 1;
        self.connection = RaidConnectionState::Solo;

        self.local_wire.session_id = self.session_id;
        self.local_wire.sent_ms = None;
        self.local_wire.events.clear();
        self.local_wire.active_support = None;
        self.local_wire.support_actions.clear();
        self.local_wire.ready_vote = None;
        self.local_wire.status = None;
        self.local_wire.plugin_hash = self.local_plugin_hash;
        self.local_wire.plugins = self.local_inventory.clone();
    }

    pub(super) fn alloc_envelope(
        &mut self,
        kind: &str,
        ttl_ms: u32,
        anchor: Option<Anchor>,
        payload: serde_json::Value,
        now_ms: i64,
    ) -> EventEnvelope {
        self.local_wire.prune_expired(now_ms);
        self.local_wire.session_id = self.session_id;
        self.local_wire.sent_ms = Some(now_ms);
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let env = EventEnvelope {
            seq,
            ts_ms: now_ms,
            ttl_ms,
            kind: kind.into(),
            anchor,
            payload,
        };
        self.local_wire.push_event(env.clone());
        env
    }

    /// Emit a tactical ping event and display it locally immediately.
    pub fn emit_ping(
        &mut self,
        slice_id: impl Into<String>,
        label: impl Into<String>,
        anchor: Anchor,
        now_ms: i64,
    ) -> EventEnvelope {
        let slice_id = slice_id.into();
        let label = label.into();
        let payload = serde_json::to_value(PingPayload {
            slice_id: slice_id.clone(),
            label: label.clone(),
            target_client_id: None,
            target_name: None,
        })
        .unwrap_or(serde_json::Value::Null);
        let env = self.alloc_envelope(
            EVENT_PING,
            PING_TTL_MS,
            Some(anchor.clone()),
            payload,
            now_ms,
        );
        self.active_pings.push(ActivePing {
            id: format!("{}:{}", self.local_client_id, env.seq),
            client_id: self.local_client_id.clone(),
            author_name: self.local_name.clone(),
            color: self.local_color,
            slice_id,
            label,
            anchor,
            ts_ms: now_ms,
            expires_ms: now_ms.saturating_add(i64::from(PING_TTL_MS)),
        });
        env
    }

    /// Emit a targeted `@member` ping from the radial wheel.
    ///
    /// When targeting the local user (e.g. solo testing), also records an unread
    /// reminder immediately in [`Self::ping_reminders`].
    pub fn emit_mention_ping(
        &mut self,
        target_client_id: impl Into<String>,
        target_name: impl Into<String>,
        color: [u8; 3],
        anchor: Anchor,
        now_ms: i64,
    ) -> EventEnvelope {
        let target_client_id = target_client_id.into();
        let target_name = target_name.into();
        let label = format!("@{target_name}");
        let payload = serde_json::to_value(PingPayload {
            slice_id: "mention".into(),
            label: label.clone(),
            target_client_id: Some(target_client_id.clone()),
            target_name: Some(target_name),
        })
        .unwrap_or(serde_json::Value::Null);
        let env = self.alloc_envelope(
            EVENT_PING,
            PING_TTL_MS,
            Some(anchor.clone()),
            payload,
            now_ms,
        );
        let id = format!("{}:{}", self.local_client_id, env.seq);
        self.active_pings.push(ActivePing {
            id: id.clone(),
            client_id: self.local_client_id.clone(),
            author_name: self.local_name.clone(),
            color,
            slice_id: "mention".into(),
            label: label.clone(),
            anchor: anchor.clone(),
            ts_ms: now_ms,
            expires_ms: now_ms.saturating_add(i64::from(PING_TTL_MS)),
        });
        if target_client_id == self.local_client_id {
            let key = format!("ping:{}:{}:{}", self.local_client_id, env.seq, env.ts_ms);
            self.push_ping_reminder(MentionReminder {
                key,
                record_id: id,
                record_kind: "ping".into(),
                record_number: 0,
                record_round: 1,
                title: label.clone(),
                snippet: label,
                by_name: self.local_name.clone(),
                ts_ms: now_ms,
                anchor: Some(anchor),
                unread: true,
            });
        }
        env
    }

    pub(super) fn push_ping_reminder(&mut self, reminder: MentionReminder) {
        if self.ping_reminders.iter().any(|r| r.key == reminder.key) {
            return;
        }
        self.ping_reminders.push(reminder);
        if self.ping_reminders.len() > MAX_PING_REMINDERS {
            let excess = self.ping_reminders.len() - MAX_PING_REMINDERS;
            self.ping_reminders.drain(..excess);
        }
    }

    /// Emit a global ephemeral chat message, appending to comms and global danmaku.
    pub fn emit_chat(
        &mut self,
        text: impl Into<String>,
        anchor: Option<Anchor>,
        now_ms: i64,
    ) -> EventEnvelope {
        let text = text.into();
        let payload = serde_json::to_value(ChatPayload {
            text: text.clone(),
            scope: Some(CHAT_SCOPE_GLOBAL.into()),
            msg_id: None,
            clickable_anchor: anchor.is_some(),
        })
        .unwrap_or(serde_json::Value::Null);
        let env = self.alloc_envelope(EVENT_CHAT, CHAT_TTL_MS, anchor.clone(), payload, now_ms);
        let id = format!("{}:{}", self.local_client_id, env.seq);
        let lane = self.alloc_global_lane();
        self.push_danmaku(DanmakuItem {
            id: id.clone(),
            channel: DanmakuChannel::Global,
            sender_name: self.local_name.clone(),
            color: self.local_color,
            text: text.clone(),
            anchor: anchor.clone(),
            comp_ae_id: anchor.as_ref().and_then(|a| a.comp_ae_id),
            comp_path: anchor.as_ref().map(|a| a.comp_path.clone()),
            created_ms: now_ms,
            duration_ms: GLOBAL_DANMAKU_MS,
            lane,
        });
        self.push_chat(ChatMessage {
            id,
            client_id: self.local_client_id.clone(),
            author_name: self.local_name.clone(),
            color: self.local_color,
            text,
            anchor,
            ts_ms: now_ms,
            is_local: true,
        });
        env
    }

    /// Emit an instant per-composition live-stream chat bubble and broadcast it on `EVENT_CHAT`.
    ///
    /// Returns a [`CompChatMessage`] sharing the same `id` so callers can persist it
    /// while deduplicating against the ephemeral bubble.
    pub fn emit_comp_chat(
        &mut self,
        comp_ae_id: Option<i32>,
        comp_path: PrimPath,
        text: String,
        anchor: Option<Anchor>,
        now_ms: i64,
    ) -> CompChatMessage {
        let msg = CompChatMessage {
            id: Uuid::new_v4().to_string(),
            author: self.local_client_id.clone(),
            author_name: self.local_name.clone(),
            color: self.local_color,
            text: text.clone(),
            anchor: anchor.clone(),
            ts_ms: now_ms,
        };
        let wire_anchor = anchor.clone().unwrap_or_else(|| Anchor {
            comp_ae_id,
            comp_path: comp_path.clone(),
            layer_ae_id: None,
            layer_path: None,
            property: None,
            time_flicks: None,
            viewport_pos: None,
            zoom: None,
            follow_peer: None,
        });
        let payload = serde_json::to_value(ChatPayload {
            text: text.clone(),
            scope: Some(CHAT_SCOPE_COMP.into()),
            msg_id: Some(msg.id.clone()),
            clickable_anchor: anchor.is_some(),
        })
        .unwrap_or(serde_json::Value::Null);
        self.alloc_envelope(EVENT_CHAT, CHAT_TTL_MS, Some(wire_anchor), payload, now_ms);
        self.push_danmaku(DanmakuItem {
            id: msg.id.clone(),
            channel: DanmakuChannel::Comp,
            sender_name: self.local_name.clone(),
            color: self.local_color,
            text,
            anchor,
            comp_ae_id,
            comp_path: Some(comp_path),
            created_ms: now_ms,
            duration_ms: COMP_DANMAKU_MS,
            lane: 0,
        });
        msg
    }

    /// Start a new ready check session and publish it on the local wire.
    pub fn start_ready_check(
        &mut self,
        prompt: impl Into<String>,
        now_ms: i64,
    ) -> ActiveReadyCheck {
        let prompt = prompt.into();
        let check_id = format!("{}:rc:{now_ms}:{}", self.local_client_id, self.next_seq);
        let payload = serde_json::json!({
            "check_id": check_id,
            "prompt": prompt,
        });
        self.alloc_envelope(EVENT_READY_CHECK, READY_CHECK_TTL_MS, None, payload, now_ms);
        let check = ActiveReadyCheck {
            check_id,
            starter_client_id: self.local_client_id.clone(),
            starter_name: self.local_name.clone(),
            prompt,
            ts_ms: now_ms,
            expires_ms: now_ms.saturating_add(i64::from(READY_CHECK_TTL_MS)),
            votes: BTreeMap::new(),
        };
        self.active_ready_check = Some(check.clone());
        check
    }

    /// Publish a ready-check vote and apply it to the matching active check immediately.
    pub fn cast_ready_vote(
        &mut self,
        check_id: impl Into<String>,
        state: ReadyVoteState,
        reason: Option<String>,
        now_ms: i64,
    ) -> ReadyVote {
        let vote = ReadyVote {
            check_id: check_id.into(),
            state,
            reason,
            updated_ms: now_ms,
        };
        self.local_wire.session_id = self.session_id;
        self.local_wire.ready_vote = Some(vote.clone());
        if let Some(active) = &mut self.active_ready_check
            && active.check_id == vote.check_id
        {
            active
                .votes
                .insert(self.local_client_id.clone(), vote.clone());
        }
        vote
    }

    /// Emit a summon calling teammates to `anchor`.
    pub fn emit_summon(
        &mut self,
        message: impl Into<String>,
        anchor: Anchor,
        now_ms: i64,
    ) -> EventEnvelope {
        let message = message.into();
        let payload = serde_json::json!({ "message": message });
        self.alloc_envelope(EVENT_SUMMON, SUMMON_TTL_MS, Some(anchor), payload, now_ms)
    }

    /// Open a local ephemeral support request and immediately recompute active tickets.
    pub fn open_support(
        &mut self,
        message: impl Into<String>,
        anchor: Anchor,
        now_ms: i64,
    ) -> String {
        let ticket_id = format!("{}:sup:{}", self.local_client_id, Uuid::new_v4());
        self.local_wire.session_id = self.session_id;
        self.local_wire.active_support = Some(ActiveSupportWire {
            ticket_id: ticket_id.clone(),
            message: message.into(),
            anchor,
            created_ms: now_ms,
        });
        if self.local_wire.events.is_empty() {
            self.local_wire.sent_ms = Some(now_ms);
        }
        self.record_support_first_seen(&ticket_id, now_ms);
        self.recompute_support_tickets(now_ms, &HashMap::new());
        ticket_id
    }

    /// Claim an active support ticket on behalf of the local user.
    pub fn claim_support(&mut self, ticket_id: &str, now_ms: i64) {
        let already_done_or_claimed = self.local_wire.support_actions.iter().any(|a| {
            a.ticket_id == ticket_id
                && matches!(
                    a.kind,
                    SupportActionKind::Claim | SupportActionKind::Complete
                )
        });
        if !already_done_or_claimed {
            self.local_wire.session_id = self.session_id;
            self.local_wire.support_actions.push(SupportActionWire {
                ticket_id: ticket_id.to_owned(),
                kind: SupportActionKind::Claim,
                actor_name: self.local_name.clone(),
                ts_ms: now_ms,
            });
        }
        self.recompute_support_tickets(now_ms, &HashMap::new());
    }

    /// Complete an active support ticket, auto-clearing local `active_support` if it matches.
    pub fn complete_support(&mut self, ticket_id: &str, now_ms: i64) {
        let already_completed = self
            .local_wire
            .support_actions
            .iter()
            .any(|a| a.ticket_id == ticket_id && a.kind == SupportActionKind::Complete);
        if !already_completed {
            self.local_wire.session_id = self.session_id;
            self.local_wire.support_actions.push(SupportActionWire {
                ticket_id: ticket_id.to_owned(),
                kind: SupportActionKind::Complete,
                actor_name: self.local_name.clone(),
                ts_ms: now_ms,
            });
        }
        self.recompute_support_tickets(now_ms, &HashMap::new());
    }

    /// Return all currently active support tickets sorted by arrival time.
    pub fn active_support_tickets(&self) -> &[SupportTicket] {
        &self.support_tickets
    }

    /// Return whether the local user currently has an active outbound support ticket.
    pub fn local_has_active_support(&self) -> bool {
        self.local_wire.active_support.is_some()
    }

    /// Set the local user's status slot.
    pub fn set_local_status(&mut self, status: StatusSlot) {
        self.local_wire.session_id = self.session_id;
        self.local_wire.status = Some(status);
    }

    /// Clear the local user's status slot.
    pub fn clear_local_status(&mut self) {
        self.local_wire.status = None;
    }

    /// Store the local user's deterministic plugin inventory and update `local_plugin_hash`.
    pub fn set_local_inventory(&mut self, inventory: PluginInventory) {
        let hash = plugin_inventory_hash(&inventory);
        self.local_plugin_hash = Some(hash);
        self.local_inventory = Some(inventory.clone());
        self.local_wire.plugin_hash = Some(hash);
        self.local_wire.plugins = Some(inventory);
    }

    /// Alias for [`Self::set_local_inventory`].
    pub fn set_local_plugins(&mut self, inventory: PluginInventory) {
        self.set_local_inventory(inventory);
    }

    pub(super) fn push_chat(&mut self, msg: ChatMessage) {
        self.chat.push_back(msg);
        while self.chat.len() > MAX_CHAT_MESSAGES {
            self.chat.pop_front();
        }
    }

    pub(super) fn alloc_global_lane(&mut self) -> usize {
        let lane = self.next_global_lane % GLOBAL_DANMAKU_LANES;
        self.next_global_lane = (lane + 1) % GLOBAL_DANMAKU_LANES;
        lane
    }

    pub(super) fn push_danmaku(&mut self, item: DanmakuItem) {
        if self.seen_danmaku_ids.contains(&item.id)
            || self.danmaku.iter().any(|existing| existing.id == item.id)
        {
            return;
        }
        self.seen_danmaku_ids.insert(item.id.clone());
        self.seen_danmaku_order.push_back(item.id.clone());
        while self.seen_danmaku_order.len() > MAX_SEEN_DANMAKU_IDS {
            if let Some(old) = self.seen_danmaku_order.pop_front() {
                self.seen_danmaku_ids.remove(&old);
            }
        }
        self.danmaku.push_back(item);
        while self.danmaku.len() > MAX_DANMAKU_ITEMS {
            self.danmaku.pop_front();
        }
    }

    /// Replace the cached persistent records loaded from `history.loro`.
    ///
    /// On the first call after construction or [`Self::reset_for_project`], existing
    /// mentions are recorded as already-notified so opening a project does not chime-spam
    /// historical reminders (they still count as unread). Subsequent calls emit
    /// [`IncomingNotification::Mentioned`] for newly seen remote mentions targeting the
    /// local user.
    pub fn set_records(&mut self, records: Vec<RaidRecord>) -> Vec<IncomingNotification> {
        let had_records_baseline = self.records_initialized;
        self.records = records;
        self.records_initialized = true;

        let mut notifications = Vec::new();
        for rec in &self.records {
            if rec.state == RecordState::Archived {
                continue;
            }
            for mention in rec.mentions() {
                if !queries::mention_targets_local(
                    &mention,
                    &self.local_client_id,
                    &self.local_name,
                ) {
                    continue;
                }
                let key = queries::mention_key(&rec.id, &mention);
                if !self.notified_mentions.insert(key.clone()) {
                    continue;
                }
                self.notified_mentions_order.push_back(key);
                while self.notified_mentions_order.len() > MAX_MENTION_TRACKED {
                    if let Some(old) = self.notified_mentions_order.pop_front() {
                        self.notified_mentions.remove(&old);
                    }
                }
                if had_records_baseline && mention.by != self.local_name {
                    notifications.push(IncomingNotification::Mentioned {
                        record_id: rec.id.clone(),
                        by_name: mention.by,
                        title: rec.title.clone(),
                        anchor: rec.anchor.clone(),
                    });
                }
            }
        }
        notifications
    }

    /// Replace the cached missing-plugin advisory report.
    pub fn set_plugin_report(&mut self, report: MissingPluginReport) {
        self.plugin_report = report;
    }

    /// Expire transient pings, danmaku bubbles, hearts, ready checks, summons, and wire events.
    pub fn tick(&mut self, now_ms: i64) {
        self.local_wire.prune_expired(now_ms);
        if self.local_wire.events.is_empty() {
            self.local_wire.sent_ms = self
                .local_wire
                .active_support
                .as_ref()
                .map(|s| s.created_ms);
        }
        self.prune_support_actions_on_tick(now_ms);
        if self.pending_like_count > 0 && self.like_flush_due(now_ms) {
            self.flush_pending_likes(now_ms);
        }
        self.active_pings.retain(|p| p.expires_ms > now_ms);
        self.danmaku
            .retain(|d| d.created_ms.saturating_add(i64::from(d.duration_ms)) > now_ms);
        self.hearts
            .retain(|h| now_ms.saturating_sub(h.created_ms) <= i64::from(h.duration_ms));
        if self.local_like_combo > 0
            && now_ms.saturating_sub(self.last_local_like_ms) > LIKE_COMBO_WINDOW_MS
        {
            self.local_like_combo = 0;
        }
        if self
            .active_ready_check
            .as_ref()
            .is_some_and(|c| c.expires_ms <= now_ms)
        {
            self.active_ready_check = None;
        }
        if self
            .active_summon
            .as_ref()
            .is_some_and(|s| s.expires_ms <= now_ms)
        {
            self.active_summon = None;
        }
    }

    /// Total viewer count currently in the room (local collaborator plus remote peers).
    pub fn viewer_count(&self) -> usize {
        1usize.saturating_add(self.peers.len())
    }

    /// Return non-expired danmaku items for `channel` (filtered by comp when `channel == Comp`).
    pub fn active_danmaku(
        &self,
        channel: DanmakuChannel,
        comp: Option<&PrimPath>,
        comp_ae_id: Option<i32>,
        now_ms: i64,
    ) -> Vec<&DanmakuItem> {
        self.danmaku
            .iter()
            .filter(|d| d.channel == channel)
            .filter(|d| d.created_ms.saturating_add(i64::from(d.duration_ms)) > now_ms)
            .filter(|d| match channel {
                DanmakuChannel::Global => true,
                DanmakuChannel::Comp => match (comp, comp_ae_id) {
                    (None, None) => true,
                    (Some(c), aid) => match (d.comp_ae_id, aid) {
                        (Some(da), Some(ca)) => da == ca,
                        _ => d.comp_path.as_ref() == Some(c),
                    },
                    (None, Some(ca)) => d.comp_ae_id == Some(ca),
                },
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::RequiredMissingPlugin;
    use crate::records::{RaidRecord, RecordState};
    use crate::wire::{EVENT_LIKE, LikePayload, PluginEntry, PluginKind};

    fn sample_anchor(comp: &str) -> Anchor {
        Anchor {
            comp_ae_id: Some(7),
            comp_path: PrimPath::new(comp).unwrap(),
            layer_ae_id: None,
            layer_path: None,
            property: None,
            time_flicks: Some(0),
            viewport_pos: Some([320.0, 180.0]),
            zoom: None,
            follow_peer: None,
        }
    }

    #[test]
    fn dedup_ttl_and_ready_check_tally() {
        let mut sender = RaidState::new();
        sender.set_local_identity("alice", "Alice", [255, 100, 100]);
        sender.emit_ping("fix", "Fix", sample_anchor("/comps/main"), 1_000);
        sender.emit_chat("Check frame 0", None, 1_000);
        let check = sender.start_ready_check("Export?", 1_000);
        sender.cast_ready_vote(check.check_id.clone(), ReadyVoteState::Ready, None, 1_100);
        // Push an already-expired ping manually.
        sender.local_wire.push_event(EventEnvelope {
            seq: 99,
            ts_ms: 100,
            ttl_ms: 500,
            kind: EVENT_PING.into(),
            anchor: Some(sample_anchor("/comps/main")),
            payload: serde_json::json!({"slice_id": "old", "label": "Old"}),
        });

        let mut bob = RaidState::new();
        bob.set_local_identity("bob", "Bob", [100, 200, 255]);
        let input = [RemotePeerInput {
            client_id: "alice",
            name: "Alice",
            color: [255, 100, 100],
            wire: Some(sender.local_wire.clone()),
        }];

        let first = bob.ingest_peers(&input, 1_500);
        assert_eq!(first.len(), 3);
        assert_eq!(bob.unread_pings, 1);
        assert_eq!(bob.unread_comms, 1);
        assert_eq!(bob.total_badge_count(), 3);
        assert_eq!(bob.active_ready_check.as_ref().unwrap().ready_count(), 1);

        // Re-ingesting identical `(client_id, seq)` emits nothing.
        let second = bob.ingest_peers(&input, 1_600);
        assert!(second.is_empty());

        // Local NotReady vote tallies alongside Alice's Ready vote.
        bob.cast_ready_vote(
            check.check_id.clone(),
            ReadyVoteState::NotReady,
            Some("need tweak".into()),
            1_700,
        );
        let active = bob.active_ready_check.as_ref().unwrap();
        assert_eq!(active.ready_count(), 1);
        assert_eq!(active.not_ready_count(), 1);

        bob.mark_comms_read();
        assert_eq!(bob.unread_comms, 0);
        assert_eq!(bob.unread_pings, 0);
        assert_eq!(bob.total_badge_count(), 1);

        // TTL expiry cleans up ping and ready check relative to receiver ingest clock (1_500).
        bob.tick(1_500 + i64::from(READY_CHECK_TTL_MS));
        assert!(bob.active_pings.is_empty());
        assert!(bob.active_ready_check.is_none());
        assert_eq!(bob.total_badge_count(), 0);
    }

    #[test]
    fn session_id_restart_resets_seq_window_for_same_client_id() {
        let mut bob = RaidState::new();
        let mut alice_v1 = RaidState::new();
        alice_v1.set_local_identity("alice", "Alice", [255, 100, 100]);
        assert_ne!(alice_v1.session_id(), 0);

        alice_v1.emit_ping("fix", "First", sample_anchor("/comps/main"), 1_000);
        alice_v1.emit_chat("Hi before restart", None, 1_100);
        let notifs1 = bob.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 100, 100],
                wire: Some(alice_v1.local_wire_for_send(1_200, false)),
            }],
            1_200,
        );
        assert_eq!(notifs1.len(), 2);

        // Alice restarts BAE with the exact same persistent client_id and seq = 1..2.
        let mut alice_v2 = RaidState::new();
        alice_v2.set_local_identity("alice", "Alice", [255, 100, 100]);
        assert_ne!(alice_v2.session_id(), alice_v1.session_id());
        alice_v2.emit_ping("ok", "After restart", sample_anchor("/comps/main"), 5_000);
        alice_v2.emit_chat("Back online", None, 5_100);

        let notifs2 = bob.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 100, 100],
                wire: Some(alice_v2.local_wire_for_send(5_200, false)),
            }],
            5_200,
        );
        assert_eq!(notifs2.len(), 2);
        assert_eq!(bob.chat.back().unwrap().text, "Back online");
    }

    #[test]
    fn clock_skew_plus_and_minus_60s_preserves_event_ttls() {
        let mut alice = RaidState::new();
        alice.set_local_identity("alice", "Alice", [255, 100, 100]);
        // Alice's clock is at 100_000 ms; ping emitted 1_000 ms before send.
        alice.emit_ping("check", "Look", sample_anchor("/comps/main"), 100_000);
        alice.emit_chat("Skew test", None, 100_000);
        // local_wire_for_send keeps sent_ms stable across ticks while events remain unexpired.
        let stable_a = alice.local_wire_for_send(101_000, false);
        let stable_b = alice.local_wire_for_send(102_500, false);
        assert_eq!(stable_a, stable_b);
        assert_eq!(stable_a.sent_ms, Some(100_000));

        // Simulate outbound send stamping live wall-clock sent_ms 1s after emission.
        let mut wire = stable_a;
        wire.sent_ms = Some(101_000);

        // Receiver B is +60s ahead (now_ms = 161_000).
        let mut ahead = RaidState::new();
        let notifs_ahead = ahead.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 100, 100],
                wire: Some(wire.clone()),
            }],
            161_000,
        );
        assert_eq!(notifs_ahead.len(), 2);
        assert_eq!(ahead.active_pings[0].ts_ms, 160_000);
        assert_eq!(ahead.active_pings[0].expires_ms, 165_000);
        assert_eq!(ahead.danmaku[0].created_ms, 160_000);
        ahead.tick(164_999);
        assert_eq!(ahead.active_pings.len(), 1);
        ahead.tick(165_000);
        assert!(ahead.active_pings.is_empty());

        // Receiver C is -60s behind (now_ms = 41_000).
        let mut behind = RaidState::new();
        let notifs_behind = behind.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 100, 100],
                wire: Some(wire),
            }],
            41_000,
        );
        assert_eq!(notifs_behind.len(), 2);
        assert_eq!(behind.active_pings[0].ts_ms, 40_000);
        assert_eq!(behind.active_pings[0].expires_ms, 45_000);
        behind.tick(45_000);
        assert!(behind.active_pings.is_empty());
    }

    #[test]
    fn reset_for_project_clears_session_data_and_preserves_identity_and_plugins() {
        let mut state = RaidState::new();
        state.set_local_identity("alice-id", "Alice", [20, 140, 220]);
        let inv = PluginInventory::new(vec![PluginEntry {
            id: "fx.glow".into(),
            name: "Glow".into(),
            kind: PluginKind::Bae,
            version: "1.0.0".into(),
        }]);
        state.set_local_inventory(inv.clone());
        let expected_hash = state.local_plugin_hash().unwrap();
        let prev_session = state.session_id();

        state.set_connection(RaidConnectionState::Connected);
        assert!(state.is_collab_active());
        state.set_local_status(StatusSlot {
            tag: "polishing".into(),
            note: Some("busy".into()),
            busy_comp_ae_id: Some(7),
            busy_comp_path: Some("/comps/a".into()),
            caution: true,
            auto: false,
            updated_ms: 100,
        });
        state.emit_ping("check", "Ping", sample_anchor("/comps/a"), 1_000);
        state.emit_chat("Hello A", None, 1_000);
        state.emit_like(Some(7), Some(PrimPath::new("/comps/a").unwrap()), 1_000);
        state.start_ready_check("Ready?", 1_000);
        state.dismiss_banner("ready_check:x");
        state.set_records(vec![RaidRecord::new_quest(None, "Q", "", "u", None, 1)]);
        state.ingest_peers(
            &[RemotePeerInput {
                client_id: "bob",
                name: "Bob",
                color: [1, 2, 3],
                wire: Some(RaidWireV1 {
                    session_id: 99,
                    sent_ms: Some(1_000),
                    plugin_hash: Some(inv.hash),
                    plugins: Some(inv.clone()),
                    events: vec![],
                    ..RaidWireV1::default()
                }),
            }],
            1_000,
        );

        state.reset_for_project();

        assert_eq!(state.connection, RaidConnectionState::Solo);
        assert!(!state.is_collab_active());
        assert_ne!(state.session_id(), prev_session);
        assert_eq!(state.next_seq, 1);
        assert!(state.peers.is_empty());
        assert!(state.active_pings.is_empty());
        assert!(state.chat.is_empty());
        assert!(state.danmaku.is_empty());
        assert!(state.hearts.is_empty());
        assert!(state.active_ready_check.is_none());
        assert!(state.active_summon.is_none());
        assert_eq!(state.session_likes, 0);
        assert!(state.records.is_empty());
        assert!(state.local_wire.events.is_empty());
        assert!(state.local_wire.ready_vote.is_none());
        assert!(state.local_wire.status.is_none());
        assert!(state.dismissed_banners.is_empty());
        assert!(state.seen_events.is_empty());
        assert!(state.peer_plugin_cache.is_empty());

        // Preserved identity and plugins.
        assert_eq!(state.local_client_id, "alice-id");
        assert_eq!(state.local_name(), "Alice");
        assert_eq!(state.local_color(), [20, 140, 220]);
        assert_eq!(state.local_plugin_hash(), Some(expected_hash));
        assert_eq!(state.local_inventory.as_ref(), Some(&inv));
    }

    #[test]
    fn plugin_hash_caches_peer_inventory_when_wire_omits_plugins() {
        let mut alice = RaidState::new();
        let inv = PluginInventory::new(vec![PluginEntry {
            id: "com.fx.spark".into(),
            name: "Spark".into(),
            kind: PluginKind::Aex,
            version: "3.1".into(),
        }]);
        alice.set_local_inventory(inv.clone());
        let hash = alice.local_plugin_hash().unwrap();

        let full_wire = alice.local_wire_for_send(1_000, true);
        assert_eq!(full_wire.plugins.as_ref(), Some(&inv));
        assert_eq!(full_wire.plugin_hash, Some(hash));

        let slim_wire = alice.local_wire_for_send(1_100, false);
        assert_eq!(slim_wire.plugins, None);
        assert_eq!(slim_wire.plugin_hash, Some(hash));

        let mut bob = RaidState::new();
        bob.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 100, 100],
                wire: Some(full_wire),
            }],
            1_000,
        );
        assert_eq!(bob.peers["alice"].plugins.as_ref(), Some(&inv));

        // Subsequent slim tick with matching hash retains cached inventory.
        bob.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 100, 100],
                wire: Some(slim_wire),
            }],
            1_100,
        );
        assert_eq!(bob.peers["alice"].plugins.as_ref(), Some(&inv));

        // Unknown hash without payload clears plugins instead of serving stale data.
        let mut unknown = alice.local_wire_for_send(1_200, false);
        unknown.plugin_hash = Some(hash.wrapping_add(1));
        bob.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 100, 100],
                wire: Some(unknown),
            }],
            1_200,
        );
        assert_eq!(bob.peers["alice"].plugins, None);
    }

    #[test]
    fn comp_chat_queries_merge_per_message_and_legacy_records() {
        let comp = PrimPath::new("/comps/main").unwrap();
        let legacy = RaidRecord::append_comp_chat_message(
            None,
            Some(7),
            comp.clone(),
            CompChatMessage {
                id: "legacy-1".into(),
                author: "alice".into(),
                author_name: "Alice".into(),
                color: [255, 100, 100],
                text: "Old blob msg".into(),
                anchor: None,
                ts_ms: 100,
            },
            "alice",
            100,
        );
        let modern = RaidRecord::new_comp_chat_message_record(
            Some(7),
            comp.clone(),
            CompChatMessage {
                id: "modern-2".into(),
                author: "bob".into(),
                author_name: "Bob".into(),
                color: [100, 200, 255],
                text: "New per-key msg".into(),
                anchor: None,
                ts_ms: 200,
            },
            "bob",
            200,
        );
        let mut state = RaidState::new();
        state.set_records(vec![legacy, modern]);
        let msgs = state.comp_chat_messages(&comp, Some(7));
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].id, "legacy-1");
        assert_eq!(msgs[1].id, "modern-2");
    }

    #[test]
    fn priority_banner_precedence_and_dismiss_cap() {
        let mut state = RaidState::new();
        let comp = PrimPath::new("/comps/main").unwrap();
        let peer_wire = RaidWireV1 {
            status: Some(StatusSlot {
                tag: "polishing".into(),
                note: Some("do not edit".into()),
                busy_comp_ae_id: Some(7),
                busy_comp_path: Some("/comps/renamed".into()),
                caution: true,
                auto: false,
                updated_ms: 500,
            }),
            events: vec![EventEnvelope {
                seq: 1,
                ts_ms: 1_000,
                ttl_ms: SUMMON_TTL_MS,
                kind: EVENT_SUMMON.into(),
                anchor: Some(sample_anchor("/comps/main")),
                payload: serde_json::json!({ "message": "Come here" }),
            }],
            ..RaidWireV1::default()
        };
        state.ingest_peers(
            &[RemotePeerInput {
                client_id: "peer-a",
                name: "Alice",
                color: [200, 120, 80],
                wire: Some(peer_wire),
            }],
            1_000,
        );
        state.set_plugin_report(MissingPluginReport {
            required_missing: vec![RequiredMissingPlugin {
                id: "fx.missing".into(),
                display_name: "Missing FX".into(),
                kind: PluginKind::Aex,
                expected_version: None,
                used_in_comps: vec![comp.clone()],
                first_anchor: sample_anchor("/comps/main"),
                installed_by_peers: vec!["Alice".into()],
                download_hint: None,
                recommended_version: None,
            }],
            peer_only: Vec::new(),
        });
        state.start_ready_check("Ready?", 1_000);

        let b1 = state.priority_banner(Some(&comp), Some(7)).unwrap();
        let k1 = match b1 {
            PriorityBanner::Summon { dismiss_key, .. } => dismiss_key,
            other => panic!("expected Summon, got {other:?}"),
        };
        state.dismiss_banner(k1);

        let b2 = state.priority_banner(Some(&comp), Some(7)).unwrap();
        let k2 = match b2 {
            PriorityBanner::ReadyCheck { dismiss_key, .. } => dismiss_key,
            other => panic!("expected ReadyCheck, got {other:?}"),
        };
        state.dismiss_banner(k2);

        let b3 = state.priority_banner(Some(&comp), Some(7)).unwrap();
        let k3 = match b3 {
            PriorityBanner::MissingPlugins {
                dismiss_key, count, ..
            } => {
                assert_eq!(count, 1);
                dismiss_key
            }
            other => panic!("expected MissingPlugins, got {other:?}"),
        };
        state.dismiss_banner(k3);

        let b4 = state.priority_banner(Some(&comp), Some(7)).unwrap();
        let k4 = match b4 {
            PriorityBanner::CompCaution {
                dismiss_key,
                peer_name,
                ..
            } => {
                assert_eq!(peer_name, "Alice");
                dismiss_key
            }
            other => panic!("expected CompCaution, got {other:?}"),
        };
        state.dismiss_banner(k4);
        assert_eq!(state.priority_banner(Some(&comp), Some(7)), None);

        // Dismissed banners stay bounded at MAX_DISMISSED_BANNERS.
        for i in 0..(types::MAX_DISMISSED_BANNERS + 20) {
            state.dismiss_banner(format!("k-{i}"));
        }
        assert_eq!(state.dismissed_banners.len(), types::MAX_DISMISSED_BANNERS);
    }

    #[test]
    fn self_summon_and_auto_status_do_not_raise_banners() {
        let mut state = RaidState::new();
        state.set_local_identity("local-peer", "You", [80, 160, 240]);
        let comp = PrimPath::new("/comps/main").unwrap();
        state.emit_summon("look here", sample_anchor("/comps/main"), 1_000);
        assert_eq!(state.active_summon, None);
        assert_eq!(state.total_badge_count(), 0);

        let peer_wire = RaidWireV1 {
            status: Some(StatusSlot {
                tag: "auto_grading".into(),
                note: None,
                busy_comp_ae_id: Some(7),
                busy_comp_path: Some("/comps/main".into()),
                caution: true,
                auto: true,
                updated_ms: 500,
            }),
            ..RaidWireV1::default()
        };
        state.ingest_peers(
            &[RemotePeerInput {
                client_id: "peer-a",
                name: "Alice",
                color: [200, 120, 80],
                wire: Some(peer_wire),
            }],
            500,
        );
        assert_eq!(state.priority_banner(Some(&comp), Some(7)), None);
    }

    #[test]
    fn dual_danmaku_lanes_comp_chat_dedup_and_ttl() {
        let comp_a = PrimPath::new("/comps/main").unwrap();
        let comp_b = PrimPath::new("/comps/other").unwrap();
        let mut sender = RaidState::new();
        sender.set_local_identity("alice", "Alice", [255, 120, 80]);

        for i in 0..5 {
            sender.emit_chat(format!("g{i}"), None, 1_000 + i);
        }
        let global = sender.active_danmaku(DanmakuChannel::Global, None, None, 1_100);
        assert_eq!(global.len(), 5);
        let lanes: Vec<usize> = global.iter().map(|d| d.lane).collect();
        assert_eq!(lanes, vec![0, 1, 2, 3, 0]);

        let comp_msg = sender.emit_comp_chat(
            Some(7),
            comp_a.clone(),
            "Tighten rim light".into(),
            None,
            2_000,
        );
        assert_eq!(
            sender
                .active_danmaku(DanmakuChannel::Comp, Some(&comp_a), Some(7), 2_100)
                .len(),
            1
        );
        assert!(
            sender
                .active_danmaku(DanmakuChannel::Comp, Some(&comp_b), Some(8), 2_100)
                .is_empty()
        );

        let mut bob = RaidState::new();
        bob.set_local_identity("bob", "Bob", [80, 180, 255]);
        let input = [RemotePeerInput {
            client_id: "alice",
            name: "Alice",
            color: [255, 120, 80],
            wire: Some(sender.local_wire.clone()),
        }];
        let notifs = bob.ingest_peers(&input, 2_100);
        assert_eq!(notifs.len(), 5);
        assert_eq!(bob.chat.len(), 5);
        assert_eq!(
            bob.active_danmaku(DanmakuChannel::Global, None, None, 2_100)
                .len(),
            5
        );
        assert_eq!(
            bob.active_danmaku(DanmakuChannel::Comp, Some(&comp_a), Some(7), 2_100)[0].id,
            comp_msg.id
        );

        // Even if RECORD_COMP_CHAT synced before presence, the live wire event bubbles once.
        let mut carol = RaidState::new();
        let persisted = RaidRecord::append_comp_chat_message(
            None,
            Some(7),
            comp_a.clone(),
            comp_msg,
            "alice",
            2_000,
        );
        carol.set_records(vec![persisted]);
        carol.ingest_peers(&input, 2_100);
        carol.ingest_peers(&input, 2_150);
        assert_eq!(
            carol
                .active_danmaku(DanmakuChannel::Comp, Some(&comp_a), Some(7), 2_100)
                .len(),
            1
        );
        assert_eq!(carol.comp_chat_messages(&comp_a, Some(7)).len(), 1);

        // Sender sent at 2_000, Bob ingested at 2_100 (+100ms transit):
        // g4 age is 2_000 - 1_004 = 996ms, so it expires at 2_100 - 996 + 8_500 = 9_604;
        // comp msg age is 0ms, so it expires at 2_100 + 8_000 = 10_100.
        bob.tick(9_604);
        assert!(
            bob.active_danmaku(DanmakuChannel::Global, None, None, 9_604)
                .is_empty()
        );
        assert_eq!(
            bob.active_danmaku(DanmakuChannel::Comp, Some(&comp_a), Some(7), 9_604)
                .len(),
            1
        );
        bob.tick(2_100 + i64::from(COMP_DANMAKU_MS));
        assert!(bob.danmaku.is_empty());
    }

    #[test]
    fn rounds_archiving_and_combined_annotation_numbering() {
        let mut state = RaidState::new();
        let comp = PrimPath::new("/comps/main").unwrap();
        let renamed = PrimPath::new("/comps/hero").unwrap();

        let init_rounds = state.rounds_for(&comp, Some(7));
        assert_eq!(init_rounds.len(), 1);
        assert_eq!(init_rounds[0].round, 1);
        assert_eq!(state.active_round_for(&comp, Some(7)), 1);

        let mut r1 = RaidRecord::new_round_record(Some(7), comp.clone(), 1, "V1", "alice", 10);
        r1.archive_round("alice", 20);
        let r2 = RaidRecord::new_round_record(Some(7), comp.clone(), 2, "V2", "bob", 30);
        let p1 =
            RaidRecord::new_pin_in_round(sample_anchor("/comps/main"), "P1", "", "u", 2, 2, 40);
        let reg1 = RaidRecord::new_region_in_round(
            sample_anchor("/comps/main"),
            [0.0, 0.0, 50.0, 50.0],
            "R1",
            "",
            "u",
            2,
            4,
            41,
        );
        let mut archived_reg = RaidRecord::new_region_in_round(
            sample_anchor("/comps/main"),
            [0.0, 0.0, 10.0, 10.0],
            "Old",
            "",
            "u",
            2,
            9,
            42,
        );
        archived_reg.state = RecordState::Archived;
        let round3_quest = RaidRecord::new_quest_in_round(
            Some(sample_anchor("/comps/main")),
            "Q3",
            "",
            "u",
            None,
            3,
            43,
        );

        state.set_records(vec![r1, r2, p1, reg1, archived_reg, round3_quest]);
        let rounds = state.rounds_for(&renamed, Some(7));
        assert_eq!(
            rounds.iter().map(|r| r.round).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert!(state.is_round_archived(&renamed, Some(7), 1));
        assert!(!state.is_round_archived(&renamed, Some(7), 2));
        assert_eq!(state.active_round_for(&renamed, Some(7)), 3);
        assert_eq!(state.next_annotation_number_for(&renamed, Some(7), 2), 5);
        assert_eq!(state.next_annotation_number_for(&renamed, Some(7), 3), 1);

        let mut only_r1 = RaidRecord::new_round_record(Some(7), comp.clone(), 1, "V1", "alice", 10);
        only_r1.archive_round("alice", 20);
        let mut only_r2 = RaidRecord::new_round_record(Some(7), comp, 2, "V2", "alice", 30);
        only_r2.archive_round("alice", 40);
        state.set_records(vec![only_r1, only_r2]);
        assert_eq!(state.active_round_for(&renamed, Some(7)), 3);
        assert!(comp_matches(
            Some(7),
            &PrimPath::new("/a").unwrap(),
            Some(7),
            &PrimPath::new("/b").unwrap()
        ));
        assert!(!comp_matches(
            None,
            &PrimPath::new("/a").unwrap(),
            Some(7),
            &PrimPath::new("/b").unwrap()
        ));
    }

    #[test]
    fn emit_like_batches_wire_events_tracks_combo_and_caps_hearts() {
        let comp = PrimPath::new("/comps/main").unwrap();
        let mut state = RaidState::new();
        state.set_local_identity("alice", "Alice", [255, 90, 120]);
        assert_eq!(state.viewer_count(), 1);

        assert_eq!(state.emit_like(Some(7), Some(comp.clone()), 1_000), 1);
        assert_eq!(state.session_likes, 1);
        assert_eq!(state.local_wire.events.len(), 1);
        assert_eq!(state.local_wire.events[0].kind, EVENT_LIKE);

        for i in 1..=10u32 {
            assert_eq!(
                state.emit_like(Some(7), Some(comp.clone()), 1_000 + i64::from(i) * 10),
                i + 1
            );
        }
        assert_eq!(state.session_likes, 11);
        assert_eq!(state.local_wire.events.len(), 1);
        assert_eq!(state.hearts.len(), 13);

        state.tick(1_249);
        assert_eq!(state.local_wire.events.len(), 1);
        state.tick(1_250);
        assert_eq!(state.local_wire.events.len(), 2);
        let batched: LikePayload =
            serde_json::from_value(state.local_wire.events[1].payload.clone()).unwrap();
        assert_eq!(batched.count, 10);

        let last_click_ms = 1_100;
        assert_eq!(
            state.active_like_combo(last_click_ms + LIKE_COMBO_WINDOW_MS),
            11
        );
        state.tick(last_click_ms + LIKE_COMBO_WINDOW_MS + 1);
        assert_eq!(state.local_like_combo, 0);

        for i in 1..=50i64 {
            state.emit_like(Some(7), Some(comp.clone()), last_click_ms + 2_000 + i);
        }
        assert_eq!(state.hearts.len(), MAX_FLOATING_HEARTS);
    }

    #[test]
    fn remote_like_clamps_spawns_staggered_hearts_and_tick_prunes() {
        let comp = PrimPath::new("/comps/main").unwrap();
        let mut wire = RaidWireV1::default();
        wire.push_event(EventEnvelope {
            seq: 1,
            ts_ms: 2_000,
            ttl_ms: LIKE_TTL_MS,
            kind: EVENT_LIKE.into(),
            anchor: None,
            payload: serde_json::to_value(LikePayload {
                count: 99,
                comp_ae_id: Some(7),
                comp_path: Some(comp),
            })
            .unwrap(),
        });

        let mut receiver = RaidState::new();
        let notifs = receiver.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 110, 140],
                wire: Some(wire),
            }],
            2_100,
        );
        assert_eq!(receiver.session_likes, 50);
        assert_eq!(receiver.hearts.len(), 6);
        assert_eq!(
            notifs,
            vec![IncomingNotification::Like {
                sender_name: "Alice".into(),
                count: 50,
            }]
        );
        receiver.tick(2_550 + i64::from(HEART_VISUAL_MS) + 1);
        assert!(receiver.hearts.is_empty());
    }

    #[test]
    fn support_ticket_lifecycle_tie_break_skew_and_prune() {
        let anchor = sample_anchor("/comps/main");
        let mut alice = RaidState::new();
        alice.set_local_identity("alice", "Alice", [255, 110, 90]);
        let ticket_id = alice.open_support("Need help on rim light", anchor.clone(), 100_000);
        assert!(alice.local_has_active_support());
        assert_eq!(alice.active_support_tickets().len(), 1);
        assert_eq!(alice.active_support_tickets()[0].ticket_id, ticket_id);
        assert_eq!(
            alice.active_support_tickets()[0].state,
            SupportTicketState::Open
        );
        // sent_ms stays throttle-stable from active_support.created_ms when events is empty.
        let stable_a = alice.local_wire_for_send(101_000, false);
        let stable_b = alice.local_wire_for_send(102_500, false);
        assert_eq!(stable_a, stable_b);
        assert_eq!(stable_a.sent_ms, Some(100_000));

        // Simulate outbound wire sent 1_000 ms after creation to a peer +60 s ahead.
        let mut alice_wire = stable_a;
        alice_wire.sent_ms = Some(101_000);

        let mut bob = RaidState::new();
        bob.set_local_identity("bob", "Bob", [80, 180, 255]);
        let first_notifs = bob.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 110, 90],
                wire: Some(alice_wire.clone()),
            }],
            161_000,
        );
        assert_eq!(
            first_notifs,
            vec![IncomingNotification::SupportOpened {
                ticket_id: ticket_id.clone(),
                requester_name: "Alice".into(),
                message: "Need help on rim light".into(),
                anchor: anchor.clone(),
            }]
        );
        // Clock skew anchored: 161_000 - (101_000 - 100_000) == 160_000.
        assert_eq!(bob.active_support_tickets()[0].created_local_ms, 160_000);

        // Re-ingesting the same ticket does not re-emit SupportOpened or shift created_local_ms.
        let second_notifs = bob.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 110, 90],
                wire: Some(alice_wire.clone()),
            }],
            162_000,
        );
        assert!(second_notifs.is_empty());
        assert_eq!(bob.active_support_tickets()[0].created_local_ms, 160_000);

        // Claim tie-break chooses earliest (ts_ms, actor_id): carol < dave at equal ts_ms.
        bob.claim_support(&ticket_id, 162_500);
        assert_eq!(
            bob.active_support_tickets()[0].state,
            SupportTicketState::Claimed {
                by_id: "bob".into(),
                by_name: "Bob".into(),
            }
        );
        let mut carol_wire = RaidWireV1::default();
        carol_wire.support_actions.push(SupportActionWire {
            ticket_id: ticket_id.clone(),
            kind: SupportActionKind::Claim,
            actor_name: "Carol".into(),
            ts_ms: 162_000,
        });
        let mut dave_wire = RaidWireV1::default();
        dave_wire.support_actions.push(SupportActionWire {
            ticket_id: ticket_id.clone(),
            kind: SupportActionKind::Claim,
            actor_name: "Dave".into(),
            ts_ms: 162_000,
        });
        bob.ingest_peers(
            &[
                RemotePeerInput {
                    client_id: "alice",
                    name: "Alice",
                    color: [255, 110, 90],
                    wire: Some(alice_wire.clone()),
                },
                RemotePeerInput {
                    client_id: "dave",
                    name: "Dave",
                    color: [100, 220, 140],
                    wire: Some(dave_wire),
                },
                RemotePeerInput {
                    client_id: "carol",
                    name: "Carol",
                    color: [230, 190, 90],
                    wire: Some(carol_wire),
                },
            ],
            162_600,
        );
        assert_eq!(
            bob.active_support_tickets()[0].state,
            SupportTicketState::Claimed {
                by_id: "carol".into(),
                by_name: "Carol".into(),
            }
        );

        // Bob completes the ticket -> hidden on Bob, Complete kept for 15s, Claim dropped.
        bob.complete_support(&ticket_id, 163_000);
        assert!(bob.active_support_tickets().is_empty());
        assert_eq!(bob.local_wire.support_actions.len(), 1);
        assert_eq!(
            bob.local_wire.support_actions[0].kind,
            SupportActionKind::Complete
        );

        // Remote Complete clears Alice's local_wire.active_support automatically.
        let bob_wire = bob.local_wire_for_send(163_100, false);
        alice.ingest_peers(
            &[RemotePeerInput {
                client_id: "bob",
                name: "Bob",
                color: [80, 180, 255],
                wire: Some(bob_wire),
            }],
            103_100,
        );
        assert!(!alice.local_has_active_support());
        assert!(alice.active_support_tickets().is_empty());

        // Complete remains retained until 15s elapsed, then tick prunes it.
        bob.tick(163_000 + SUPPORT_COMPLETE_RETAIN_MS - 1);
        assert_eq!(bob.local_wire.support_actions.len(), 1);
        bob.tick(163_000 + SUPPORT_COMPLETE_RETAIN_MS);
        assert!(bob.local_wire.support_actions.is_empty());

        // reset_for_project clears support state cleanly.
        alice.open_support("Reset me", anchor, 200_000);
        alice.reset_for_project();
        assert!(!alice.local_has_active_support());
        assert!(alice.active_support_tickets().is_empty());
        assert!(alice.local_wire.support_actions.is_empty());
        assert!(alice.support_first_seen.is_empty());
        assert!(alice.seen_support_ids.is_empty());
    }

    #[test]
    fn danmaku_anchor_preserved_locally_and_remotely() {
        let anchor = sample_anchor("/comps/main");
        let mut alice = RaidState::new();
        alice.set_local_identity("alice", "Alice", [255, 100, 100]);
        alice.emit_chat("Global anchored", Some(anchor.clone()), 1_000);
        alice.emit_comp_chat(
            Some(7),
            PrimPath::new("/comps/main").unwrap(),
            "Comp anchored".into(),
            Some(anchor.clone()),
            1_050,
        );
        assert_eq!(alice.danmaku[0].anchor.as_ref(), Some(&anchor));
        assert_eq!(alice.danmaku[1].anchor.as_ref(), Some(&anchor));

        let mut bob = RaidState::new();
        bob.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 100, 100],
                wire: Some(alice.local_wire_for_send(1_100, false)),
            }],
            1_100,
        );
        assert_eq!(bob.danmaku.len(), 2);
        assert_eq!(bob.danmaku[0].anchor.as_ref(), Some(&anchor));
        assert_eq!(bob.danmaku[1].anchor.as_ref(), Some(&anchor));

        // Remote unanchored comp chat carries a routing-only comp anchor on the wire,
        // so its received DanmakuItem must stay click-through (anchor == None).
        let mut carol = RaidState::new();
        carol.set_local_identity("carol", "Carol", [120, 220, 140]);
        let comp = PrimPath::new("/comps/main").unwrap();
        carol.emit_comp_chat(Some(7), comp.clone(), "Plain comp chat".into(), None, 2_000);
        carol.emit_comp_chat(
            Some(7),
            comp,
            "Anchored comp chat".into(),
            Some(anchor.clone()),
            2_050,
        );
        let mut dave = RaidState::new();
        dave.ingest_peers(
            &[RemotePeerInput {
                client_id: "carol",
                name: "Carol",
                color: [120, 220, 140],
                wire: Some(carol.local_wire_for_send(2_100, false)),
            }],
            2_100,
        );
        assert_eq!(dave.danmaku.len(), 2);
        assert_eq!(dave.danmaku[0].text, "Plain comp chat");
        assert_eq!(dave.danmaku[0].anchor, None);
        assert_eq!(dave.danmaku[0].comp_ae_id, Some(7));
        assert_eq!(dave.danmaku[1].text, "Anchored comp chat");
        assert_eq!(dave.danmaku[1].anchor.as_ref(), Some(&anchor));
    }

    #[test]
    fn mentions_reminders_read_tracking_and_notifications() {
        use crate::records::RecordMention;

        let anchor = sample_anchor("/comps/main");
        let mut state = RaidState::new();
        state.set_local_identity("alice", "Alice", [255, 110, 90]);

        let mut historical =
            RaidRecord::new_pin_in_round(anchor.clone(), "Old pin", "Check edge", "Bob", 1, 3, 100);
        historical.add_mention(RecordMention {
            client_id: "alice".into(),
            name: "Alice".into(),
            by: "Bob".into(),
            ts_ms: 100,
        });
        let mut archived =
            RaidRecord::new_pin_in_round(anchor.clone(), "Archived", "Skip", "Bob", 1, 4, 110);
        archived.state = RecordState::Archived;
        archived.add_mention(RecordMention {
            client_id: "alice".into(),
            name: "Alice".into(),
            by: "Bob".into(),
            ts_ms: 110,
        });

        // Initial load suppresses chime notifications while keeping unread badges.
        let initial_notifs = state.set_records(vec![historical.clone(), archived.clone()]);
        assert!(initial_notifs.is_empty());
        assert_eq!(state.unread_reminder_count(), 1);
        let first_list = state.reminders_for_local();
        assert_eq!(first_list.len(), 1);
        assert_eq!(first_list[0].record_number, 3);
        assert_eq!(first_list[0].record_round, 1);
        assert!(first_list[0].unread);

        // New mention matched by case-insensitive display name emits Mentioned notification.
        let mut by_name = RaidRecord::new_freehand_region_in_round(
            anchor.clone(),
            &[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]],
            "New region",
            "Fallback body",
            "Carol",
            7,
            2,
            200,
        );
        by_name.replies.push(crate::records::Reply {
            id: "r1".into(),
            author: "Carol".into(),
            ts_ms: 250,
            body: "Please inspect halo".into(),
        });
        by_name.add_mention(RecordMention {
            client_id: "other-id".into(),
            name: "alice".into(),
            by: "Carol".into(),
            ts_ms: 250,
        });
        let mut self_mention =
            RaidRecord::new_pin_in_round(anchor.clone(), "Self", "Solo test", "Alice", 2, 8, 300);
        self_mention.add_mention(RecordMention {
            client_id: "alice".into(),
            name: "Alice".into(),
            by: "Alice".into(),
            ts_ms: 300,
        });

        let synced_notifs = state.set_records(vec![
            historical.clone(),
            archived.clone(),
            by_name.clone(),
            self_mention.clone(),
        ]);
        assert_eq!(
            synced_notifs,
            vec![IncomingNotification::Mentioned {
                record_id: by_name.id.clone(),
                by_name: "Carol".into(),
                title: "New region".into(),
                anchor: Some(anchor),
            }]
        );
        assert_eq!(state.unread_reminder_count(), 3);
        let reminders = state.reminders_for_local();
        assert_eq!(reminders[0].title, "Self");
        assert_eq!(reminders[1].title, "New region");
        assert_eq!(reminders[1].snippet, "Please inspect halo");
        assert_eq!(reminders[2].title, "Old pin");

        // Re-setting identical records emits nothing new.
        assert!(
            state
                .set_records(vec![historical, archived, by_name, self_mention])
                .is_empty()
        );

        // Marking one read drops unread count by 1; mark_all clears the rest.
        let key_zero = reminders[0].key.clone();
        state.mark_reminder_read(&key_zero);
        assert_eq!(state.unread_reminder_count(), 2);
        state.mark_all_reminders_read();
        assert_eq!(state.unread_reminder_count(), 0);

        // Reset clears read/dismissed/notified tracking and baseline flag.
        state.dismiss_reminder(&key_zero);
        assert!(!state.dismissed_mentions.is_empty());
        state.reset_for_project();
        assert!(!state.records_initialized);
        assert!(state.read_mentions.is_empty());
        assert!(state.dismissed_mentions.is_empty());
        assert!(state.notified_mentions.is_empty());
    }

    #[test]
    fn dismiss_and_clear_all_reminders_persist_across_refresh() {
        let anchor = sample_anchor("/comps/main");
        let mut alice = RaidState::new();
        alice.set_local_identity("alice", "Alice", [255, 110, 90]);
        alice.emit_mention_ping("bob", "Bob", [80, 180, 255], anchor.clone(), 1_000);
        let alice_wire = alice.local_wire_for_send(1_100, false);

        let mut bob = RaidState::new();
        bob.set_local_identity("bob", "Bob", [80, 180, 255]);
        let mut pin1 =
            RaidRecord::new_pin_in_round(anchor.clone(), "Pin A", "Body A", "Alice", 1, 1, 200);
        pin1.add_mention(crate::records::RecordMention {
            client_id: "bob".into(),
            name: "Bob".into(),
            by: "Alice".into(),
            ts_ms: 200,
        });
        let mut pin2 =
            RaidRecord::new_pin_in_round(anchor.clone(), "Pin B", "Body B", "Alice", 1, 2, 300);
        pin2.add_mention(crate::records::RecordMention {
            client_id: "bob".into(),
            name: "Bob".into(),
            by: "Alice".into(),
            ts_ms: 300,
        });
        let _ = bob.set_records(vec![pin1.clone(), pin2.clone()]);
        let _ = bob.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 110, 90],
                wire: Some(alice_wire.clone()),
            }],
            1_100,
        );
        assert_eq!(bob.reminders_for_local().len(), 3);
        assert_eq!(bob.unread_reminder_count(), 3);

        // Dismiss single unread item: removed immediately and unread drops by 1.
        let pin2_key = bob
            .reminders_for_local()
            .into_iter()
            .find(|r| r.title == "Pin B")
            .unwrap()
            .key;
        bob.dismiss_reminder(&pin2_key);
        assert_eq!(bob.reminders_for_local().len(), 2);
        assert_eq!(bob.unread_reminder_count(), 2);
        assert!(bob.reminders_for_local().iter().all(|r| r.title != "Pin B"));

        // Re-syncing records and peers does not resurrect dismissed reminder.
        let _ = bob.set_records(vec![pin1.clone(), pin2.clone()]);
        let _ = bob.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 110, 90],
                wire: Some(alice_wire.clone()),
            }],
            1_200,
        );
        assert_eq!(bob.reminders_for_local().len(), 2);
        assert_eq!(bob.unread_reminder_count(), 2);

        // Clear all removes both record mention and ping reminder cleanly.
        bob.clear_all_reminders();
        assert!(bob.reminders_for_local().is_empty());
        assert_eq!(bob.unread_reminder_count(), 0);
        assert!(bob.ping_reminders.is_empty());

        // Still empty after refresh.
        let _ = bob.set_records(vec![pin1, pin2]);
        let _ = bob.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 110, 90],
                wire: Some(alice_wire),
            }],
            1_300,
        );
        assert!(bob.reminders_for_local().is_empty());
        assert_eq!(bob.unread_reminder_count(), 0);
    }

    #[test]
    fn emit_mention_ping_delivers_remote_and_solo_reminders() {
        let anchor = sample_anchor("/comps/main");

        // Remote peer -> target receives Mentioned notification + unread ping reminder.
        let mut alice = RaidState::new();
        alice.set_local_identity("alice", "Alice", [255, 110, 90]);
        let env = alice.emit_mention_ping("bob", "Bob", [80, 180, 255], anchor.clone(), 1_000);
        assert!(alice.ping_reminders.is_empty());

        let mut bob = RaidState::new();
        bob.set_local_identity("bob", "Bob", [80, 180, 255]);
        let notifs = bob.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 110, 90],
                wire: Some(alice.local_wire_for_send(1_100, false)),
            }],
            1_100,
        );
        assert_eq!(
            notifs,
            vec![IncomingNotification::Mentioned {
                record_id: format!("ping:alice:{}", env.seq),
                by_name: "Alice".into(),
                title: "@Bob".into(),
                anchor: Some(anchor.clone()),
            }]
        );
        assert_eq!(bob.unread_reminder_count(), 1);
        let reminders = bob.reminders_for_local();
        assert_eq!(reminders.len(), 1);
        assert_eq!(reminders[0].record_kind, "ping");
        assert_eq!(reminders[0].title, "@Bob");
        assert_eq!(reminders[0].by_name, "Alice");
        assert_eq!(reminders[0].anchor.as_ref(), Some(&anchor));
        assert!(reminders[0].unread);
        bob.mark_reminder_read(&reminders[0].key);
        assert_eq!(bob.unread_reminder_count(), 0);

        // Solo self-target immediately creates an unread reminder and clears on reset.
        let mut solo = RaidState::new();
        solo.set_local_identity("me", "Alice", [86, 166, 245]);
        solo.emit_mention_ping("me", "Alice", [86, 166, 245], anchor, 2_000);
        assert_eq!(solo.unread_reminder_count(), 1);
        assert_eq!(solo.reminders_for_local()[0].title, "@Alice");
        solo.reset_for_project();
        assert!(solo.ping_reminders.is_empty());
        assert_eq!(solo.unread_reminder_count(), 0);
    }

    #[test]
    fn stage_assignments_ready_check_gating_and_annotated_comps() {
        let comp_a = PrimPath::new("/comps/main").unwrap();
        let comp_a_renamed = PrimPath::new("/comps/hero").unwrap();
        let comp_b = PrimPath::new("/comps/title").unwrap();

        let mut state = RaidState::new();
        state.set_local_identity("alice", "Alice", [255, 100, 100]);
        state.ingest_peers(
            &[RemotePeerInput {
                client_id: "bob",
                name: "Bob",
                color: [100, 200, 255],
                wire: None,
            }],
            100,
        );

        // Defaults when no stage/assignment/round records exist.
        assert_eq!(
            state.project_stage().stage,
            crate::records::ProjectStage::InProgress
        );
        assert_eq!(state.all_rounds(), vec![1]);
        assert!(!state.ready_check_passed());
        assert_eq!(state.ready_check_unassigned_online(), vec!["Alice", "Bob"]);

        let stage_rec = RaidRecord::new_project_stage(
            crate::records::ProjectStage::InReview,
            "Alice",
            "ready_check_passed",
            &[],
            200,
        );
        let assign_alice = RaidRecord::new_member_assignment("alice", "Alice", "1-30", 200);
        let assign_bob_blank = RaidRecord::new_member_assignment("bob", "Bob", "   ", 200);
        let pin_open = RaidRecord::new_pin_in_round(
            Anchor {
                comp_ae_id: Some(7),
                comp_path: comp_a.clone(),
                ..sample_anchor("/comps/main")
            },
            "Open pin",
            "",
            "Alice",
            2,
            1,
            210,
        );
        let mut reg_done = RaidRecord::new_freehand_region_in_round(
            Anchor {
                comp_ae_id: Some(7),
                comp_path: comp_a_renamed.clone(),
                ..sample_anchor("/comps/hero")
            },
            &[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]],
            "Done lasso",
            "",
            "Bob",
            2,
            2,
            220,
        );
        reg_done.state = RecordState::Resolved;
        let mut pin_archived = RaidRecord::new_pin_in_round(
            sample_anchor("/comps/main"),
            "Archived pin",
            "",
            "Alice",
            2,
            3,
            230,
        );
        pin_archived.state = RecordState::Archived;
        let pin_b = RaidRecord::new_pin_in_round(
            Anchor {
                comp_ae_id: Some(9),
                comp_path: comp_b.clone(),
                ..sample_anchor("/comps/title")
            },
            "Title pin",
            "",
            "Alice",
            2,
            1,
            240,
        );
        state.set_records(vec![
            stage_rec,
            assign_alice,
            assign_bob_blank,
            pin_open,
            reg_done,
            pin_archived,
            pin_b,
        ]);

        assert_eq!(
            state.project_stage().stage,
            crate::records::ProjectStage::InReview
        );
        assert_eq!(state.assignment_for("alice").as_deref(), Some("1-30"));
        assert_eq!(state.assignment_for("bob"), None);
        assert_eq!(state.ready_check_unassigned_online(), vec!["Bob"]);
        assert_eq!(state.all_rounds(), vec![1, 2]);

        let comps = state.annotated_comps_in_round(2);
        assert_eq!(comps.len(), 2);
        assert_eq!(comps[0].comp_ae_id, Some(7));
        assert_eq!(comps[0].comp_path, comp_a_renamed);
        assert_eq!(comps[0].unresolved, 1);
        assert_eq!(comps[0].completed, 1);
        assert_eq!(comps[1].comp_ae_id, Some(9));
        assert_eq!(comps[1].unresolved, 1);
        assert_eq!(comps[1].completed, 0);

        // Ready check gating: unassigned Bob blocks pass even if everyone votes Ready.
        let rc = state.start_ready_check("Move to review?", 300);
        state.cast_ready_vote(rc.check_id.clone(), ReadyVoteState::Ready, None, 310);
        let mut bob_vote_wire = RaidWireV1 {
            ready_vote: Some(ReadyVote {
                check_id: rc.check_id.clone(),
                state: ReadyVoteState::Ready,
                reason: None,
                updated_ms: 320,
            }),
            ..RaidWireV1::default()
        };
        state.ingest_peers(
            &[RemotePeerInput {
                client_id: "bob",
                name: "Bob",
                color: [100, 200, 255],
                wire: Some(bob_vote_wire.clone()),
            }],
            320,
        );
        assert!(!state.ready_check_passed());

        // Assigning Bob lets ReadyCheck pass once zero NotReady votes remain.
        state.records.push(RaidRecord::new_member_assignment(
            "bob", "Bob", "31-60", 330,
        ));
        assert!(state.ready_check_unassigned_online().is_empty());
        assert!(state.ready_check_passed());

        // NotReady vote immediately fails the check.
        bob_vote_wire.ready_vote.as_mut().unwrap().state = ReadyVoteState::NotReady;
        state.ingest_peers(
            &[RemotePeerInput {
                client_id: "bob",
                name: "Bob",
                color: [100, 200, 255],
                wire: Some(bob_vote_wire),
            }],
            340,
        );
        assert!(!state.ready_check_passed());
    }
}
