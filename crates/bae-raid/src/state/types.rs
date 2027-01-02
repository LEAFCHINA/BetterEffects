//! Shared constants and data types for [`crate::state`].

use std::collections::BTreeMap;

use bae_model::PrimPath;

use crate::anchor::Anchor;
use crate::wire::{PluginInventory, RaidWireV1, ReadyVote, ReadyVoteState, StatusSlot};

/// Default client id assigned before local identity is explicitly set.
pub const LOCAL_CLIENT_ID: &str = "local";
/// Default TTL for tactical pings (ms).
pub const PING_TTL_MS: u32 = 5_000;
/// Default TTL for summons (ms).
pub const SUMMON_TTL_MS: u32 = 15_000;
/// Default TTL for ephemeral chat messages (ms).
pub const CHAT_TTL_MS: u32 = 30_000;
/// Default TTL for ready checks (ms).
pub const READY_CHECK_TTL_MS: u32 = 30_000;
/// Default TTL for plugin-used alerts (ms).
pub const PLUGIN_USED_TTL_MS: u32 = 15_000;
/// Default TTL for batched like events on the presence wire (ms).
pub const LIKE_TTL_MS: u32 = 6_000;
/// Visual lifetime for one floating-heart particle (ms).
pub const HEART_VISUAL_MS: u32 = 1_900;
/// Window during which consecutive local likes extend the streak combo (ms).
pub const LIKE_COMBO_WINDOW_MS: i64 = 1_400;
/// Maximum floating-heart particles retained in memory.
pub const MAX_FLOATING_HEARTS: usize = 36;
/// Coalescing interval for batching rapid local like clicks onto the wire (ms).
pub const LIKE_WIRE_COALESCE_MS: i64 = 250;
/// Maximum chat messages retained in memory.
pub const MAX_CHAT_MESSAGES: usize = 64;
/// Display duration for global floating danmaku bubbles (ms).
pub const GLOBAL_DANMAKU_MS: u32 = 8_500;
/// Display duration for per-composition live-stream bubbles (ms).
pub const COMP_DANMAKU_MS: u32 = 8_000;
/// Maximum active danmaku items retained in memory across channels.
pub const MAX_DANMAKU_ITEMS: usize = 48;
/// Number of vertical lanes allocated to global danmaku.
pub const GLOBAL_DANMAKU_LANES: usize = 4;

pub(super) const MAX_SEEN_SEQS_PER_PEER: usize = 256;
pub(super) const MAX_SEEN_PEERS: usize = 256;
pub(super) const MAX_SEEN_DANMAKU_IDS: usize = 256;
pub(super) const MAX_DISMISSED_BANNERS: usize = 128;
/// Duration a local `Complete` support action remains on the wire so the requester receives it (ms).
pub const SUPPORT_COMPLETE_RETAIN_MS: i64 = 15_000;
pub(super) const MAX_SUPPORT_TRACKED: usize = 256;
pub(super) const MAX_MENTION_TRACKED: usize = 512;
pub(super) const MAX_PING_REMINDERS: usize = 32;

/// Collaboration session connectivity state for the active project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RaidConnectionState {
    #[default]
    Solo,
    Connecting,
    Connected,
    Reconnecting,
    Offline,
}

impl RaidConnectionState {
    /// Return whether collaboration mode is active (anything other than [`Self::Solo`]).
    pub fn is_collab_active(self) -> bool {
        !matches!(self, Self::Solo)
    }
}

/// Input snapshot describing one remote collaborator for [`crate::state::RaidState::ingest_peers`].
#[derive(Clone, Debug)]
pub struct RemotePeerInput<'a> {
    pub client_id: &'a str,
    pub name: &'a str,
    pub color: [u8; 3],
    pub wire: Option<RaidWireV1>,
}

/// Latest raid-relevant snapshot of one remote peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerRaidSnapshot {
    pub client_id: String,
    pub name: String,
    pub color: [u8; 3],
    pub status: Option<StatusSlot>,
    pub ready_vote: Option<ReadyVote>,
    pub plugins: Option<PluginInventory>,
}

/// Live tactical ping rendered on viewer/timeline overlays.
#[derive(Clone, Debug, PartialEq)]
pub struct ActivePing {
    pub id: String,
    pub client_id: String,
    pub author_name: String,
    pub color: [u8; 3],
    pub slice_id: String,
    pub label: String,
    pub anchor: Anchor,
    pub ts_ms: i64,
    pub expires_ms: i64,
}

/// Channel discriminator for viewer danmaku overlays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DanmakuChannel {
    Global,
    Comp,
}

/// One transient floating danmaku message rendered over the viewer.
#[derive(Clone, Debug, PartialEq)]
pub struct DanmakuItem {
    pub id: String,
    pub channel: DanmakuChannel,
    pub sender_name: String,
    pub color: [u8; 3],
    pub text: String,
    pub anchor: Option<Anchor>,
    pub comp_ae_id: Option<i32>,
    pub comp_path: Option<PrimPath>,
    pub created_ms: i64,
    pub duration_ms: u32,
    pub lane: usize,
}

/// One floating-heart particle rendered over the viewer for local or remote likes.
#[derive(Clone, Debug, PartialEq)]
pub struct FloatingHeart {
    pub id: String,
    pub sender_name: String,
    pub color: [u8; 3],
    pub seed: u64,
    pub created_ms: i64,
    pub duration_ms: u32,
    pub combo: u32,
}

/// One ephemeral chat message in the comms feed.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatMessage {
    pub id: String,
    pub client_id: String,
    pub author_name: String,
    pub color: [u8; 3],
    pub text: String,
    pub anchor: Option<Anchor>,
    pub ts_ms: i64,
    pub is_local: bool,
}

/// Active ready check session and collected votes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveReadyCheck {
    pub check_id: String,
    pub starter_client_id: String,
    pub starter_name: String,
    pub prompt: String,
    pub ts_ms: i64,
    pub expires_ms: i64,
    pub votes: BTreeMap<String, ReadyVote>,
}

impl ActiveReadyCheck {
    /// Count peers who voted [`ReadyVoteState::Ready`].
    pub fn ready_count(&self) -> usize {
        self.votes
            .values()
            .filter(|v| v.state == ReadyVoteState::Ready)
            .count()
    }

    /// Count peers who voted [`ReadyVoteState::NotReady`].
    pub fn not_ready_count(&self) -> usize {
        self.votes
            .values()
            .filter(|v| v.state == ReadyVoteState::NotReady)
            .count()
    }
}

/// Active summon calling teammates to an anchor.
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveSummon {
    pub id: String,
    pub client_id: String,
    pub author_name: String,
    pub color: [u8; 3],
    pub message: String,
    pub anchor: Anchor,
    pub ts_ms: i64,
    pub expires_ms: i64,
}

/// Highest-priority dismissible banner displayed under the viewer bar.
#[derive(Clone, Debug, PartialEq)]
pub enum PriorityBanner {
    Summon {
        dismiss_key: String,
        summon: ActiveSummon,
    },
    ReadyCheck {
        dismiss_key: String,
        check: ActiveReadyCheck,
    },
    MissingPlugins {
        dismiss_key: String,
        count: usize,
        first_anchor: Anchor,
        names: Vec<String>,
    },
    CompCaution {
        dismiss_key: String,
        peer_name: String,
        status: StatusSlot,
    },
}

/// Lifecycle state of an ephemeral support request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SupportTicketState {
    Open,
    Claimed { by_id: String, by_name: String },
}

/// Aggregated ephemeral support request visible to the team.
#[derive(Clone, Debug, PartialEq)]
pub struct SupportTicket {
    pub ticket_id: String,
    pub requester_id: String,
    pub requester_name: String,
    pub requester_color: [u8; 3],
    pub message: String,
    pub anchor: Anchor,
    pub created_local_ms: i64,
    pub state: SupportTicketState,
}

/// Actionable reminder produced when a non-archived record `@`-mentions the local user.
#[derive(Clone, Debug, PartialEq)]
pub struct MentionReminder {
    pub key: String,
    pub record_id: String,
    pub record_kind: String,
    pub record_number: u32,
    pub record_round: u32,
    pub title: String,
    pub snippet: String,
    pub by_name: String,
    pub ts_ms: i64,
    pub anchor: Option<Anchor>,
    pub unread: bool,
}

/// Newly ingested remote events returned by [`crate::state::RaidState::ingest_peers`].
#[derive(Clone, Debug, PartialEq)]
pub enum IncomingNotification {
    Ping(ActivePing),
    Chat(ChatMessage),
    ReadyCheck(ActiveReadyCheck),
    Summon(ActiveSummon),
    SupportOpened {
        ticket_id: String,
        requester_name: String,
        message: String,
        anchor: Anchor,
    },
    Mentioned {
        record_id: String,
        by_name: String,
        title: String,
        anchor: Option<Anchor>,
    },
    MissingPluginAlert {
        client_id: String,
        author_name: String,
        match_name: String,
        display_name: String,
        anchor: Option<Anchor>,
    },
    Like {
        sender_name: String,
        count: u32,
    },
}
