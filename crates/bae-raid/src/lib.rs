//! Core, GPU/UI/window/sync-free collaboration primitives for BAE Raid.
//!
//! - [`anchor`]: rename-resilient deep-link anchors (`ae_id` first, `PrimPath` fallback).
//! - [`wire`]: versioned `PresenceState.extra["raid"]` ephemeral event bus.
//! - [`records`]: non-undoable persistent records in `history.loro` (`"raid_records"`).
//! - [`plugins`]: advisory missing-plugin checkup across stage effects and peers.
//! - [`prefs`]: machine-local hot-reloaded `raid-prefs.json` configuration.
//! - [`state`]: client-side aggregator for peers, pings, chat, ready checks, summons, and banners.

pub mod anchor;
pub mod plugins;
pub mod prefs;
pub mod records;
pub mod state;
pub mod wire;

pub use anchor::{Anchor, ResolvedAnchor, ViewportJump};
pub use plugins::{
    MissingPluginReport, PeerOnlyPlugin, RequiredMissingPlugin, StageEffectUse,
    build_missing_report, detect_newly_missing_effects, is_effect_known, scan_stage_effects,
};
pub use prefs::{
    ChatHotkey, MAX_RADIAL_SLICES, PingTrigger, QuickMacro, RAID_PREFS_ENV, RaidPrefs, WheelSlice,
    current_raid_prefs, save_raid_prefs, use_raid_prefs,
};
pub use records::{
    ASSIGNMENT_KEY_PREFIX, AnnotatedCompSummary, COMP_CHAT_MSG_PREFIX, CompChatMessage,
    EXTRA_ASSIGNMENT_CLIENT_ID, EXTRA_ASSIGNMENT_MEMBER_NAME, EXTRA_COMP_CHAT_MESSAGES,
    EXTRA_DOWNLOAD_URL, EXTRA_MENTIONS, EXTRA_PIN_NUMBER, EXTRA_PLUGIN_ID, EXTRA_PROJECT_STAGE,
    EXTRA_RECOMMENDED_VERSION, EXTRA_REGION_POINTS, EXTRA_REGION_RECT, EXTRA_ROUND,
    EXTRA_ROUND_ARCHIVED, EXTRA_ROUND_ARCHIVED_AT, EXTRA_ROUND_ARCHIVED_BY, EXTRA_STAGE_HISTORY,
    EXTRA_STATUS_HISTORY, MAX_ACTIVE_RECORDS, MAX_COMP_CHAT_MESSAGES, MAX_MENTIONS,
    MAX_RECORD_BYTES, MAX_REGION_POINTS, MAX_REPLIES, MAX_STATUS_HISTORY, MemberAssignment,
    PROJECT_STAGE_RECORD_ID, ProjectStage, ProjectStageChange, ProjectStageInfo, RAID_RECORDS_MAP,
    RECORD_ASSIGNMENT, RECORD_COMP_CHAT, RECORD_COMP_CHAT_MSG, RECORD_PIN, RECORD_PLUGIN_HINT,
    RECORD_PROJECT_STAGE, RECORD_QUEST, RECORD_REGION, RECORD_ROUND, RECORD_VERSION, RaidRecord,
    RecordError, RecordMention, RecordState, Reply, ReviewRoundInfo, StatusChange,
    archive_resolved_in_map, archive_resolved_in_map_by, comp_chat_msg_key, comp_scope_key,
    hash_entries, parse_entries, upsert_batch_in_map, upsert_comp_chat_message_in_map,
    upsert_in_map,
};
pub use state::{
    ActivePing, ActiveReadyCheck, ActiveSummon, CHAT_TTL_MS, COMP_DANMAKU_MS, ChatMessage,
    DanmakuChannel, DanmakuItem, FloatingHeart, GLOBAL_DANMAKU_LANES, GLOBAL_DANMAKU_MS,
    HEART_VISUAL_MS, IncomingNotification, LIKE_TTL_MS, LOCAL_CLIENT_ID, MAX_CHAT_MESSAGES,
    MAX_DANMAKU_ITEMS, MentionReminder, PING_TTL_MS, PLUGIN_USED_TTL_MS, PeerRaidSnapshot,
    PriorityBanner, READY_CHECK_TTL_MS, RaidConnectionState, RaidState, RemotePeerInput,
    SUMMON_TTL_MS, SUPPORT_COMPLETE_RETAIN_MS, SupportTicket, SupportTicketState, comp_matches,
};
pub use wire::{
    ActiveSupportWire, AutoActivityKind, CHAT_SCOPE_COMP, CHAT_SCOPE_GLOBAL, ChatPayload,
    EVENT_CHAT, EVENT_LIKE, EVENT_PING, EVENT_PLUGIN_USED, EVENT_READY_CHECK, EVENT_SUMMON,
    EventEnvelope, LikePayload, MAX_WIRE_EVENTS, PingPayload, PluginEntry, PluginInventory,
    PluginKind, RAID_EXTRA_KEY, RaidWireV1, ReadyVote, ReadyVoteState, StatusSlot,
    SupportActionKind, SupportActionWire, WIRE_VERSION, plugin_inventory_hash,
};
