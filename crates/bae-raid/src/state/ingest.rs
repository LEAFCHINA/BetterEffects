//! Remote peer ingestion: session-aware seq dedup, clock-skew-safe TTL, and plugin cache.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use crate::wire::{
    ActiveSupportWire, CHAT_SCOPE_COMP, ChatPayload, EVENT_CHAT, EVENT_LIKE, EVENT_PING,
    EVENT_PLUGIN_USED, EVENT_READY_CHECK, EVENT_SUMMON, EventEnvelope, LikePayload, PingPayload,
    PluginInventory, RaidWireV1, SupportActionKind, SupportActionWire, plugin_inventory_hash,
};

use super::RaidState;
use super::likes::mix_heart_seed;
use super::types::{
    ActivePing, ActiveReadyCheck, ActiveSummon, COMP_DANMAKU_MS, ChatMessage, DanmakuChannel,
    DanmakuItem, FloatingHeart, GLOBAL_DANMAKU_MS, HEART_VISUAL_MS, IncomingNotification,
    MAX_SEEN_PEERS, MAX_SEEN_SEQS_PER_PEER, MAX_SUPPORT_TRACKED, MentionReminder, PeerRaidSnapshot,
    RemotePeerInput, SUPPORT_COMPLETE_RETAIN_MS, SupportTicket, SupportTicketState,
};

#[derive(Default)]
pub(super) struct SeenSeqWindow {
    session_id: u64,
    high_water: u64,
    set: HashSet<u64>,
    order: VecDeque<u64>,
    last_seen_ms: i64,
}

impl SeenSeqWindow {
    fn sync_session(&mut self, session_id: u64, now_ms: i64) {
        self.last_seen_ms = now_ms;
        if session_id != 0 && session_id != self.session_id {
            self.session_id = session_id;
            self.high_water = 0;
            self.set.clear();
            self.order.clear();
        }
    }

    fn mark_if_new(&mut self, seq: u64) -> bool {
        if self.set.contains(&seq) {
            return false;
        }
        if self.order.len() >= MAX_SEEN_SEQS_PER_PEER && seq <= self.high_water {
            let floor = self
                .high_water
                .saturating_sub(MAX_SEEN_SEQS_PER_PEER as u64);
            if seq <= floor {
                return false;
            }
        }
        if seq > self.high_water {
            self.high_water = seq;
        }
        self.set.insert(seq);
        self.order.push_back(seq);
        while self.order.len() > MAX_SEEN_SEQS_PER_PEER {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        true
    }
}

/// Compute elapsed event age in the sender's clock domain when `sent_ms` is present,
/// falling back to the receiver's `now_ms` for legacy peers.
fn event_age_ms(wire: &RaidWireV1, env: &EventEnvelope, now_ms: i64) -> i64 {
    let ref_ms = wire.sent_ms.unwrap_or(now_ms);
    env.age_ms(ref_ms)
}

impl RaidState {
    /// Replace remote peer snapshots and ingest new, non-expired wire events.
    ///
    /// Deduplication tracks `(client_id, seq)` scoped by `wire.session_id` so a
    /// peer restarting with a persistent `ClientId` resets cleanly. When
    /// `wire.sent_ms` is present, event ages are evaluated in the sender's clock
    /// domain and re-anchored to `now_ms` to tolerate cross-machine clock skew.
    /// When `wire.plugins` is omitted, matching `wire.plugin_hash` reuses the
    /// cached inventory for that peer.
    pub fn ingest_peers(
        &mut self,
        peers: &[RemotePeerInput<'_>],
        now_ms: i64,
    ) -> Vec<IncomingNotification> {
        let mut notifications = Vec::new();
        let mut next_peers = BTreeMap::new();
        let mut next_active_supports = BTreeMap::new();
        let mut next_support_actions = BTreeMap::new();
        let mut peer_sent_ms = HashMap::new();
        let active_ids: HashSet<&str> = peers.iter().map(|p| p.client_id).collect();

        for peer in peers {
            let wire = peer.wire.as_ref();
            let plugins = self.resolve_peer_plugins(peer.client_id, wire);
            next_peers.insert(
                peer.client_id.to_owned(),
                PeerRaidSnapshot {
                    client_id: peer.client_id.to_owned(),
                    name: peer.name.to_owned(),
                    color: peer.color,
                    status: wire.and_then(|w| w.status.clone()),
                    ready_vote: wire.and_then(|w| w.ready_vote.clone()),
                    plugins,
                },
            );

            let Some(wire) = wire else {
                continue;
            };
            if let Some(sent_ms) = wire.sent_ms {
                peer_sent_ms.insert(peer.client_id.to_owned(), sent_ms);
            }
            if let Some(support) = &wire.active_support {
                next_active_supports.insert(peer.client_id.to_owned(), support.clone());
            }
            if !wire.support_actions.is_empty() {
                next_support_actions
                    .insert(peer.client_id.to_owned(), wire.support_actions.clone());
            }
            self.ensure_seen_window(peer.client_id, wire.session_id, now_ms, &active_ids);

            for env in &wire.events {
                let is_new = self
                    .seen_events
                    .get_mut(peer.client_id)
                    .is_some_and(|w| w.mark_if_new(env.seq));
                let age_ms = event_age_ms(wire, env, now_ms);
                let ttl_ms = i64::from(env.ttl_ms);
                if !is_new || age_ms >= ttl_ms {
                    continue;
                }
                let created_ms = now_ms.saturating_sub(age_ms);
                let expires_ms = now_ms.saturating_add(ttl_ms.saturating_sub(age_ms));
                if let Some(notif) =
                    self.apply_remote_event(peer, env, created_ms, expires_ms, now_ms)
                {
                    notifications.push(notif);
                }
            }

            if let (Some(check), Some(vote)) = (&mut self.active_ready_check, &wire.ready_vote)
                && vote.check_id == check.check_id
            {
                check.votes.insert(peer.client_id.to_owned(), vote.clone());
            }
        }

        self.trim_peer_plugin_cache(&active_ids);
        self.peers = next_peers;
        self.peer_active_supports = next_active_supports;
        self.peer_support_actions = next_support_actions;
        let support_notifs = self.recompute_support_tickets(now_ms, &peer_sent_ms);
        notifications.extend(support_notifs);
        notifications
    }

    pub(super) fn record_support_first_seen(&mut self, ticket_id: &str, local_ms: i64) {
        if self.support_first_seen.contains_key(ticket_id) {
            return;
        }
        self.support_first_seen
            .insert(ticket_id.to_owned(), local_ms);
        self.support_first_seen_order
            .push_back(ticket_id.to_owned());
        while self.support_first_seen_order.len() > MAX_SUPPORT_TRACKED {
            if let Some(old) = self.support_first_seen_order.pop_front() {
                self.support_first_seen.remove(&old);
            }
        }
    }

    fn mark_support_seen(&mut self, ticket_id: &str) -> bool {
        if !self.seen_support_ids.insert(ticket_id.to_owned()) {
            return false;
        }
        self.seen_support_order.push_back(ticket_id.to_owned());
        while self.seen_support_order.len() > MAX_SUPPORT_TRACKED {
            if let Some(old) = self.seen_support_order.pop_front() {
                self.seen_support_ids.remove(&old);
            }
        }
        true
    }

    pub(super) fn recompute_support_tickets(
        &mut self,
        now_ms: i64,
        peer_sent_ms: &HashMap<String, i64>,
    ) -> Vec<IncomingNotification> {
        let mut completed_ids: HashSet<String> = HashSet::new();
        let mut earliest_claim: HashMap<String, (i64, String, String)> = HashMap::new();

        let record_action =
            |actor_id: &str,
             action: &SupportActionWire,
             completed: &mut HashSet<String>,
             claims: &mut HashMap<String, (i64, String, String)>| {
                match action.kind {
                    SupportActionKind::Complete => {
                        completed.insert(action.ticket_id.clone());
                    }
                    SupportActionKind::Claim => {
                        let candidate =
                            (action.ts_ms, actor_id.to_owned(), action.actor_name.clone());
                        let replace =
                            claims
                                .get(&action.ticket_id)
                                .is_none_or(|(prev_ts, prev_id, _)| {
                                    (candidate.0, candidate.1.as_str())
                                        < (*prev_ts, prev_id.as_str())
                                });
                        if replace {
                            claims.insert(action.ticket_id.clone(), candidate);
                        }
                    }
                }
            };

        for action in &self.local_wire.support_actions {
            record_action(
                &self.local_client_id,
                action,
                &mut completed_ids,
                &mut earliest_claim,
            );
        }
        for (peer_id, actions) in &self.peer_support_actions {
            for action in actions {
                record_action(peer_id, action, &mut completed_ids, &mut earliest_claim);
            }
        }

        let mut active_ids: HashSet<String> = HashSet::new();
        struct RawTicket {
            requester_id: String,
            requester_name: String,
            requester_color: [u8; 3],
            wire: ActiveSupportWire,
            sent_ms: Option<i64>,
            is_remote: bool,
        }
        let mut raw_by_id: BTreeMap<String, RawTicket> = BTreeMap::new();

        if let Some(local_sup) = &self.local_wire.active_support {
            active_ids.insert(local_sup.ticket_id.clone());
            raw_by_id.insert(
                local_sup.ticket_id.clone(),
                RawTicket {
                    requester_id: self.local_client_id.clone(),
                    requester_name: self.local_name.clone(),
                    requester_color: self.local_color,
                    wire: local_sup.clone(),
                    sent_ms: None,
                    is_remote: false,
                },
            );
        }
        for (peer_id, peer_sup) in &self.peer_active_supports {
            active_ids.insert(peer_sup.ticket_id.clone());
            let (name, color) = self
                .peers
                .get(peer_id)
                .map(|p| (p.name.clone(), p.color))
                .unwrap_or_else(|| (peer_id.clone(), [240, 120, 96]));
            raw_by_id
                .entry(peer_sup.ticket_id.clone())
                .or_insert(RawTicket {
                    requester_id: peer_id.clone(),
                    requester_name: name,
                    requester_color: color,
                    wire: peer_sup.clone(),
                    sent_ms: peer_sent_ms.get(peer_id).copied(),
                    is_remote: true,
                });
        }

        if let Some(local_sup) = &self.local_wire.active_support
            && completed_ids.contains(&local_sup.ticket_id)
        {
            self.local_wire.active_support = None;
            if self.local_wire.events.is_empty() {
                self.local_wire.sent_ms = None;
            }
        }

        let mut next_tickets = Vec::new();
        let mut notifications = Vec::new();
        for (ticket_id, raw) in raw_by_id {
            if completed_ids.contains(&ticket_id) {
                continue;
            }
            let created_local_ms = if let Some(&cached) = self.support_first_seen.get(&ticket_id) {
                cached
            } else {
                let anchored = if raw.is_remote {
                    match raw.sent_ms {
                        Some(ref_ms) => {
                            let age_ms = ref_ms.saturating_sub(raw.wire.created_ms).max(0);
                            now_ms.saturating_sub(age_ms)
                        }
                        None => now_ms,
                    }
                } else {
                    raw.wire.created_ms
                };
                self.record_support_first_seen(&ticket_id, anchored);
                anchored
            };

            let state = match earliest_claim.get(&ticket_id) {
                Some((_, by_id, by_name)) => SupportTicketState::Claimed {
                    by_id: by_id.clone(),
                    by_name: by_name.clone(),
                },
                None => SupportTicketState::Open,
            };

            if raw.is_remote && self.mark_support_seen(&ticket_id) {
                notifications.push(IncomingNotification::SupportOpened {
                    ticket_id: ticket_id.clone(),
                    requester_name: raw.requester_name.clone(),
                    message: raw.wire.message.clone(),
                    anchor: raw.wire.anchor.clone(),
                });
            }

            next_tickets.push(SupportTicket {
                ticket_id,
                requester_id: raw.requester_id,
                requester_name: raw.requester_name,
                requester_color: raw.requester_color,
                message: raw.wire.message,
                anchor: raw.wire.anchor,
                created_local_ms,
                state,
            });
        }

        next_tickets.sort_by(|a, b| {
            (a.created_local_ms, a.ticket_id.as_str())
                .cmp(&(b.created_local_ms, b.ticket_id.as_str()))
        });
        self.support_tickets = next_tickets;
        self.prune_local_support_actions(&active_ids, &completed_ids, now_ms);
        notifications
    }

    pub(super) fn prune_support_actions_on_tick(&mut self, now_ms: i64) {
        let mut active_ids: HashSet<String> = HashSet::new();
        if let Some(local_sup) = &self.local_wire.active_support {
            active_ids.insert(local_sup.ticket_id.clone());
        }
        for peer_sup in self.peer_active_supports.values() {
            active_ids.insert(peer_sup.ticket_id.clone());
        }
        let mut completed_ids: HashSet<String> = HashSet::new();
        for action in &self.local_wire.support_actions {
            if action.kind == SupportActionKind::Complete {
                completed_ids.insert(action.ticket_id.clone());
            }
        }
        for actions in self.peer_support_actions.values() {
            for action in actions {
                if action.kind == SupportActionKind::Complete {
                    completed_ids.insert(action.ticket_id.clone());
                }
            }
        }
        self.prune_local_support_actions(&active_ids, &completed_ids, now_ms);
    }

    fn prune_local_support_actions(
        &mut self,
        active_ids: &HashSet<String>,
        completed_ids: &HashSet<String>,
        now_ms: i64,
    ) {
        self.local_wire.support_actions.retain(|a| match a.kind {
            SupportActionKind::Complete => {
                now_ms.saturating_sub(a.ts_ms).max(0) < SUPPORT_COMPLETE_RETAIN_MS
            }
            SupportActionKind::Claim => {
                active_ids.contains(&a.ticket_id) && !completed_ids.contains(&a.ticket_id)
            }
        });
    }

    fn ensure_seen_window(
        &mut self,
        client_id: &str,
        session_id: u64,
        now_ms: i64,
        active_ids: &HashSet<&str>,
    ) {
        if let Some(window) = self.seen_events.get_mut(client_id) {
            window.sync_session(session_id, now_ms);
            return;
        }
        if self.seen_events.len() >= MAX_SEEN_PEERS {
            let victim = self
                .seen_events
                .iter()
                .filter(|(k, _)| !active_ids.contains(k.as_str()))
                .min_by_key(|(_, w)| w.last_seen_ms)
                .map(|(k, _)| k.clone())
                .or_else(|| {
                    self.seen_events
                        .iter()
                        .min_by_key(|(_, w)| w.last_seen_ms)
                        .map(|(k, _)| k.clone())
                });
            if let Some(key) = victim {
                self.seen_events.remove(&key);
            }
        }
        let mut window = SeenSeqWindow::default();
        window.sync_session(session_id, now_ms);
        self.seen_events.insert(client_id.to_owned(), window);
    }

    fn resolve_peer_plugins(
        &mut self,
        client_id: &str,
        wire: Option<&RaidWireV1>,
    ) -> Option<PluginInventory> {
        let wire = wire?;
        if let Some(inv) = &wire.plugins {
            let hash = wire
                .plugin_hash
                .unwrap_or_else(|| plugin_inventory_hash(inv));
            self.peer_plugin_cache
                .retain(|(cid, h), _| cid != client_id || *h == hash);
            self.peer_plugin_cache
                .insert((client_id.to_owned(), hash), inv.clone());
            return Some(inv.clone());
        }
        let hash = wire.plugin_hash?;
        self.peer_plugin_cache
            .get(&(client_id.to_owned(), hash))
            .cloned()
    }

    fn trim_peer_plugin_cache(&mut self, active_ids: &HashSet<&str>) {
        if self.peer_plugin_cache.len() <= MAX_SEEN_PEERS {
            return;
        }
        let stale_keys: Vec<(String, u64)> = self
            .peer_plugin_cache
            .keys()
            .filter(|(cid, _)| !active_ids.contains(cid.as_str()))
            .cloned()
            .collect();
        for key in stale_keys {
            if self.peer_plugin_cache.len() <= MAX_SEEN_PEERS {
                break;
            }
            self.peer_plugin_cache.remove(&key);
        }
        while self.peer_plugin_cache.len() > MAX_SEEN_PEERS {
            let Some(key) = self.peer_plugin_cache.keys().next().cloned() else {
                break;
            };
            self.peer_plugin_cache.remove(&key);
        }
    }

    fn apply_remote_event(
        &mut self,
        peer: &RemotePeerInput<'_>,
        env: &EventEnvelope,
        created_ms: i64,
        expires_ms: i64,
        now_ms: i64,
    ) -> Option<IncomingNotification> {
        let id = format!("{}:{}", peer.client_id, env.seq);
        match env.kind.as_str() {
            EVENT_PING => {
                let anchor = env.anchor.clone()?;
                let payload: PingPayload = serde_json::from_value(env.payload.clone()).ok()?;
                let slice_id = if payload.slice_id.is_empty() {
                    "check".to_owned()
                } else {
                    payload.slice_id
                };
                let label = payload.label;
                let ping = ActivePing {
                    id: id.clone(),
                    client_id: peer.client_id.to_owned(),
                    author_name: peer.name.to_owned(),
                    color: peer.color,
                    slice_id,
                    label: label.clone(),
                    anchor: anchor.clone(),
                    ts_ms: created_ms,
                    expires_ms,
                };
                self.active_pings.push(ping.clone());
                self.unread_pings = self.unread_pings.saturating_add(1);
                let targets_local = payload.target_client_id.as_deref()
                    == Some(self.local_client_id.as_str())
                    || payload
                        .target_name
                        .as_deref()
                        .is_some_and(|n| n.eq_ignore_ascii_case(&self.local_name));
                if targets_local {
                    let key = format!("ping:{}:{}:{}", peer.client_id, env.seq, env.ts_ms);
                    self.push_ping_reminder(MentionReminder {
                        key,
                        record_id: id,
                        record_kind: "ping".into(),
                        record_number: 0,
                        record_round: 1,
                        title: label.clone(),
                        snippet: label.clone(),
                        by_name: peer.name.to_owned(),
                        ts_ms: created_ms,
                        anchor: Some(anchor.clone()),
                        unread: true,
                    });
                    Some(IncomingNotification::Mentioned {
                        record_id: format!("ping:{}:{}", peer.client_id, env.seq),
                        by_name: peer.name.to_owned(),
                        title: label,
                        anchor: Some(anchor),
                    })
                } else {
                    Some(IncomingNotification::Ping(ping))
                }
            }
            EVENT_CHAT => {
                let chat: ChatPayload = serde_json::from_value(env.payload.clone()).ok()?;
                let text = chat.text;
                let msg_id = chat
                    .msg_id
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| id.clone());
                if chat.scope.as_deref() == Some(CHAT_SCOPE_COMP) {
                    let comp_ae_id = env.anchor.as_ref().and_then(|a| a.comp_ae_id);
                    let comp_path = env.anchor.as_ref().map(|a| a.comp_path.clone());
                    let danmaku_anchor =
                        chat.clickable_anchor.then(|| env.anchor.clone()).flatten();
                    self.push_danmaku(DanmakuItem {
                        id: msg_id,
                        channel: DanmakuChannel::Comp,
                        sender_name: peer.name.to_owned(),
                        color: peer.color,
                        text,
                        anchor: danmaku_anchor,
                        comp_ae_id,
                        comp_path,
                        created_ms,
                        duration_ms: COMP_DANMAKU_MS,
                        lane: 0,
                    });
                    return None;
                }
                let lane = self.alloc_global_lane();
                self.push_danmaku(DanmakuItem {
                    id: msg_id,
                    channel: DanmakuChannel::Global,
                    sender_name: peer.name.to_owned(),
                    color: peer.color,
                    text: text.clone(),
                    anchor: env.anchor.clone(),
                    comp_ae_id: env.anchor.as_ref().and_then(|a| a.comp_ae_id),
                    comp_path: env.anchor.as_ref().map(|a| a.comp_path.clone()),
                    created_ms,
                    duration_ms: GLOBAL_DANMAKU_MS,
                    lane,
                });
                let msg = ChatMessage {
                    id,
                    client_id: peer.client_id.to_owned(),
                    author_name: peer.name.to_owned(),
                    color: peer.color,
                    text,
                    anchor: env.anchor.clone(),
                    ts_ms: created_ms,
                    is_local: false,
                };
                self.push_chat(msg.clone());
                self.unread_comms = self.unread_comms.saturating_add(1);
                Some(IncomingNotification::Chat(msg))
            }
            EVENT_READY_CHECK => {
                let check_id = env
                    .payload
                    .get("check_id")
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id.as_str())
                    .to_owned();
                let prompt = env
                    .payload
                    .get("prompt")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let check = ActiveReadyCheck {
                    check_id,
                    starter_client_id: peer.client_id.to_owned(),
                    starter_name: peer.name.to_owned(),
                    prompt,
                    ts_ms: created_ms,
                    expires_ms,
                    votes: BTreeMap::new(),
                };
                let should_replace = self
                    .active_ready_check
                    .as_ref()
                    .is_none_or(|cur| created_ms >= cur.ts_ms);
                if should_replace {
                    self.active_ready_check = Some(check.clone());
                }
                Some(IncomingNotification::ReadyCheck(check))
            }
            EVENT_SUMMON => {
                let anchor = env.anchor.clone()?;
                let message = env
                    .payload
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let summon = ActiveSummon {
                    id,
                    client_id: peer.client_id.to_owned(),
                    author_name: peer.name.to_owned(),
                    color: peer.color,
                    message,
                    anchor,
                    ts_ms: created_ms,
                    expires_ms,
                };
                let should_replace = self
                    .active_summon
                    .as_ref()
                    .is_none_or(|cur| created_ms >= cur.ts_ms);
                if should_replace {
                    self.active_summon = Some(summon.clone());
                }
                Some(IncomingNotification::Summon(summon))
            }
            EVENT_PLUGIN_USED => {
                let match_name = env
                    .payload
                    .get("match_name")
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.is_empty())?
                    .to_owned();
                let display_name = env
                    .payload
                    .get("display_name")
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&match_name)
                    .to_owned();
                Some(IncomingNotification::MissingPluginAlert {
                    client_id: peer.client_id.to_owned(),
                    author_name: peer.name.to_owned(),
                    match_name,
                    display_name,
                    anchor: env.anchor.clone(),
                })
            }
            EVENT_LIKE => {
                let payload: LikePayload = serde_json::from_value(env.payload.clone()).ok()?;
                let count = payload.count.clamp(1, 50);
                self.session_likes = self.session_likes.saturating_add(u64::from(count));
                let spawn = count.min(6);
                for idx in 0..spawn {
                    let seq = self.alloc_heart_seq();
                    let heart_created_ms = now_ms.saturating_add(i64::from(idx) * 90);
                    self.push_heart(FloatingHeart {
                        id: format!("{}:{}:{}", peer.client_id, env.seq, idx),
                        sender_name: peer.name.to_owned(),
                        color: peer.color,
                        seed: mix_heart_seed(seq, heart_created_ms, count, u64::from(idx)),
                        created_ms: heart_created_ms,
                        duration_ms: HEART_VISUAL_MS,
                        combo: count,
                    });
                }
                Some(IncomingNotification::Like {
                    sender_name: peer.name.to_owned(),
                    count,
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use bae_model::PrimPath;

    use crate::anchor::Anchor;
    use crate::state::{RaidState, RemotePeerInput};
    use crate::wire::{ActiveSupportWire, RaidWireV1};

    #[test]
    fn support_without_sent_ms_anchors_to_receiver_now_on_positive_clock_skew() {
        let anchor = Anchor {
            comp_ae_id: Some(7),
            comp_path: PrimPath::new("/comps/main").unwrap(),
            layer_ae_id: None,
            layer_path: None,
            property: None,
            time_flicks: Some(0),
            viewport_pos: Some([10.0, 20.0]),
            zoom: None,
            follow_peer: None,
        };
        let wire = RaidWireV1 {
            sent_ms: None,
            active_support: Some(ActiveSupportWire {
                ticket_id: "alice:sup:no-sent".into(),
                message: "Need help".into(),
                anchor,
                created_ms: 100_000,
            }),
            ..RaidWireV1::default()
        };

        let mut bob = RaidState::new();
        bob.set_local_identity("bob", "Bob", [80, 180, 255]);
        // Receiver clock is +60s ahead of sender's created_ms.
        let notifs = bob.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 110, 90],
                wire: Some(wire.clone()),
            }],
            160_000,
        );
        assert_eq!(notifs.len(), 1);
        assert_eq!(bob.active_support_tickets()[0].created_local_ms, 160_000);

        // Subsequent poll keeps the first-seen timestamp pinned cleanly.
        bob.ingest_peers(
            &[RemotePeerInput {
                client_id: "alice",
                name: "Alice",
                color: [255, 110, 90],
                wire: Some(wire),
            }],
            161_500,
        );
        assert_eq!(bob.active_support_tickets()[0].created_local_ms, 160_000);
    }
}
