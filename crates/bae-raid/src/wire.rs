//! Versioned ephemeral wire protocol stored in `PresenceState.extra["raid"]`.

use bae_model::PrimPath;
use serde::{Deserialize, Serialize};

use crate::anchor::Anchor;

/// Key in `PresenceState.extra` carrying [`RaidWireV1`].
pub const RAID_EXTRA_KEY: &str = "raid";
/// Current wire format version.
pub const WIRE_VERSION: u8 = 1;
/// Maximum number of recent events retained inside one peer's wire ring buffer.
pub const MAX_WIRE_EVENTS: usize = 16;

/// Open event discriminator for viewer/timeline tactical pings.
pub const EVENT_PING: &str = "ping";
/// Open event discriminator for ephemeral comms chat messages.
pub const EVENT_CHAT: &str = "chat";
/// Chat scope for room-wide floating danmaku and the comms feed.
pub const CHAT_SCOPE_GLOBAL: &str = "global";
/// Chat scope for per-composition live-stream bubbles.
pub const CHAT_SCOPE_COMP: &str = "comp";
/// Open event discriminator for starting a ready check.
pub const EVENT_READY_CHECK: &str = "ready_check";
/// Open event discriminator for summoning teammates to an anchor.
pub const EVENT_SUMMON: &str = "summon";
/// Open event discriminator announcing an effect/plugin just used.
pub const EVENT_PLUGIN_USED: &str = "plugin_used";
/// Open event discriminator for batched live-room like bursts.
pub const EVENT_LIKE: &str = "like";

/// Automatically detected user activity category (lower intent than manual statuses).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoActivityKind {
    Afk,
    Rendering,
    Playing,
    KeyingMask,
    TextShape,
    Adjusting,
}

impl AutoActivityKind {
    /// Wire tag string representing this auto-detected activity.
    pub fn tag(self) -> &'static str {
        match self {
            AutoActivityKind::Afk => "auto_afk",
            AutoActivityKind::Rendering => "auto_rendering",
            AutoActivityKind::Playing => "auto_playing",
            AutoActivityKind::KeyingMask => "auto_keying",
            AutoActivityKind::TextShape => "auto_text",
            AutoActivityKind::Adjusting => "auto_adjusting",
        }
    }
}

/// Active ephemeral support request broadcast by the requester on `RaidWireV1`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActiveSupportWire {
    pub ticket_id: String,
    pub message: String,
    pub anchor: Anchor,
    pub created_ms: i64,
}

/// Action kind targeting an active support ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportActionKind {
    Claim,
    Complete,
}

/// Claim or completion action emitted on [`RaidWireV1::support_actions`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupportActionWire {
    pub ticket_id: String,
    pub kind: SupportActionKind,
    pub actor_name: String,
    pub ts_ms: i64,
}

/// Payload schema carried inside [`EVENT_PING`] envelopes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PingPayload {
    #[serde(default)]
    pub slice_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_name: Option<String>,
}

/// Payload schema carried inside [`EVENT_CHAT`] envelopes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatPayload {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg_id: Option<String>,
    #[serde(default)]
    pub clickable_anchor: bool,
}

/// Payload schema carried inside [`EVENT_LIKE`] envelopes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LikePayload {
    pub count: u32,
    #[serde(default)]
    pub comp_ae_id: Option<i32>,
    #[serde(default)]
    pub comp_path: Option<PrimPath>,
}

/// A peer's live work-status pill ("polishing", "rendering", or auto-detected activity).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusSlot {
    pub tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy_comp_ae_id: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy_comp_path: Option<String>,
    #[serde(default)]
    pub caution: bool,
    /// True for auto-detected activity; false for explicit manual strong-intent status.
    #[serde(default)]
    pub auto: bool,
    pub updated_ms: i64,
}

/// Binary vote state for a ready check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadyVoteState {
    Ready,
    NotReady,
}

/// One peer's vote on an active ready check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadyVote {
    pub check_id: String,
    pub state: ReadyVoteState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub updated_ms: i64,
}

/// Logical plugin ecosystem kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    Bae,
    Aex,
    Cep,
}

impl PluginKind {
    fn hash_tag(self) -> u8 {
        match self {
            PluginKind::Bae => 1,
            PluginKind::Aex => 2,
            PluginKind::Cep => 3,
        }
    }
}

/// Public plugin identity shared with collaborators. Never holds local paths.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PluginEntry {
    pub id: String,
    pub name: String,
    pub kind: PluginKind,
    pub version: String,
}

/// Deterministic plugin list snapshot with a stable cross-platform 64-bit hash.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginInventory {
    pub hash: u64,
    #[serde(default)]
    pub plugins: Vec<PluginEntry>,
}

impl PluginInventory {
    /// Build a canonical, sorted, deduplicated inventory with a deterministic FNV-1a hash.
    pub fn new(mut plugins: Vec<PluginEntry>) -> Self {
        plugins.sort_by(|a, b| {
            (&a.id, a.kind, &a.version, &a.name).cmp(&(&b.id, b.kind, &b.version, &b.name))
        });
        plugins.dedup();
        let hash = fnv1a_plugins(&plugins);
        Self { hash, plugins }
    }
}

/// Compute a deterministic, order-independent 64-bit FNV-1a hash of a [`PluginInventory`].
///
/// Deduplicates and sorts entries before hashing so manually constructed
/// inventories produce the same hash as [`PluginInventory::new`].
pub fn plugin_inventory_hash(inv: &PluginInventory) -> u64 {
    let mut entries: Vec<&PluginEntry> = inv.plugins.iter().collect();
    entries.sort_by(|a, b| {
        (&a.id, a.kind, &a.version, &a.name).cmp(&(&b.id, b.kind, &b.version, &b.name))
    });
    entries.dedup();
    fnv1a_plugin_refs(&entries)
}

fn fnv1a_plugins(plugins: &[PluginEntry]) -> u64 {
    let refs: Vec<&PluginEntry> = plugins.iter().collect();
    fnv1a_plugin_refs(&refs)
}

fn fnv1a_plugin_refs(plugins: &[&PluginEntry]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let feed = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    for p in plugins {
        feed(&mut hash, &[p.kind.hash_tag()]);
        for field in [&p.id, &p.name, &p.version] {
            feed(&mut hash, &(field.len() as u64).to_le_bytes());
            feed(&mut hash, field.as_bytes());
        }
    }
    hash
}

/// One ephemeral event inside [`RaidWireV1::events`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub seq: u64,
    pub ts_ms: i64,
    pub ttl_ms: u32,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<Anchor>,
    #[serde(default)]
    pub payload: serde_json::Value,
}

impl EventEnvelope {
    /// Elapsed age in milliseconds relative to `ref_now_ms` (clamped to `>= 0`).
    pub fn age_ms(&self, ref_now_ms: i64) -> i64 {
        ref_now_ms.saturating_sub(self.ts_ms).max(0)
    }

    /// Whether this event's TTL has elapsed at `now_ms`.
    pub fn is_expired(&self, now_ms: i64) -> bool {
        now_ms >= self.ts_ms.saturating_add(i64::from(self.ttl_ms))
    }
}

/// Versioned payload embedded under `PresenceState.extra["raid"]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RaidWireV1 {
    pub v: u8,
    /// Random non-zero nonce rotated on every launch and project reset so
    /// persistent `ClientId` restarts reset receiver sequence windows cleanly.
    #[serde(default)]
    pub session_id: u64,
    /// Sender wall-clock timestamp (ms) when this wire snapshot was encoded,
    /// used to compute event ages in the sender's clock domain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_ms: Option<i64>,
    /// Deterministic hash of the sender's plugin inventory so steady-state
    /// ticks can omit `plugins` while receivers keep their cached inventory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_hash: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<StatusSlot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_vote: Option<ReadyVote>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugins: Option<PluginInventory>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<EventEnvelope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_support: Option<ActiveSupportWire>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub support_actions: Vec<SupportActionWire>,
}

impl Default for RaidWireV1 {
    fn default() -> Self {
        Self {
            v: WIRE_VERSION,
            session_id: 0,
            sent_ms: None,
            plugin_hash: None,
            status: None,
            ready_vote: None,
            plugins: None,
            events: Vec::new(),
            active_support: None,
            support_actions: Vec::new(),
        }
    }
}

impl RaidWireV1 {
    /// Encode this wire payload as JSON for `PresenceState.extra`.
    pub fn encode_to_value(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }

    /// Decode `extra["raid"]`, returning `None` if absent, malformed, or an unknown version.
    pub fn decode_from_extra(extra: &serde_json::Map<String, serde_json::Value>) -> Option<Self> {
        let value = extra.get(RAID_EXTRA_KEY)?;
        let decoded: Self = serde_json::from_value(value.clone()).ok()?;
        (decoded.v == WIRE_VERSION).then_some(decoded)
    }

    /// Push an event into the bounded ring buffer, dropping oldest entries past [`MAX_WIRE_EVENTS`].
    pub fn push_event(&mut self, event: EventEnvelope) {
        self.events.push(event);
        if self.events.len() > MAX_WIRE_EVENTS {
            let excess = self.events.len() - MAX_WIRE_EVENTS;
            self.events.drain(..excess);
        }
    }

    /// Drop events whose TTL has elapsed at `now_ms`.
    pub fn prune_expired(&mut self, now_ms: i64) {
        self.events.retain(|e| !e.is_expired(now_ms));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_roundtrip_unknown_version_and_ring_cap() {
        let mut wire = RaidWireV1 {
            status: Some(StatusSlot {
                tag: "polishing".into(),
                note: Some("hands off".into()),
                busy_comp_ae_id: Some(7),
                busy_comp_path: Some("/comps/main".into()),
                caution: true,
                auto: false,
                updated_ms: 1_000,
            }),
            ready_vote: Some(ReadyVote {
                check_id: "rc-1".into(),
                state: ReadyVoteState::Ready,
                reason: None,
                updated_ms: 1_050,
            }),
            plugins: Some(PluginInventory::new(vec![PluginEntry {
                id: "com.example.glow".into(),
                name: "Glow".into(),
                kind: PluginKind::Bae,
                version: "1.2.0".into(),
            }])),
            ..RaidWireV1::default()
        };

        for seq in 1..=(MAX_WIRE_EVENTS as u64 + 5) {
            wire.push_event(EventEnvelope {
                seq,
                ts_ms: 1_000 + seq as i64 * 100,
                ttl_ms: 1_000,
                kind: EVENT_PING.into(),
                anchor: Some(Anchor {
                    comp_ae_id: Some(7),
                    comp_path: PrimPath::new("/comps/main").unwrap(),
                    layer_ae_id: None,
                    layer_path: None,
                    property: None,
                    time_flicks: None,
                    viewport_pos: Some([100.0, 200.0]),
                    zoom: None,
                    follow_peer: None,
                }),
                payload: serde_json::json!({ "seq": seq }),
            });
        }
        assert_eq!(wire.events.len(), MAX_WIRE_EVENTS);
        assert_eq!(wire.events.first().unwrap().seq, 6);
        assert_eq!(wire.events.last().unwrap().seq, 21);

        let mut extra = serde_json::Map::new();
        extra.insert(RAID_EXTRA_KEY.into(), wire.encode_to_value());
        let decoded = RaidWireV1::decode_from_extra(&extra).expect("valid v1");
        assert_eq!(decoded, wire);

        // Unknown future version is safely ignored.
        extra.insert(RAID_EXTRA_KEY.into(), serde_json::json!({ "v": 99 }));
        assert_eq!(RaidWireV1::decode_from_extra(&extra), None);

        // Expired events are pruned.
        wire.prune_expired(3_000);
        assert!(wire.events.iter().all(|e| !e.is_expired(3_000)));
        assert!(wire.events.len() < MAX_WIRE_EVENTS);
    }

    #[test]
    fn plugin_inventory_hash_is_order_independent_and_dedups() {
        let a = PluginEntry {
            id: "a.plugin".into(),
            name: "Alpha".into(),
            kind: PluginKind::Aex,
            version: "2.0".into(),
        };
        let b = PluginEntry {
            id: "b.plugin".into(),
            name: "Beta".into(),
            kind: PluginKind::Cep,
            version: "1.0".into(),
        };
        let inv1 = PluginInventory::new(vec![b.clone(), a.clone(), b.clone()]);
        let inv2 = PluginInventory::new(vec![a.clone(), b.clone()]);
        let manual = PluginInventory {
            hash: 0,
            plugins: vec![b, a],
        };
        assert_eq!(inv1, inv2);
        assert_eq!(inv1.plugins.len(), 2);
        assert_ne!(inv1.hash, 0);
        assert_eq!(plugin_inventory_hash(&inv1), inv1.hash);
        assert_eq!(plugin_inventory_hash(&manual), inv1.hash);

        // Legacy v1 JSON missing session_id, sent_ms, and plugin_hash decodes cleanly.
        let legacy_wire: RaidWireV1 =
            serde_json::from_value(serde_json::json!({ "v": 1 })).expect("legacy wire");
        assert_eq!(legacy_wire.session_id, 0);
        assert_eq!(legacy_wire.sent_ms, None);
        assert_eq!(legacy_wire.plugin_hash, None);
    }

    #[test]
    fn auto_activity_tags_legacy_status_and_chat_scope_compat() {
        assert_eq!(AutoActivityKind::Afk.tag(), "auto_afk");
        assert_eq!(AutoActivityKind::Rendering.tag(), "auto_rendering");
        assert_eq!(AutoActivityKind::Playing.tag(), "auto_playing");
        assert_eq!(AutoActivityKind::KeyingMask.tag(), "auto_keying");
        assert_eq!(AutoActivityKind::TextShape.tag(), "auto_text");
        assert_eq!(AutoActivityKind::Adjusting.tag(), "auto_adjusting");

        let serialized_kind = serde_json::to_value(AutoActivityKind::Adjusting).unwrap();
        assert_eq!(serialized_kind, serde_json::json!("adjusting"));

        // Legacy StatusSlot without `auto` defaults to manual (`auto: false`).
        let legacy: StatusSlot = serde_json::from_value(serde_json::json!({
            "tag": "polishing",
            "caution": true,
            "updated_ms": 42
        }))
        .expect("legacy status slot");
        assert!(!legacy.auto);
        assert!(legacy.caution);

        let auto_slot = StatusSlot {
            tag: AutoActivityKind::Adjusting.tag().into(),
            note: None,
            busy_comp_ae_id: Some(3),
            busy_comp_path: None,
            caution: false,
            auto: true,
            updated_ms: 99,
        };
        let encoded = serde_json::to_value(&auto_slot).unwrap();
        let decoded: StatusSlot = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, auto_slot);
        assert!(decoded.auto);

        let global_payload = ChatPayload {
            text: "hi".into(),
            scope: Some(CHAT_SCOPE_GLOBAL.into()),
            msg_id: None,
            clickable_anchor: false,
        };
        let decoded_global: ChatPayload =
            serde_json::from_value(serde_json::to_value(&global_payload).unwrap()).unwrap();
        assert_eq!(decoded_global.scope.as_deref(), Some(CHAT_SCOPE_GLOBAL));
        assert!(!decoded_global.clickable_anchor);

        let legacy_chat: ChatPayload =
            serde_json::from_value(serde_json::json!({ "text": "legacy" })).unwrap();
        assert_eq!(legacy_chat.scope, None);
        assert_eq!(legacy_chat.msg_id, None);
        assert!(!legacy_chat.clickable_anchor);
    }

    #[test]
    fn like_payload_roundtrip_and_defaults() {
        let minimal: LikePayload =
            serde_json::from_value(serde_json::json!({ "count": 3 })).expect("minimal like");
        assert_eq!(minimal.count, 3);
        assert_eq!(minimal.comp_ae_id, None);
        assert_eq!(minimal.comp_path, None);

        let full = LikePayload {
            count: 7,
            comp_ae_id: Some(12),
            comp_path: Some(PrimPath::new("/comps/main").unwrap()),
        };
        let encoded = serde_json::to_value(&full).unwrap();
        let decoded: LikePayload = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, full);
        assert_eq!(EVENT_LIKE, "like");
    }

    #[test]
    fn support_wire_roundtrip_and_legacy_defaults() {
        let legacy: RaidWireV1 =
            serde_json::from_value(serde_json::json!({ "v": 1 })).expect("legacy wire");
        assert_eq!(legacy.active_support, None);
        assert!(legacy.support_actions.is_empty());

        let wire = RaidWireV1 {
            active_support: Some(ActiveSupportWire {
                ticket_id: "t-1".into(),
                message: "Check matte".into(),
                anchor: Anchor {
                    comp_ae_id: Some(5),
                    comp_path: PrimPath::new("/comps/main").unwrap(),
                    layer_ae_id: None,
                    layer_path: None,
                    property: None,
                    time_flicks: Some(120),
                    viewport_pos: Some([50.0, 60.0]),
                    zoom: None,
                    follow_peer: None,
                },
                created_ms: 500,
            }),
            support_actions: vec![
                SupportActionWire {
                    ticket_id: "t-1".into(),
                    kind: SupportActionKind::Claim,
                    actor_name: "Bob".into(),
                    ts_ms: 600,
                },
                SupportActionWire {
                    ticket_id: "t-1".into(),
                    kind: SupportActionKind::Complete,
                    actor_name: "Bob".into(),
                    ts_ms: 700,
                },
            ],
            ..RaidWireV1::default()
        };
        let mut extra = serde_json::Map::new();
        extra.insert(RAID_EXTRA_KEY.into(), wire.encode_to_value());
        let decoded = RaidWireV1::decode_from_extra(&extra).expect("decoded wire");
        assert_eq!(decoded, wire);
    }
}
