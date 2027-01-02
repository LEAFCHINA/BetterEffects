//! Shell orchestrator connecting `bae-raid` and `bae-raid-ui` to `Document`,
//! `PluginRuntime`, `EffectRegistries`, `InstalledEffects`, `Extensions`, and
//! the shell's presence/notice queues.
//!
//! All plugin checkup operations are strictly read-only and advisory: nothing
//! is ever downloaded or installed automatically.

mod actions;
mod activity;
mod notices;
mod plugins;

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bae_app::{App, AppBuilder};
use bae_model::{PrimPath, Stage};
use bae_raid::records::hash_entries;
use bae_raid::{
    PluginInventory, RaidConnectionState, StageEffectUse, StatusSlot, detect_newly_missing_effects,
    parse_entries,
};
use bae_raid_ui::{ChimeKind, RaidUi, play_chime};
use bae_sync::{Access, ConnectionState, PeerPresence};
use bae_ui::Invocation;

use crate::document::Document;
use crate::i18n::tr;
use crate::ui::Workspace;

pub(crate) const COLLABORATORS_PANEL: &str = "collaborators";
const PLUGIN_REFRESH_INTERVAL: Duration = Duration::from_secs(10);
pub(crate) const PLUGIN_BROADCAST_INTERVAL_MS: i64 = 30_000;
pub(crate) const STATUS_TAG_CAUTION: &str = "caution";
pub(crate) const STATUS_TAG_NEED_HELP: &str = "need_help";

pub(crate) type StatusKey = (String, bool, bool, Option<i32>, Option<String>);

/// Mutually exclusive manual status override layered above automatic activity detection.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum ManualStatusOverride {
    #[default]
    None,
    CautionComp {
        ae_id: Option<i32>,
        path: PrimPath,
    },
    NeedHelp,
    Custom(StatusSlot),
}

/// Owns shell-side caches and drives `bae-raid` / `bae-raid-ui` each frame.
pub struct RaidDriver {
    last_doc_generation: Option<u64>,
    last_stage_rev: Option<u64>,
    last_records_vv: Option<bae_model::loro::VersionVector>,
    last_records_hash: u64,
    last_plugins_refresh: Option<Instant>,
    /// Uncapped local inventory used for accurate `peer_only` diffing.
    local_installed_all: PluginInventory,
    /// Deduplicated, prioritized, size-capped inventory transmitted over presence.
    local_inventory: PluginInventory,
    local_known_effects: HashSet<String>,
    last_stage_uses: Vec<StageEffectUse>,
    initial_scan_done: bool,
    last_peer_plugin_hashes: BTreeMap<String, u64>,
    last_known_peer_ids: HashSet<String>,
    last_plugins_sent_ms: Option<i64>,
    last_plugins_sent_hash: Option<u64>,
    last_outbound_had_plugins: bool,
    pending_new_peer_plugins: bool,
    plugin_report_dirty: bool,
    last_ready_all_clear_id: Option<String>,
    last_advanced_check_id: Option<String>,
    last_user_input_at: Instant,
    last_active_time_flicks: Option<(PrimPath, i64)>,
    last_scrub_at: Option<Instant>,
    manual_status: ManualStatusOverride,
    need_help_from_support: bool,
    last_status_key: Option<StatusKey>,
    last_connection_state: Option<RaidConnectionState>,
    seen_peer_in_project: bool,
    last_local_identity: Option<(String, String, [u8; 3])>,
    last_panel_visible: Option<bool>,
    pending_record_notifications: Vec<bae_raid::IncomingNotification>,
}

impl Default for RaidDriver {
    fn default() -> Self {
        Self {
            last_doc_generation: None,
            last_stage_rev: None,
            last_records_vv: None,
            last_records_hash: 0,
            last_plugins_refresh: None,
            local_installed_all: PluginInventory::default(),
            local_inventory: PluginInventory::default(),
            local_known_effects: HashSet::new(),
            last_stage_uses: Vec::new(),
            initial_scan_done: false,
            last_peer_plugin_hashes: BTreeMap::new(),
            last_known_peer_ids: HashSet::new(),
            last_plugins_sent_ms: None,
            last_plugins_sent_hash: None,
            last_outbound_had_plugins: false,
            pending_new_peer_plugins: false,
            plugin_report_dirty: false,
            last_ready_all_clear_id: None,
            last_advanced_check_id: None,
            last_user_input_at: Instant::now(),
            last_active_time_flicks: None,
            last_scrub_at: None,
            manual_status: ManualStatusOverride::None,
            need_help_from_support: false,
            last_status_key: None,
            last_connection_state: None,
            seen_peer_in_project: false,
            last_local_identity: None,
            last_panel_visible: None,
            pending_record_notifications: Vec::new(),
        }
    }
}

impl RaidDriver {
    /// Register the [`RaidUi`] resource during `ShellModule::build`.
    pub fn register(app: &mut AppBuilder) {
        app.insert_resource(RaidUi::new());
    }

    /// Record real user pointer or keyboard activity to reset the AFK timer.
    pub fn note_user_input(&mut self) {
        self.last_user_input_at = Instant::now();
    }

    /// Reset plugin broadcast caches when the shell forgets the last sent presence
    /// (disconnect, offline toggle, or link restart), so reconnecting always resends plugins.
    pub fn on_presence_reset(&mut self) {
        self.last_plugins_sent_ms = None;
        self.last_plugins_sent_hash = None;
        self.last_outbound_had_plugins = false;
        self.pending_new_peer_plugins = false;
    }

    /// Reset all project-scoped caches and `RaidUi` state/drafts for a new document generation.
    pub(crate) fn reset_for_project(&mut self, raid_ui: &RaidUi, doc_generation: u64) {
        self.last_doc_generation = Some(doc_generation);
        self.last_stage_rev = None;
        self.last_records_vv = None;
        self.last_records_hash = 0;
        self.last_stage_uses.clear();
        self.initial_scan_done = false;
        self.last_peer_plugin_hashes.clear();
        self.last_known_peer_ids.clear();
        self.on_presence_reset();
        self.plugin_report_dirty = true;
        self.last_ready_all_clear_id = None;
        self.last_advanced_check_id = None;
        self.last_active_time_flicks = None;
        self.last_scrub_at = None;
        self.manual_status = ManualStatusOverride::None;
        self.need_help_from_support = false;
        self.last_status_key = None;
        self.last_connection_state = None;
        self.seen_peer_in_project = false;
        self.last_local_identity = None;
        self.last_panel_visible = None;
        self.pending_record_notifications.clear();
        raid_ui.reset_for_project();
    }

    /// Run per-frame raid orchestration (works both solo and while collaborating).
    ///
    /// Returns shell invocations (`ui.notice`, `ui.show_panel`) to enqueue and
    /// whether the UI should redraw.
    pub fn pump(
        &mut self,
        app: &App,
        document: &mut Document,
        workspace: &Workspace,
        collab_client: Option<&bae_sync::ClientId>,
        prefs: &bae_prefs::PrefsStore,
    ) -> (Vec<Invocation>, bool) {
        let Some(raid_ui) = app.resource::<RaidUi>() else {
            return (Vec::new(), false);
        };
        let now = Instant::now();
        let now_ms = unix_now_ms();
        let mut invocations = Vec::new();
        let mut chimes = Vec::new();
        let mut redraw = false;

        // Reset project-scoped state whenever the document generation changes
        // (covers untitled->untitled and reopening the same path).
        let doc_generation = document.generation();
        if self.last_doc_generation != Some(doc_generation) {
            self.reset_for_project(raid_ui, doc_generation);
            redraw = true;
        }

        // Keep local identity synchronized without taking a write lock every frame.
        let identity = notices::resolve_local_identity(document, collab_client, prefs);
        let local_id = identity.0.clone();
        let local_name = identity.1.clone();
        if self.last_local_identity.as_ref() != Some(&identity) {
            raid_ui.mutate_state(|state| {
                state.set_local_identity(identity.0.clone(), identity.1.clone(), identity.2);
            });
            self.last_local_identity = Some(identity);
        }

        // Sync real collaboration connection state (local solo `.bae` files stay Solo
        // until a peer joins; hub projects are always active collaboration).
        let (conn_state, seen_peer) =
            resolve_collab_connection(document, self.seen_peer_in_project);
        self.seen_peer_in_project = seen_peer;
        if self.last_connection_state != Some(conn_state) {
            raid_ui.set_connection(conn_state);
            self.last_connection_state = Some(conn_state);
            redraw = true;
        }

        // Sync panel visibility from open dock layout when changed.
        let panel_visible = workspace
            .open_panels()
            .iter()
            .any(|p| p.kind() == COLLABORATORS_PANEL);
        if self.last_panel_visible != Some(panel_visible) {
            raid_ui.set_panel_visible(panel_visible);
            self.last_panel_visible = Some(panel_visible);
        }

        // Scan stage effects first when `stage.revision()` advances so the
        // outbound plugin inventory prioritizes effects used by this project.
        let stage_rev = document.stage().revision();
        let stage_changed = self.last_stage_rev != Some(stage_rev);
        let prev_stage_uses = if stage_changed {
            Some(std::mem::replace(
                &mut self.last_stage_uses,
                bae_raid::scan_stage_effects(document.stage()),
            ))
        } else {
            None
        };

        // Throttled non-blocking local plugin inventory & effect collection.
        let plugins_due = self
            .last_plugins_refresh
            .is_none_or(|t| now.duration_since(t) >= PLUGIN_REFRESH_INTERVAL);
        if plugins_due && self.refresh_local_plugins(app, raid_ui, now) {
            self.plugin_report_dirty = true;
        }

        if let Some(prev_uses) = prev_stage_uses {
            // Re-prioritize outbound inventory if a stage-used effect became active.
            let next_wire_inv =
                plugins::build_wire_inventory(&self.local_installed_all, &self.last_stage_uses);
            if next_wire_inv.hash != self.local_inventory.hash {
                self.local_inventory = next_wire_inv;
                raid_ui.mutate_state(|state| {
                    state.set_local_plugins(self.local_inventory.clone());
                });
                self.plugin_report_dirty = true;
            }
            if self.initial_scan_done {
                let mut newly_missing = detect_newly_missing_effects(
                    &prev_uses,
                    &self.last_stage_uses,
                    &self.local_known_effects,
                );
                if !newly_missing.is_empty() {
                    // Force a fresh non-blocking plugin scan so recently finished
                    // background-loaded effects never trigger a false alert.
                    if self.refresh_local_plugins(app, raid_ui, now) {
                        self.plugin_report_dirty = true;
                    }
                    newly_missing = detect_newly_missing_effects(
                        &prev_uses,
                        &self.last_stage_uses,
                        &self.local_known_effects,
                    );
                }
                if let Some(first) = newly_missing.first() {
                    let text =
                        tr("Missing effect added: {name}").replace("{name}", &first.display_name);
                    invocations.push(notices::notice_invocation(
                        text,
                        Some(tr("Go")),
                        Some(first.first_anchor.to_goto_invocation()),
                    ));
                    chimes.push(ChimeKind::MissingPlugin);
                    redraw = true;
                }
            }
            self.last_stage_rev = Some(stage_rev);
            self.initial_scan_done = true;
            self.plugin_report_dirty = true;
        }

        // Sync persistent raid records from `history.loro` only when version advances.
        if self.sync_records_if_changed(app, document) {
            redraw = true;
        }

        // Snapshot active composition, track timeline scrubbing, and infer automatic activity.
        let afk_threshold =
            Duration::from_secs(u64::from(bae_raid::current_raid_prefs().afk_seconds));
        let (active_comp, auto_kind) =
            self.inspect_active_comp_and_activity(app, document.stage(), afk_threshold, now);

        // Drain UI actions queued by `bae-raid-ui` widgets.
        let actions = raid_ui.drain_actions();
        if !actions.is_empty() {
            redraw = true;
            let mut records_changed = false;
            for action in actions {
                self.apply_action(
                    action,
                    raid_ui,
                    document,
                    active_comp.as_ref(),
                    &local_id,
                    &local_name,
                    now_ms,
                    &mut invocations,
                    &mut chimes,
                    &mut records_changed,
                );
            }
            if records_changed {
                self.flush_records_to_ui(document, raid_ui);
            }
        }

        // Clear ticket-owned `NeedHelp` if a remote peer resolved our support ticket.
        self.clear_need_help_if_support_resolved(raid_ui);

        // Apply effective status (`caution` > `need_help` > `custom` > `auto`) only when changed.
        if self.sync_effective_status(raid_ui, active_comp.as_ref(), auto_kind, now_ms) {
            redraw = true;
        }

        // Rebuild the advisory missing-plugin report only when inputs change.
        if self.plugin_report_dirty {
            self.rebuild_plugin_report(raid_ui);
            redraw = true;
        }

        // Decay transient pings, ready checks, summons, and outgoing wire ring buffer.
        raid_ui.mutate_state(|state| {
            state.tick(now_ms);
            if notices::should_fire_all_clear(
                state,
                &local_id,
                self.last_ready_all_clear_id.as_deref(),
            ) && let Some(check) = &state.active_ready_check
            {
                self.last_ready_all_clear_id = Some(check.check_id.clone());
                chimes.push(ChimeKind::AllClear);
            }
        });

        // Single-writer ready-check auto-advance (starter writes once per passed check).
        let mut advanced_records = false;
        if self.maybe_auto_advance_ready_check(
            raid_ui,
            document,
            &local_id,
            &local_name,
            now_ms,
            &mut invocations,
            &mut advanced_records,
        ) && advanced_records
        {
            self.flush_records_to_ui(document, raid_ui);
            redraw = true;
        }

        if !self.pending_record_notifications.is_empty() {
            let pending = std::mem::take(&mut self.pending_record_notifications);
            let fps = activity::active_comp_fps(app, document.stage());
            let toast_on_ping = bae_raid::current_raid_prefs().toast_on_ping;
            let (rec_invs, rec_chimes) = notices::notifications_to_notices_and_chimes(
                &pending,
                document.stage(),
                fps,
                &self.local_known_effects,
                toast_on_ping,
            );
            if !rec_invs.is_empty() {
                invocations.extend(rec_invs);
                redraw = true;
            }
            chimes.extend(rec_chimes);
        }

        for chime in chimes {
            play_chime(chime);
        }
        (invocations, redraw)
    }

    pub(crate) fn clear_need_help_if_support_resolved(&mut self, raid_ui: &RaidUi) {
        if !self.need_help_from_support {
            return;
        }
        let has_active = raid_ui.read_state(|state| state.local_has_active_support());
        if !has_active {
            if matches!(self.manual_status, ManualStatusOverride::NeedHelp) {
                self.manual_status = ManualStatusOverride::None;
            }
            self.need_help_from_support = false;
        }
    }

    fn flush_records_to_ui(&mut self, document: &Document, raid_ui: &RaidUi) {
        let history_vv = document.versions().lock().history.version();
        let entries = document.raid_record_entries();
        self.last_records_vv = Some(history_vv);
        self.last_records_hash = hash_entries(&entries);
        let parsed = parse_entries(&entries);
        let notifs = raid_ui.mutate_state(|state| state.set_records(parsed));
        if !notifs.is_empty() {
            self.pending_record_notifications.extend(notifs);
        }
        self.plugin_report_dirty = true;
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn maybe_auto_advance_ready_check(
        &mut self,
        raid_ui: &RaidUi,
        document: &mut Document,
        local_id: &str,
        local_name: &str,
        now_ms: i64,
        invocations: &mut Vec<Invocation>,
        records_changed: &mut bool,
    ) -> bool {
        let target = raid_ui.read_state(|state| {
            if !state.ready_check_passed() {
                return None;
            }
            let check = state.active_ready_check.as_ref()?;
            if check.starter_client_id != local_id
                || self.last_advanced_check_id.as_deref() == Some(check.check_id.as_str())
            {
                return None;
            }
            let current = state.project_stage();
            let next_stage = current.stage.next()?;
            Some((check.check_id.clone(), next_stage, current.history))
        });
        let Some((check_id, next_stage, history)) = target else {
            return false;
        };
        if is_document_read_only(document) {
            return false;
        }
        let record = bae_raid::RaidRecord::new_project_stage(
            next_stage,
            local_name,
            "ready_check_passed",
            &history,
            now_ms,
        );
        let ok = actions::run_record_edit(
            document,
            "raid.stage.auto_advance",
            invocations,
            records_changed,
            |map| bae_raid::upsert_in_map(map, &record),
        );
        self.last_advanced_check_id = Some(check_id);
        ok
    }

    /// Refresh cached persistent records if `history.loro`'s version vector advanced.
    ///
    /// Returns `true` when the parsed records changed and callers should redraw.
    pub fn sync_records_if_changed(&mut self, app: &App, document: &Document) -> bool {
        let Some(raid_ui) = app.resource::<RaidUi>() else {
            return false;
        };
        let history_vv = document.versions().lock().history.version();
        if self.last_records_vv.as_ref() == Some(&history_vv) {
            return false;
        }
        let entries = document.raid_record_entries();
        let hash = hash_entries(&entries);
        self.last_records_vv = Some(history_vv);
        if hash == self.last_records_hash {
            return false;
        }
        self.last_records_hash = hash;
        let parsed = parse_entries(&entries);
        let notifs = raid_ui.mutate_state(|state| state.set_records(parsed));
        if !notifs.is_empty() {
            self.pending_record_notifications.extend(notifs);
        }
        self.plugin_report_dirty = true;
        true
    }

    /// Whether the next outgoing presence payload should attach the full `PluginInventory`.
    ///
    /// True on first publish, local inventory hash change, new peer join, or when
    /// at least 30 s elapsed after a slim (plugin-less) outbound presence. Idle hubs/folders
    /// that already hold full plugins are not redundantly overwritten.
    pub fn should_broadcast_plugins(&self, now_ms: i64) -> bool {
        match self.last_plugins_sent_ms {
            None => true,
            Some(last_ms) => {
                self.last_plugins_sent_hash != Some(self.local_inventory.hash)
                    || self.pending_new_peer_plugins
                    || (!self.last_outbound_had_plugins
                        && now_ms.saturating_sub(last_ms) >= PLUGIN_BROADCAST_INTERVAL_MS)
            }
        }
    }

    /// Record that a presence payload carrying the full `PluginInventory` was transmitted.
    pub fn note_plugins_sent(&mut self, now_ms: i64) {
        self.last_plugins_sent_ms = Some(now_ms);
        self.last_plugins_sent_hash = Some(self.local_inventory.hash);
        self.pending_new_peer_plugins = false;
    }

    /// Encode the canonical slim [`bae_raid::RaidWireV1`] payload for `PresenceState.extra["raid"]`.
    ///
    /// Full `plugins` and live `sent_ms` are omitted here so `presence_sent` stays
    /// canonical and idle equality checks never double-send or defeat throttling;
    /// [`Self::finalize_outbound_wire`] attaches them only on the outbound clone.
    pub fn local_wire_value(&self, app: &App, now_ms: i64) -> Option<serde_json::Value> {
        let raid_ui = app.resource::<RaidUi>()?;
        let mut wire = raid_ui.read_state(|state| state.local_wire_for_send(now_ms, false));
        wire.sent_ms = None;
        let empty = wire.status.is_none()
            && wire.ready_vote.is_none()
            && wire.plugins.is_none()
            && wire.plugin_hash.is_none()
            && wire.events.is_empty()
            && wire.active_support.is_none()
            && wire.support_actions.is_empty();
        (!empty).then(|| wire.encode_to_value())
    }

    /// Finalize an outbound presence clone immediately before `connection.set_presence`.
    ///
    /// When `include_plugins` is true, attaches the full `PluginInventory` and marks
    /// it broadcast; otherwise keeps the payload slim. In both cases, stamps live
    /// `sent_ms = now_ms` when events are non-empty.
    pub fn finalize_outbound_wire(
        &mut self,
        app: &App,
        extra: &mut serde_json::Map<String, serde_json::Value>,
        now_ms: i64,
        include_plugins: bool,
    ) {
        if include_plugins {
            let Some(raid_ui) = app.resource::<RaidUi>() else {
                return;
            };
            let wire = raid_ui.read_state(|state| state.local_wire_for_send(now_ms, true));
            let included = wire.plugins.is_some();
            extra.insert(bae_raid::RAID_EXTRA_KEY.to_owned(), wire.encode_to_value());
            Self::stamp_wire_sent_ms(extra, now_ms);
            self.note_plugins_sent(now_ms);
            self.last_outbound_had_plugins = included;
        } else {
            Self::stamp_wire_sent_ms(extra, now_ms);
            self.last_outbound_had_plugins = false;
        }
    }

    /// Stamp `sent_ms = now_ms` onto an outbound presence payload when it carries events
    /// or an active support ticket (so receivers anchor TTLs across clock skew).
    pub fn stamp_wire_sent_ms(extra: &mut serde_json::Map<String, serde_json::Value>, now_ms: i64) {
        let Some(serde_json::Value::Object(raid)) = extra.get_mut(bae_raid::RAID_EXTRA_KEY) else {
            return;
        };
        let has_events = raid
            .get("events")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|events| !events.is_empty());
        let has_support = raid
            .get("active_support")
            .is_some_and(|value| !value.is_null());
        if has_events || has_support {
            raid.insert("sent_ms".to_owned(), serde_json::json!(now_ms));
        } else {
            raid.remove("sent_ms");
        }
    }

    /// Ingest raw [`PeerPresence`] entries (before `collaborator()` drops `extra`).
    ///
    /// Returns clickable `ui.notice` / `ui.show_panel` invocations and plays
    /// procedural chimes for newly arrived events.
    pub fn ingest_remote_peers(
        &mut self,
        peers: &[PeerPresence],
        app: &App,
        stage: &Stage,
        local_client_id: Option<&bae_sync::ClientId>,
        fallback_author: &str,
    ) -> Vec<Invocation> {
        notices::ingest_remote_peers(self, peers, app, stage, local_client_id, fallback_author)
    }

    fn refresh_local_plugins(&mut self, app: &App, raid_ui: &RaidUi, now: Instant) -> bool {
        let (all_inv, wire_inv, known_effects) =
            plugins::collect_local_plugins(app, &self.last_stage_uses);
        let changed = all_inv.hash != self.local_installed_all.hash
            || wire_inv.hash != self.local_inventory.hash
            || known_effects != self.local_known_effects;
        self.local_installed_all = all_inv;
        self.local_inventory = wire_inv;
        self.local_known_effects = known_effects;
        self.last_plugins_refresh = Some(now);
        raid_ui.mutate_state(|state| {
            state.set_local_plugins(self.local_inventory.clone());
        });
        changed
    }

    fn rebuild_plugin_report(&mut self, raid_ui: &RaidUi) {
        plugins::rebuild_plugin_report(self, raid_ui);
    }
}

/// Map the document's live sharing state to [`RaidConnectionState`].
///
/// `SharedPlace::Hub` is always active collaboration; `SharedPlace::Folder` starts
/// in `Solo` until any peer joins (avoiding turning local saved `.bae` files into
/// streaming rooms), then latches so subsequent link drops surface `Reconnecting`/`Offline`.
pub(crate) fn resolve_collab_connection(
    document: &Document,
    seen_peer_in_project: bool,
) -> (RaidConnectionState, bool) {
    let Some(sharing) = document.sharing() else {
        return (RaidConnectionState::Solo, seen_peer_in_project);
    };
    let is_hub = matches!(sharing.place, crate::document::SharedPlace::Hub { .. });
    let (has_conn, state, peers_now) = match sharing.connection() {
        Some(conn) => {
            let status = conn.status();
            (true, Some(status.state), status.peers)
        }
        None => (false, None, 0),
    };
    classify_collab_connection(
        is_hub,
        has_conn,
        state,
        sharing.access(),
        peers_now,
        sharing.others_here(),
        seen_peer_in_project,
    )
}

pub(crate) fn classify_collab_connection(
    is_hub: bool,
    has_connection: bool,
    state: Option<ConnectionState>,
    access: Access,
    peers_now: usize,
    others_here: bool,
    seen_peer_in_project: bool,
) -> (RaidConnectionState, bool) {
    let seen_peer = seen_peer_in_project || peers_now > 0 || others_here;
    if !is_hub && !seen_peer {
        return (RaidConnectionState::Solo, false);
    }
    if !has_connection {
        return (RaidConnectionState::Offline, seen_peer);
    }
    let conn = match state {
        Some(ConnectionState::Online { .. }) => RaidConnectionState::Connected,
        Some(ConnectionState::Connecting) => {
            if access != Access::Unknown {
                RaidConnectionState::Reconnecting
            } else {
                RaidConnectionState::Connecting
            }
        }
        Some(ConnectionState::Unresponsive { .. } | ConnectionState::Offline { .. }) => {
            RaidConnectionState::Reconnecting
        }
        Some(ConnectionState::Failed { .. }) | None => RaidConnectionState::Offline,
    };
    (conn, seen_peer)
}

pub(crate) fn is_document_read_only(document: &Document) -> bool {
    document.read_only()
        || document
            .sharing()
            .is_some_and(|s| s.access() == Access::Read)
}

pub(crate) fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bae_model::{AE_ID, AuthorId, Op, PrimType, Specifier, Value};
    use bae_raid::{
        Anchor, AutoActivityKind, IncomingNotification, PluginEntry, PluginKind, RaidRecord,
        RaidState, RaidWireV1, RemotePeerInput, build_missing_report, scan_stage_effects,
    };
    use bae_raid_ui::RaidUiAction;
    use serde_json::json;
    use std::sync::Arc;

    fn test_stage() -> Stage {
        let author = AuthorId::new("user:test").unwrap();
        let mut stage = Stage::new();
        stage
            .transact(&author, "setup", |tx| {
                for (path, ty) in [
                    ("/comps", PrimType::FOLDER),
                    ("/comps/main", PrimType::COMP),
                    ("/comps/main/layers", PrimType::FOLDER),
                    ("/comps/main/layers/title", PrimType::LAYER),
                    ("/comps/main/layers/title/effects", PrimType::FOLDER),
                    ("/comps/main/layers/title/effects/glow", PrimType::EFFECT),
                ] {
                    tx.apply(Op::CreatePrim {
                        path: PrimPath::new(path).unwrap(),
                        specifier: Specifier::Def,
                        prim_type: Some(ty),
                        index: None,
                    })?;
                }
                tx.apply(Op::SetValue {
                    path: PrimPath::new("/comps/main").unwrap(),
                    attr: AE_ID.into(),
                    value: Some(Value::Int(42)),
                })?;
                tx.apply(Op::SetValue {
                    path: PrimPath::new("/comps/main/layers/title").unwrap(),
                    attr: AE_ID.into(),
                    value: Some(Value::Int(7)),
                })?;
                tx.apply(Op::SetValue {
                    path: PrimPath::new("/comps/main/layers/title/effects/glow").unwrap(),
                    attr: "match_name".into(),
                    value: Some(Value::String("RG Glow Pro".into())),
                })?;
                tx.apply(Op::SetValue {
                    path: PrimPath::new("/comps/main/layers/title/effects/glow").unwrap(),
                    attr: "name".into(),
                    value: Some(Value::String("RG Glow Pro".into())),
                })?;
                tx.apply(Op::SetValue {
                    path: PrimPath::new("/comps/main/layers/title/effects/glow").unwrap(),
                    attr: "plugin:id".into(),
                    value: Some(Value::String(bae_aex::catalog::OWNER.into())),
                })?;
                tx.apply(Op::SetValue {
                    path: PrimPath::new("/comps/main/layers/title/effects/glow").unwrap(),
                    attr: "plugin:version".into(),
                    value: Some(Value::String("2.1.0".into())),
                })
            })
            .unwrap();
        stage
    }

    #[test]
    fn wire_ping_ingests_to_clickable_notice_and_goto_anchor() {
        let stage = test_stage();
        let anchor = Anchor::from_stage_paths(
            &stage,
            PrimPath::new("/comps/main").unwrap(),
            Some(PrimPath::new("/comps/main/layers/title").unwrap()),
            Some("transform:position".into()),
            Some(1_000_000),
            Some([320.0, 180.0]),
            Some(1.5),
            None,
        );

        let mut sender = RaidState::new();
        sender.set_local_identity("peer-alice", "Alice", [255, 100, 50]);
        sender.emit_ping("check", "Look here", anchor.clone(), 5_000);
        let encoded = sender.local_wire().encode_to_value();

        // Confirm presence_step_with_pointer sends immediately when extra["raid"] changes.
        let author = AuthorId::new("user:alice").unwrap();
        let base_presence = crate::collab::local_presence(
            &author,
            "Alice",
            egui::Color32::from_rgb(255, 100, 50),
            None,
            None,
            None,
            None,
            "motion",
            None,
        );
        let next_presence = crate::collab::local_presence(
            &author,
            "Alice",
            egui::Color32::from_rgb(255, 100, 50),
            None,
            None,
            None,
            None,
            "motion",
            Some(encoded.clone()),
        );
        let now = Instant::now();
        assert!(matches!(
            crate::collab::presence_step_with_pointer(
                Some(&(base_presence, now)),
                &next_presence,
                now,
                Duration::from_secs(1),
                Duration::from_millis(200),
            ),
            crate::collab::PresenceStep::Send
        ));

        let mut extra = serde_json::Map::new();
        extra.insert(bae_raid::RAID_EXTRA_KEY.to_owned(), encoded);
        let decoded = RaidWireV1::decode_from_extra(&extra).expect("wire must decode");

        let mut receiver = RaidState::new();
        let notifs = receiver.ingest_peers(
            &[RemotePeerInput {
                client_id: "peer-alice",
                name: "Alice",
                color: [255, 100, 50],
                wire: Some(decoded),
            }],
            5_100,
        );
        assert_eq!(notifs.len(), 1);
        assert!(matches!(notifs[0], IncomingNotification::Ping(_)));

        let (invs, chimes) = notices::notifications_to_notices_and_chimes(
            &notifs,
            &stage,
            24.0,
            &HashSet::new(),
            true,
        );
        assert_eq!(chimes, vec![ChimeKind::Ping]);
        assert_eq!(invs.len(), 1);
        assert_eq!(invs[0].id, bae_ui::action::ids::NOTICE);

        let notice_action =
            crate::ui::NoticeAction::of(&invs[0].params).expect("notice must carry action");
        assert_eq!(notice_action.invocation.id, bae_ui::action::ids::UI_GOTO);
        let roundtripped =
            Anchor::from_json_value(&notice_action.invocation.params).expect("anchor roundtrip");
        assert_eq!(roundtripped, anchor);
        assert_eq!(roundtripped.comp_ae_id, Some(42));
        assert_eq!(roundtripped.layer_ae_id, Some(7));

        // Respect toast_on_ping = false (still plays chime, suppresses toast).
        let (suppressed, suppressed_chimes) = notices::notifications_to_notices_and_chimes(
            &notifs,
            &stage,
            24.0,
            &HashSet::new(),
            false,
        );
        assert!(suppressed.is_empty());
        assert_eq!(suppressed_chimes, vec![ChimeKind::Ping]);
    }

    #[test]
    fn show_panel_notices_carry_target_raid_tab() {
        let stage = test_stage();
        let notifs = vec![
            IncomingNotification::ReadyCheck(bae_raid::ActiveReadyCheck {
                check_id: "rc-1".into(),
                starter_client_id: "peer-a".into(),
                starter_name: "Alice".into(),
                prompt: "Export?".into(),
                ts_ms: 1,
                expires_ms: 10_000,
                votes: BTreeMap::new(),
            }),
            IncomingNotification::MissingPluginAlert {
                client_id: "peer-a".into(),
                author_name: "Alice".into(),
                match_name: "com.fx/missing".into(),
                display_name: "Missing FX".into(),
                anchor: None,
            },
        ];
        let (invs, chimes) = notices::notifications_to_notices_and_chimes(
            &notifs,
            &stage,
            24.0,
            &HashSet::new(),
            true,
        );
        assert_eq!(
            chimes,
            vec![ChimeKind::ReadyCheck, ChimeKind::MissingPlugin]
        );
        let rc = crate::ui::NoticeAction::of(&invs[0].params).unwrap();
        assert_eq!(rc.invocation.id, bae_ui::action::ids::SHOW_PANEL);
        assert_eq!(rc.invocation.params["panel"], "collaborators");
        assert_eq!(rc.invocation.params["raid_tab"], 0);
        let mp = crate::ui::NoticeAction::of(&invs[1].params).unwrap();
        assert_eq!(mp.invocation.id, bae_ui::action::ids::SHOW_PANEL);
        assert_eq!(mp.invocation.params["panel"], "collaborators");
        assert_eq!(mp.invocation.params["raid_tab"], 0);
    }

    #[test]
    fn missing_plugin_report_integrates_stage_uses_inventory_and_plugin_hint() {
        let stage = test_stage();
        let stage_uses = scan_stage_effects(&stage);
        assert_eq!(stage_uses.len(), 1);
        assert_eq!(stage_uses[0].match_name, "RG Glow Pro");

        let local_inventory = PluginInventory::new(vec![PluginEntry {
            id: "com.local.tool".into(),
            name: "Local Tool".into(),
            kind: PluginKind::Bae,
            version: "1.0.0".into(),
        }]);
        let peer_inventory = PluginInventory::new(vec![PluginEntry {
            id: "RG Glow Pro".into(),
            name: "RG Glow Pro".into(),
            kind: PluginKind::Aex,
            version: "2.1.0".into(),
        }]);
        let records = vec![RaidRecord::new_plugin_hint(
            "RG Glow Pro",
            "RG Glow Pro",
            "https://vendor.example/glow",
            Some("2.2.0".into()),
            "user:lead",
            1_000,
        )];

        let report = build_missing_report(
            &stage_uses,
            &local_inventory,
            &HashSet::new(),
            &[("Alice".into(), &peer_inventory)],
            &records,
        );
        assert_eq!(report.required_missing.len(), 1);
        let req = &report.required_missing[0];
        assert_eq!(req.id, "RG Glow Pro");
        assert_eq!(req.kind, PluginKind::Aex);
        assert_eq!(req.installed_by_peers, vec!["Alice"]);
        assert_eq!(
            req.download_hint.as_deref(),
            Some("https://vendor.example/glow")
        );
        assert_eq!(req.recommended_version.as_deref(), Some("2.2.0"));
        assert!(report.peer_only.is_empty());
    }

    #[test]
    fn project_switch_by_generation_resets_state_draft_and_driver_caches() {
        let comp = PrimPath::new("/comps/main").unwrap();
        let raid_ui = RaidUi::new();
        // Populate Project A state, draft, and driver caches.
        let mut driver = RaidDriver {
            last_doc_generation: Some(1),
            last_advanced_check_id: Some("rc-1".into()),
            last_active_time_flicks: Some((comp.clone(), 123_456)),
            last_scrub_at: Some(Instant::now()),
            manual_status: ManualStatusOverride::Custom(StatusSlot {
                tag: "break".into(),
                note: Some("Lunch".into()),
                busy_comp_ae_id: None,
                busy_comp_path: None,
                caution: false,
                auto: false,
                updated_ms: 1_000,
            }),
            need_help_from_support: true,
            last_records_hash: 99,
            last_plugins_sent_ms: Some(1_000),
            last_plugins_sent_hash: Some(7),
            last_outbound_had_plugins: true,
            pending_new_peer_plugins: true,
            last_connection_state: Some(RaidConnectionState::Connected),
            seen_peer_in_project: true,
            last_local_identity: Some(("peer-me".into(), "Me".into(), [10, 20, 30])),
            last_panel_visible: Some(true),
            ..Default::default()
        };
        driver.last_known_peer_ids.insert("peer-a".into());
        driver.last_peer_plugin_hashes.insert("peer-a".into(), 7);
        raid_ui.mutate_state(|s| {
            s.set_local_identity("peer-me", "Me", [10, 20, 30]);
            s.emit_chat("Project A secret", None, 1_000);
            s.emit_like(Some(42), Some(comp.clone()), 1_000);
        });
        raid_ui.mutate_draft(|d| {
            d.set_viewing_round(&comp, Some(42), Some(3));
        });

        // Switch via document generation (even if path/stage_rev look identical).
        driver.reset_for_project(&raid_ui, 2);

        assert_eq!(driver.last_doc_generation, Some(2));
        assert!(driver.last_advanced_check_id.is_none());
        assert!(driver.last_active_time_flicks.is_none());
        assert!(driver.last_scrub_at.is_none());
        assert_eq!(driver.manual_status, ManualStatusOverride::None);
        assert!(!driver.need_help_from_support);
        assert_eq!(driver.last_records_hash, 0);
        assert!(driver.last_plugins_sent_ms.is_none());
        assert!(driver.last_plugins_sent_hash.is_none());
        assert!(!driver.last_outbound_had_plugins);
        assert!(driver.last_known_peer_ids.is_empty());
        assert!(driver.last_peer_plugin_hashes.is_empty());
        assert!(!driver.pending_new_peer_plugins);
        assert!(driver.last_connection_state.is_none());
        assert!(!driver.seen_peer_in_project);
        assert!(driver.last_local_identity.is_none());
        assert!(driver.last_panel_visible.is_none());
        raid_ui.read_state(|s| {
            assert!(s.chat.is_empty());
            assert_eq!(s.session_likes, 0);
            assert!(s.local_wire().events.is_empty());
            assert!(s.peers.is_empty());
        });
        raid_ui.read_draft(|d| {
            assert_eq!(d.viewing_round_for(&comp, Some(42), 1), 1);
        });

        // Same generation does not reset when calling pump's check.
        assert_eq!(driver.last_doc_generation, Some(2));
        let mut doc = Document::new(None);
        assert_eq!(doc.generation(), 0);
        // Replacing with a new project bumps generation even when untitled->untitled.
        doc.replace(bae_package::OpenedProject {
            project: bae_model::Project::new(),
            assets: bae_package::AssetLocator::default(),
        });
        assert_eq!(doc.generation(), 1);
    }

    #[test]
    fn canonical_slim_presence_avoids_overwrite_and_rearms_on_reset() {
        let raid_ui = RaidUi::new();
        let inv = PluginInventory::new(vec![PluginEntry {
            id: "com.fx/a".into(),
            name: "FX A".into(),
            kind: PluginKind::Bae,
            version: "1.0.0".into(),
        }]);
        raid_ui.mutate_state(|s| {
            s.set_local_identity("peer-a", "Alice", [255, 100, 50]);
            s.set_local_inventory(inv.clone());
        });
        let mut builder = AppBuilder::new();
        builder.insert_resource(raid_ui);
        let app = builder.build();

        let mut driver = RaidDriver {
            local_inventory: inv,
            ..Default::default()
        };
        let author = AuthorId::new("user:alice").unwrap();
        let now = Instant::now();

        // Frame 1: canonical `local_wire_value` stays slim while `should_broadcast_plugins` is true.
        let slim1 = driver.local_wire_value(&app, 10_000).unwrap();
        assert!(slim1.get("plugins").is_none());
        assert!(slim1.get("sent_ms").is_none());
        assert!(slim1.get("plugin_hash").is_some());
        assert!(driver.should_broadcast_plugins(10_000));

        let p1 = crate::collab::local_presence(
            &author,
            "Alice",
            egui::Color32::from_rgb(255, 100, 50),
            None,
            None,
            None,
            None,
            "motion",
            Some(slim1),
        );
        let mut outbound1 = p1.clone();
        driver.finalize_outbound_wire(&app, &mut outbound1.extra, 10_000, true);
        assert!(
            outbound1.extra[bae_raid::RAID_EXTRA_KEY]
                .get("plugins")
                .is_some()
        );
        assert!(driver.last_outbound_had_plugins);

        // Frame 2 (16 ms later, idle): canonical slim state matches `presence_sent` -> Keep!
        let slim2 = driver.local_wire_value(&app, 10_016).unwrap();
        let p2 = crate::collab::local_presence(
            &author,
            "Alice",
            egui::Color32::from_rgb(255, 100, 50),
            None,
            None,
            None,
            None,
            "motion",
            Some(slim2),
        );
        assert_eq!(
            crate::collab::presence_step_with_pointer(
                Some(&(p1.clone(), now)),
                &p2,
                now + Duration::from_millis(16),
                Duration::from_millis(250),
                Duration::from_millis(40),
            ),
            crate::collab::PresenceStep::Keep
        );
        assert!(!driver.should_broadcast_plugins(10_016));
        // Even past 30s while idle, hub/NAS still holds full plugins -> no redundant rebroadcast.
        assert!(!driver.should_broadcast_plugins(45_000));

        // Once a slim update goes out (e.g. pointer move), >= 30s re-arms full plugin broadcast.
        let mut outbound_slim = p2.clone();
        driver.finalize_outbound_wire(&app, &mut outbound_slim.extra, 45_040, false);
        assert!(!driver.last_outbound_had_plugins);
        assert!(driver.should_broadcast_plugins(45_080));
        driver.finalize_outbound_wire(&app, &mut outbound_slim.extra, 45_080, true);
        assert!(!driver.should_broadcast_plugins(45_120));

        // New peer joining triggers full plugins once.
        driver.pending_new_peer_plugins = true;
        assert!(driver.should_broadcast_plugins(45_160));
        driver.finalize_outbound_wire(&app, &mut outbound_slim.extra, 45_160, true);
        assert!(!driver.should_broadcast_plugins(45_200));

        // Local plugin hash change triggers full plugins once.
        driver.local_inventory = PluginInventory::new(vec![PluginEntry {
            id: "com.fx/b".into(),
            name: "FX B".into(),
            kind: PluginKind::Bae,
            version: "1.0.0".into(),
        }]);
        assert!(driver.should_broadcast_plugins(45_240));
        driver.finalize_outbound_wire(&app, &mut outbound_slim.extra, 45_240, true);
        assert!(!driver.should_broadcast_plugins(45_280));

        // `on_presence_reset` (called by `Shell::forget_presence`) immediately re-arms full send.
        driver.on_presence_reset();
        assert!(driver.should_broadcast_plugins(45_300));

        // Outbound `sent_ms` is stamped only when events are present.
        let mut extra = serde_json::Map::new();
        extra.insert(
            bae_raid::RAID_EXTRA_KEY.to_owned(),
            json!({ "v": 1, "events": [] }),
        );
        RaidDriver::stamp_wire_sent_ms(&mut extra, 50_000);
        assert!(extra[bae_raid::RAID_EXTRA_KEY].get("sent_ms").is_none());
        extra.insert(
            bae_raid::RAID_EXTRA_KEY.to_owned(),
            json!({ "v": 1, "events": [{ "seq": 1 }] }),
        );
        RaidDriver::stamp_wire_sent_ms(&mut extra, 50_000);
        assert_eq!(extra[bae_raid::RAID_EXTRA_KEY]["sent_ms"], 50_000);
        extra.insert(
            bae_raid::RAID_EXTRA_KEY.to_owned(),
            json!({ "v": 1, "events": [], "active_support": { "ticket_id": "sup-1" } }),
        );
        RaidDriver::stamp_wire_sent_ms(&mut extra, 51_000);
        assert_eq!(extra[bae_raid::RAID_EXTRA_KEY]["sent_ms"], 51_000);
    }

    #[test]
    fn classify_collab_connection_keeps_local_folder_solo_until_peer_joins() {
        let online = Some(ConnectionState::Online {
            since: Instant::now(),
        });
        let offline = Some(ConnectionState::Offline {
            retry_in: Duration::from_secs(1),
            error: "nas down".into(),
        });

        // Local saved `.bae` file/folder with 0 peers stays Solo.
        assert_eq!(
            classify_collab_connection(false, true, online.clone(), Access::Write, 0, false, false),
            (RaidConnectionState::Solo, false)
        );
        // Once any peer joins a folder project, mode latches to Connected.
        assert_eq!(
            classify_collab_connection(false, true, online.clone(), Access::Write, 1, false, false),
            (RaidConnectionState::Connected, true)
        );
        // Subsequent folder drop stays latched and surfaces Reconnecting/Offline.
        assert_eq!(
            classify_collab_connection(false, true, offline.clone(), Access::Write, 0, false, true),
            (RaidConnectionState::Reconnecting, true)
        );
        assert_eq!(
            classify_collab_connection(false, false, None, Access::Write, 0, false, true),
            (RaidConnectionState::Offline, true)
        );

        // Hub projects are always active collaboration even with 0 peers.
        assert_eq!(
            classify_collab_connection(
                true,
                true,
                Some(ConnectionState::Connecting),
                Access::Unknown,
                0,
                false,
                false
            ),
            (RaidConnectionState::Connecting, false)
        );
        assert_eq!(
            classify_collab_connection(
                true,
                true,
                Some(ConnectionState::Connecting),
                Access::Write,
                0,
                false,
                false
            ),
            (RaidConnectionState::Reconnecting, false)
        );
        assert_eq!(
            classify_collab_connection(true, true, online, Access::Write, 0, false, false),
            (RaidConnectionState::Connected, false)
        );
        assert_eq!(
            classify_collab_connection(
                true,
                true,
                Some(ConnectionState::Failed {
                    failure: bae_sync::Failure::BadToken,
                    reason: "denied".into(),
                }),
                Access::Unknown,
                0,
                false,
                false
            ),
            (RaidConnectionState::Offline, false)
        );
    }

    #[test]
    fn wire_inventory_dedups_skips_stock_adbe_and_prioritizes_stage_uses() {
        let stage = test_stage();
        let stage_uses = scan_stage_effects(&stage);
        let mut entries = vec![
            PluginEntry {
                id: "ADBE Gaussian Blur 2".into(),
                name: "Gaussian Blur".into(),
                kind: PluginKind::Aex,
                version: "1.0".into(),
            },
            PluginEntry {
                id: "RG Glow Pro".into(),
                name: String::new(),
                kind: PluginKind::Aex,
                version: String::new(),
            },
            PluginEntry {
                id: "RG Glow Pro".into(),
                name: "RG Glow Pro".into(),
                kind: PluginKind::Aex,
                version: "2.1.0".into(),
            },
        ];
        for i in 0..200 {
            entries.push(PluginEntry {
                id: format!("com.vendor/fx_{i:03}"),
                name: format!("FX {i}"),
                kind: PluginKind::Aex,
                version: "1.0.0".into(),
            });
        }
        let all = plugins::dedup_plugin_entries(entries);
        let wire = plugins::build_wire_inventory(&all, &stage_uses);
        assert!(wire.plugins.len() <= plugins::MAX_WIRE_PLUGINS);
        assert!(
            wire.plugins
                .iter()
                .any(|p| p.id == "RG Glow Pro" && p.version == "2.1.0")
        );
        assert!(!wire.plugins.iter().any(|p| p.id == "ADBE Gaussian Blur 2"));
        assert!(all.plugins.iter().any(|p| p.id == "com.vendor/fx_199"));
    }

    #[test]
    fn auto_activity_precedence_and_caution_auto_clear_on_comp_switch() {
        let comp_main = (Some(42), PrimPath::new("/comps/main").unwrap());
        let comp_renamed = (Some(42), PrimPath::new("/comps/main_renamed").unwrap());
        let comp_other = (Some(99), PrimPath::new("/comps/other").unwrap());

        let fx_key = vec!["ADBE Keylight".to_owned()];
        let afk_10s = Duration::from_secs(10);
        assert_eq!(
            activity::infer_auto_activity(
                afk_10s,
                afk_10s,
                true,
                true,
                true,
                Some(bae_ui_motion::Tool::Pen),
                &fx_key,
                true,
            ),
            AutoActivityKind::Afk
        );
        assert_eq!(
            activity::infer_auto_activity(
                Duration::from_secs(9),
                afk_10s,
                true,
                true,
                true,
                Some(bae_ui_motion::Tool::Pen),
                &fx_key,
                true,
            ),
            AutoActivityKind::Rendering
        );
        assert_eq!(
            activity::infer_auto_activity(
                Duration::ZERO,
                afk_10s,
                false,
                true,
                false,
                Some(bae_ui_motion::Tool::Pen),
                &fx_key,
                true,
            ),
            AutoActivityKind::Playing
        );
        assert_eq!(
            activity::infer_auto_activity(
                Duration::ZERO,
                afk_10s,
                false,
                false,
                true,
                Some(bae_ui_motion::Tool::Pen),
                &fx_key,
                true,
            ),
            AutoActivityKind::Playing
        );
        assert_eq!(
            activity::infer_auto_activity(
                Duration::ZERO,
                afk_10s,
                false,
                false,
                false,
                Some(bae_ui_motion::Tool::Pen),
                &[],
                false,
            ),
            AutoActivityKind::KeyingMask
        );
        assert_eq!(
            activity::infer_auto_activity(
                Duration::ZERO,
                afk_10s,
                false,
                false,
                false,
                None,
                &fx_key,
                false,
            ),
            AutoActivityKind::KeyingMask
        );
        assert_eq!(
            activity::infer_auto_activity(
                Duration::ZERO,
                afk_10s,
                false,
                false,
                false,
                Some(bae_ui_motion::Tool::TypeHorizontal),
                &[],
                false,
            ),
            AutoActivityKind::TextShape
        );
        assert_eq!(
            activity::infer_auto_activity(
                Duration::ZERO,
                afk_10s,
                false,
                false,
                false,
                None,
                &[],
                true,
            ),
            AutoActivityKind::TextShape
        );
        assert_eq!(
            activity::infer_auto_activity(
                Duration::ZERO,
                afk_10s,
                false,
                false,
                false,
                None,
                &[],
                false,
            ),
            AutoActivityKind::Adjusting
        );

        let raid_ui = RaidUi::new();
        let mut driver = RaidDriver::default();

        // Scrubbing within the same comp while not playing sets `Playing` and resets idle.
        let t0 = Instant::now();
        driver.last_user_input_at = t0;
        assert!(!driver.update_scrub_state(Some(&comp_main.1), Some(0), false, t0));
        let t_scrub = t0 + Duration::from_secs(9);
        assert!(driver.update_scrub_state(Some(&comp_main.1), Some(705_600_000), false, t_scrub));
        assert_eq!(driver.last_user_input_at, t_scrub);
        assert!(driver.update_scrub_state(
            Some(&comp_main.1),
            Some(705_600_000),
            false,
            t_scrub + Duration::from_millis(500),
        ));
        assert!(!driver.update_scrub_state(
            Some(&comp_main.1),
            Some(705_600_000),
            false,
            t_scrub + activity::SCRUB_HOLD_DURATION,
        ));
        // Switching comp or advancing during playback does not trigger scrub.
        let t_switch = t_scrub + Duration::from_secs(3);
        assert!(!driver.update_scrub_state(Some(&comp_other.1), Some(0), false, t_switch));
        assert!(!driver.update_scrub_state(Some(&comp_other.1), Some(1_000), true, t_switch));

        assert!(driver.sync_effective_status(
            &raid_ui,
            Some(&comp_main),
            AutoActivityKind::Adjusting,
            1_000,
        ));
        assert!(!driver.sync_effective_status(
            &raid_ui,
            Some(&comp_main),
            AutoActivityKind::Adjusting,
            2_000,
        ));
        raid_ui.read_state(|s| {
            let st = s.local_wire().status.as_ref().unwrap();
            assert_eq!(st.tag, "auto_adjusting");
            assert!(st.auto);
            assert!(!st.caution);
        });

        driver.manual_status = ManualStatusOverride::NeedHelp;
        assert!(driver.sync_effective_status(
            &raid_ui,
            Some(&comp_main),
            AutoActivityKind::Playing,
            3_000,
        ));
        assert!(!driver.sync_effective_status(
            &raid_ui,
            Some(&comp_main),
            AutoActivityKind::KeyingMask,
            4_000,
        ));
        raid_ui.read_state(|s| {
            let st = s.local_wire().status.as_ref().unwrap();
            assert_eq!(st.tag, STATUS_TAG_NEED_HELP);
            assert!(!st.auto);
            assert!(!st.caution);
        });

        driver.manual_status = ManualStatusOverride::CautionComp {
            ae_id: comp_main.0,
            path: comp_main.1.clone(),
        };
        assert!(driver.sync_effective_status(
            &raid_ui,
            Some(&comp_main),
            AutoActivityKind::Playing,
            5_000,
        ));
        raid_ui.read_state(|s| {
            let st = s.local_wire().status.as_ref().unwrap();
            assert!(st.caution);
            assert!(!st.auto);
            assert_eq!(st.busy_comp_ae_id, Some(42));
            assert_eq!(st.busy_comp_path.as_deref(), Some("/comps/main"));
        });

        assert!(driver.sync_effective_status(
            &raid_ui,
            Some(&comp_renamed),
            AutoActivityKind::Playing,
            6_000,
        ));
        assert!(matches!(
            driver.manual_status,
            ManualStatusOverride::CautionComp { .. }
        ));
        raid_ui.read_state(|s| {
            let st = s.local_wire().status.as_ref().unwrap();
            assert!(st.caution);
            assert_eq!(st.busy_comp_ae_id, Some(42));
            assert_eq!(st.busy_comp_path.as_deref(), Some("/comps/main_renamed"));
        });

        assert!(driver.sync_effective_status(
            &raid_ui,
            Some(&comp_other),
            AutoActivityKind::Playing,
            7_000,
        ));
        assert_eq!(driver.manual_status, ManualStatusOverride::None);
        raid_ui.read_state(|s| {
            let st = s.local_wire().status.as_ref().unwrap();
            assert_eq!(st.tag, "auto_playing");
            assert!(!st.caution);
            assert!(st.auto);
        });

        // NeedHelp still overrides auto after clearing caution.
        driver.manual_status = ManualStatusOverride::NeedHelp;
        assert!(driver.sync_effective_status(
            &raid_ui,
            Some(&comp_other),
            AutoActivityKind::Playing,
            8_000,
        ));
        raid_ui.read_state(|s| {
            let st = s.local_wire().status.as_ref().unwrap();
            assert_eq!(st.tag, STATUS_TAG_NEED_HELP);
            assert!(!st.auto);
        });

        driver.manual_status = ManualStatusOverride::None;
        assert!(driver.sync_effective_status(
            &raid_ui,
            Some(&comp_other),
            AutoActivityKind::Playing,
            9_000,
        ));
        raid_ui.read_state(|s| {
            let st = s.local_wire().status.as_ref().unwrap();
            assert_eq!(st.tag, "auto_playing");
            assert!(st.auto);
        });
    }

    #[test]
    fn manual_custom_status_persists_until_cleared() {
        let comp_main = (Some(42), PrimPath::new("/comps/main").unwrap());
        let mut doc = Document::new(None);
        let raid_ui = RaidUi::new();
        let mut driver = RaidDriver::default();
        let mut invocations = Vec::new();
        let mut chimes = Vec::new();
        let mut records_changed = false;

        let custom = StatusSlot {
            tag: "focus".into(),
            note: Some("Color pass".into()),
            busy_comp_ae_id: None,
            busy_comp_path: None,
            caution: false,
            auto: false,
            updated_ms: 1_000,
        };
        driver.apply_action(
            RaidUiAction::SetStatus {
                status: Some(custom),
            },
            &raid_ui,
            &mut doc,
            Some(&comp_main),
            "peer-a",
            "Alice",
            1_000,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );
        assert!(matches!(
            driver.manual_status,
            ManualStatusOverride::Custom(_)
        ));
        // Subsequent auto sync frames must keep the custom status instead of clobbering it.
        assert!(!driver.sync_effective_status(
            &raid_ui,
            Some(&comp_main),
            AutoActivityKind::Adjusting,
            2_000,
        ));
        raid_ui.read_state(|s| {
            let st = s.local_wire().status.as_ref().unwrap();
            assert_eq!(st.tag, "focus");
            assert!(!st.auto);
        });

        // Resetting to None restores automatic status.
        driver.apply_action(
            RaidUiAction::SetStatus { status: None },
            &raid_ui,
            &mut doc,
            Some(&comp_main),
            "peer-a",
            "Alice",
            3_000,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );
        assert!(driver.sync_effective_status(
            &raid_ui,
            Some(&comp_main),
            AutoActivityKind::Playing,
            3_000,
        ));
        raid_ui.read_state(|s| {
            let st = s.local_wire().status.as_ref().unwrap();
            assert_eq!(st.tag, "auto_playing");
            assert!(st.auto);
        });
    }

    #[test]
    fn manual_status_switches_between_caution_and_need_help_in_one_click() {
        let comp_main = (Some(42), PrimPath::new("/comps/main").unwrap());
        let mut doc = Document::new(None);
        let raid_ui = RaidUi::new();
        let mut driver = RaidDriver::default();
        let mut invocations = Vec::new();
        let mut chimes = Vec::new();
        let mut records_changed = false;

        driver.apply_action(
            RaidUiAction::SetCautionComp {
                comp: None,
                active: true,
            },
            &raid_ui,
            &mut doc,
            Some(&comp_main),
            "peer-a",
            "Alice",
            1_000,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );
        driver.sync_effective_status(
            &raid_ui,
            Some(&comp_main),
            AutoActivityKind::Adjusting,
            1_000,
        );
        raid_ui.read_state(|s| {
            let st = s.local_wire().status.as_ref().unwrap();
            assert!(st.caution);
            assert!(!st.auto);
        });

        driver.apply_action(
            RaidUiAction::SetNeedHelp(true),
            &raid_ui,
            &mut doc,
            Some(&comp_main),
            "peer-a",
            "Alice",
            2_000,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );
        assert_eq!(driver.manual_status, ManualStatusOverride::NeedHelp);
        driver.sync_effective_status(
            &raid_ui,
            Some(&comp_main),
            AutoActivityKind::Adjusting,
            2_000,
        );
        raid_ui.read_state(|s| {
            let st = s.local_wire().status.as_ref().unwrap();
            assert_eq!(st.tag, STATUS_TAG_NEED_HELP);
            assert!(!st.caution);
            assert!(!st.auto);
        });

        driver.apply_action(
            RaidUiAction::SetCautionComp {
                comp: None,
                active: true,
            },
            &raid_ui,
            &mut doc,
            Some(&comp_main),
            "peer-a",
            "Alice",
            3_000,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );
        assert!(matches!(
            driver.manual_status,
            ManualStatusOverride::CautionComp { .. }
        ));
        driver.sync_effective_status(
            &raid_ui,
            Some(&comp_main),
            AutoActivityKind::Adjusting,
            3_000,
        );
        raid_ui.read_state(|s| {
            let st = s.local_wire().status.as_ref().unwrap();
            assert!(st.caution);
            assert!(!st.auto);
        });
    }

    #[test]
    fn send_comp_chat_persists_rolling_messages_emits_comp_danmaku_and_dedups() {
        let comp = PrimPath::new("/comps/main").unwrap();
        let mut doc = Document::new(None);
        let raid_ui = RaidUi::new();
        raid_ui.mutate_state(|s| s.set_local_identity("peer-a", "Alice", [120, 200, 255]));
        let mut driver = RaidDriver::default();
        let mut invocations = Vec::new();
        let mut chimes = Vec::new();
        let mut records_changed = false;

        for i in 0..35 {
            driver.apply_action(
                RaidUiAction::SendCompChat {
                    comp_ae_id: Some(42),
                    comp_path: comp.clone(),
                    text: format!("msg {i}"),
                    anchor: None,
                },
                &raid_ui,
                &mut doc,
                None,
                "peer-a",
                "Alice",
                1_000 + i as i64 * 10,
                &mut invocations,
                &mut chimes,
                &mut records_changed,
            );
        }

        assert!(records_changed);
        assert!(invocations.is_empty());
        assert!(!doc.stage().can_undo(doc.author()));

        let entries = doc.raid_record_entries();
        let parsed = parse_entries(&entries);
        raid_ui.mutate_state(|s| s.set_records(parsed));

        let last_msg = raid_ui.read_state(|s| {
            let history = s.comp_chat_messages(&comp, Some(42));
            assert_eq!(history.len(), bae_raid::MAX_COMP_CHAT_MESSAGES);
            assert_eq!(history.first().unwrap().text, "msg 5");
            assert_eq!(history.last().unwrap().text, "msg 34");
            let bubbles =
                s.active_danmaku(bae_raid::DanmakuChannel::Comp, Some(&comp), Some(42), 2_000);
            assert!(!bubbles.is_empty());
            assert_eq!(bubbles.last().unwrap().text, "msg 34");
            assert!(s.chat.is_empty());
            history.last().unwrap().clone()
        });

        let mut wire = RaidWireV1::default();
        wire.push_event(bae_raid::EventEnvelope {
            seq: 1,
            ts_ms: 2_000,
            ttl_ms: 30_000,
            kind: bae_raid::EVENT_CHAT.into(),
            anchor: Some(Anchor {
                comp_ae_id: Some(42),
                comp_path: comp.clone(),
                layer_ae_id: None,
                layer_path: None,
                property: None,
                time_flicks: None,
                viewport_pos: None,
                zoom: None,
                follow_peer: None,
            }),
            payload: json!({
                "text": last_msg.text,
                "scope": bae_raid::CHAT_SCOPE_COMP,
                "msg_id": last_msg.id,
            }),
        });
        let dup_count = raid_ui.mutate_state(|s| {
            let before = s
                .active_danmaku(bae_raid::DanmakuChannel::Comp, Some(&comp), Some(42), 2_000)
                .len();
            let notifs = s.ingest_peers(
                &[RemotePeerInput {
                    client_id: "peer-a",
                    name: "Alice",
                    color: [120, 200, 255],
                    wire: Some(wire),
                }],
                2_000,
            );
            assert!(notifs.is_empty());
            let after = s
                .active_danmaku(bae_raid::DanmakuChannel::Comp, Some(&comp), Some(42), 2_000)
                .len();
            after - before
        });
        assert_eq!(dup_count, 0);
    }

    #[test]
    fn send_comp_chat_on_read_only_emits_danmaku_without_error_toast() {
        let comp = PrimPath::new("/comps/main").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ReadOnly.bae");
        let mut doc = Document::new(None);
        assert_eq!(
            resolve_collab_connection(&doc, false),
            (RaidConnectionState::Solo, false)
        );
        doc.save_as_folder(&path).unwrap();
        doc.share(bae_sync::ClientId::new("viewer").unwrap(), Arc::new(|| {}))
            .unwrap();
        // Local folder with zero peers remains Solo until a peer joins.
        assert_eq!(
            resolve_collab_connection(&doc, false),
            (RaidConnectionState::Solo, false)
        );
        doc.pause_link();
        assert_eq!(
            resolve_collab_connection(&doc, true),
            (RaidConnectionState::Offline, true)
        );
        doc.sharing_mut().unwrap().set_access_for_test(Access::Read);
        assert!(is_document_read_only(&doc));

        let raid_ui = RaidUi::new();
        raid_ui.mutate_state(|s| s.set_local_identity("peer-ro", "Viewer", [100, 180, 240]));
        let mut driver = RaidDriver::default();
        let mut invocations = Vec::new();
        let mut chimes = Vec::new();
        let mut records_changed = false;

        driver.apply_action(
            RaidUiAction::SendCompChat {
                comp_ae_id: Some(42),
                comp_path: comp.clone(),
                text: "ephemeral hi".into(),
                anchor: None,
            },
            &raid_ui,
            &mut doc,
            None,
            "peer-ro",
            "Viewer",
            1_000,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );

        assert!(!records_changed);
        assert!(
            invocations.is_empty(),
            "read-only comp chat must not emit error toast"
        );
        assert!(doc.raid_record_entries().is_empty());
        raid_ui.read_state(|s| {
            let bubbles =
                s.active_danmaku(bae_raid::DanmakuChannel::Comp, Some(&comp), Some(42), 1_500);
            assert_eq!(bubbles.len(), 1);
            assert_eq!(bubbles[0].text, "ephemeral hi");
        });
        doc.stop_sharing();
    }

    #[test]
    fn archive_round_and_advance_is_atomic_and_activates_v2() {
        let comp = PrimPath::new("/comps/main").unwrap();
        let mut doc = Document::new(None);
        let raid_ui = RaidUi::new();
        raid_ui.mutate_draft(|d| d.set_viewing_round(&comp, Some(42), Some(1)));
        let mut driver = RaidDriver::default();
        let mut invocations = Vec::new();
        let mut chimes = Vec::new();
        let mut records_changed = false;

        driver.apply_action(
            RaidUiAction::ArchiveRoundAndAdvance {
                comp_ae_id: Some(42),
                comp_path: comp.clone(),
                current_round: 1,
                next_label: String::new(),
            },
            &raid_ui,
            &mut doc,
            None,
            "user:lead",
            "Lead",
            5_000,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );

        assert!(records_changed);
        assert!(invocations.is_empty());
        assert_eq!(chimes, vec![ChimeKind::AllClear]);
        assert!(!doc.stage().can_undo(doc.author()));

        let parsed = parse_entries(&doc.raid_record_entries());
        raid_ui.mutate_state(|s| s.set_records(parsed));

        raid_ui.read_state(|s| {
            let rounds = s.rounds_for(&comp, Some(42));
            assert_eq!(rounds.len(), 2);
            assert_eq!(rounds[0].round, 1);
            assert!(rounds[0].archived);
            assert_eq!(rounds[0].archived_by.as_deref(), Some("user:lead"));
            assert_eq!(rounds[1].round, 2);
            assert_eq!(rounds[1].label, "V2");
            assert!(!rounds[1].archived);
            assert!(s.is_round_archived(&comp, Some(42), 1));
            assert!(!s.is_round_archived(&comp, Some(42), 2));
            assert_eq!(s.active_round_for(&comp, Some(42)), 2);
        });
        raid_ui.read_draft(|d| {
            assert_eq!(d.viewing_round_for(&comp, Some(42), 2), 2);
        });

        // Atomic failure path: if the next-round record already violates validation
        // (oversized label), neither V2 nor V3 is written.
        let mut fail_doc = Document::new(None);
        let mut fail_invs = Vec::new();
        let mut fail_chimes = Vec::new();
        let mut fail_changed = false;
        let huge_label = "x".repeat(bae_raid::MAX_RECORD_BYTES + 64);
        driver.apply_action(
            RaidUiAction::ArchiveRoundAndAdvance {
                comp_ae_id: Some(42),
                comp_path: comp.clone(),
                current_round: 1,
                next_label: huge_label,
            },
            &raid_ui,
            &mut fail_doc,
            None,
            "user:lead",
            "Lead",
            5_500,
            &mut fail_invs,
            &mut fail_chimes,
            &mut fail_changed,
        );
        assert!(!fail_changed);
        assert_eq!(fail_invs.len(), 1);
        assert!(fail_chimes.is_empty());
        assert!(
            fail_doc.raid_record_entries().is_empty(),
            "failed batch must not partially archive current round"
        );

        records_changed = false;
        driver.apply_action(
            RaidUiAction::RenameRound {
                comp_ae_id: Some(42),
                comp_path: comp.clone(),
                round: 2,
                label: "Client Review".into(),
            },
            &raid_ui,
            &mut doc,
            None,
            "user:lead",
            "Lead",
            6_000,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );
        assert!(records_changed);
        raid_ui.mutate_state(|s| s.set_records(parse_entries(&doc.raid_record_entries())));
        raid_ui.read_state(|s| {
            let rounds = s.rounds_for(&comp, Some(42));
            assert_eq!(rounds[1].label, "Client Review");
            assert!(!rounds[1].archived);
        });
    }

    #[test]
    fn mentioned_notification_and_author_fallback_avoid_raw_user() {
        let stage = test_stage();
        let anchor = Anchor::from_stage_paths(
            &stage,
            PrimPath::new("/comps/main").unwrap(),
            Some(PrimPath::new("/comps/main/layers/title").unwrap()),
            None,
            Some(1_000_000),
            None,
            None,
            None,
        );
        let (remote_invs, remote_chimes) = notices::notifications_to_notices_and_chimes(
            &[
                IncomingNotification::Like {
                    sender_name: "Alice".into(),
                    count: 3,
                },
                IncomingNotification::Mentioned {
                    record_id: "pin-1".into(),
                    by_name: "Alice".into(),
                    title: "Fix glow".into(),
                    anchor: Some(anchor.clone()),
                },
            ],
            &stage,
            24.0,
            &HashSet::new(),
            true,
        );
        assert_eq!(remote_chimes, vec![ChimeKind::Like, ChimeKind::Ping]);
        assert_eq!(remote_invs.len(), 1);
        let na = crate::ui::NoticeAction::of(&remote_invs[0].params).expect("jump action");
        assert_eq!(na.invocation.id, bae_ui::action::ids::UI_GOTO);
        assert_eq!(Anchor::from_json_value(&na.invocation.params), Some(anchor));

        let doc = Document::new(None);
        let prefs = bae_prefs::PrefsStore::new(bae_prefs::Preferences::default());
        let (_id, name, _color) = notices::resolve_local_identity(&doc, None, &prefs);
        assert!(!name.trim().is_empty());
        assert!(!name.eq_ignore_ascii_case("user"));
    }

    #[test]
    fn support_ticket_actions_sync_need_help_and_notice() {
        let stage = test_stage();
        let anchor = Anchor::from_stage_paths(
            &stage,
            PrimPath::new("/comps/main").unwrap(),
            Some(PrimPath::new("/comps/main/layers/title").unwrap()),
            None,
            Some(1_000_000),
            None,
            None,
            None,
        );
        let mut doc = Document::new(None);
        let raid_ui = RaidUi::new();
        raid_ui.mutate_state(|s| s.set_local_identity("peer-me", "Alice", [120, 200, 255]));
        let mut driver = RaidDriver::default();
        let mut invocations = Vec::new();
        let mut chimes = Vec::new();
        let mut records_changed = false;

        driver.apply_action(
            RaidUiAction::OpenSupport {
                message: "Need keying help".into(),
                anchor: anchor.clone(),
            },
            &raid_ui,
            &mut doc,
            None,
            "peer-me",
            "Alice",
            1_000,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );
        assert_eq!(driver.manual_status, ManualStatusOverride::NeedHelp);
        assert!(driver.need_help_from_support);
        let ticket_id = raid_ui.read_state(|s| {
            assert!(s.local_has_active_support());
            assert_eq!(s.active_support_tickets().len(), 1);
            s.active_support_tickets()[0].ticket_id.clone()
        });

        // Claim keeps requester in NeedHelp while recording claimer.
        driver.apply_action(
            RaidUiAction::ClaimSupport {
                ticket_id: ticket_id.clone(),
            },
            &raid_ui,
            &mut doc,
            None,
            "peer-me",
            "Alice",
            1_500,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );
        assert_eq!(driver.manual_status, ManualStatusOverride::NeedHelp);
        raid_ui.read_state(|s| {
            assert!(matches!(
                s.active_support_tickets()[0].state,
                bae_raid::SupportTicketState::Claimed { .. }
            ));
        });

        // Local CompleteSupport clears ticket and resets NeedHelp.
        driver.apply_action(
            RaidUiAction::CompleteSupport { ticket_id },
            &raid_ui,
            &mut doc,
            None,
            "peer-me",
            "Alice",
            2_000,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );
        assert_eq!(driver.manual_status, ManualStatusOverride::None);
        assert!(!driver.need_help_from_support);
        raid_ui.read_state(|s| assert!(!s.local_has_active_support()));

        // Remote Complete auto-clears ticket-owned NeedHelp.
        driver.apply_action(
            RaidUiAction::OpenSupport {
                message: "Second check".into(),
                anchor: anchor.clone(),
            },
            &raid_ui,
            &mut doc,
            None,
            "peer-me",
            "Alice",
            3_000,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );
        let ticket2 = raid_ui.read_state(|s| s.active_support_tickets()[0].ticket_id.clone());
        let mut peer_wire = RaidWireV1::default();
        peer_wire.support_actions.push(bae_raid::SupportActionWire {
            ticket_id: ticket2,
            kind: bae_raid::SupportActionKind::Complete,
            actor_name: "Bob".into(),
            ts_ms: 3_500,
        });
        raid_ui.mutate_state(|s| {
            s.ingest_peers(
                &[RemotePeerInput {
                    client_id: "peer-bob",
                    name: "Bob",
                    color: [255, 160, 80],
                    wire: Some(peer_wire),
                }],
                3_600,
            );
        });
        driver.clear_need_help_if_support_resolved(&raid_ui);
        assert_eq!(driver.manual_status, ManualStatusOverride::None);
        assert!(!driver.need_help_from_support);

        // Manual NeedHelp without a ticket is untouched by support-clear check.
        driver.apply_action(
            RaidUiAction::SetNeedHelp(true),
            &raid_ui,
            &mut doc,
            None,
            "peer-me",
            "Alice",
            4_000,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );
        driver.clear_need_help_if_support_resolved(&raid_ui);
        assert_eq!(driver.manual_status, ManualStatusOverride::NeedHelp);

        // SupportOpened notification produces Summon chime + clickable UI_GOTO notice.
        let (notice_invs, notice_chimes) = notices::notifications_to_notices_and_chimes(
            &[IncomingNotification::SupportOpened {
                ticket_id: "sup-99".into(),
                requester_name: "Bob".into(),
                message: "Check roto edge".into(),
                anchor: anchor.clone(),
            }],
            &stage,
            24.0,
            &HashSet::new(),
            true,
        );
        assert_eq!(notice_chimes, vec![ChimeKind::Summon]);
        assert_eq!(notice_invs.len(), 1);
        let na = crate::ui::NoticeAction::of(&notice_invs[0].params).expect("jump action");
        assert_eq!(na.invocation.id, bae_ui::action::ids::UI_GOTO);
        assert_eq!(Anchor::from_json_value(&na.invocation.params), Some(anchor));
    }

    #[test]
    fn stage_assignment_and_single_writer_ready_check_auto_advance() {
        let mut doc = Document::new(None);
        let raid_ui = RaidUi::new();
        raid_ui.mutate_state(|s| {
            s.set_local_identity("peer-lead", "Lead", [100, 180, 255]);
            s.ingest_peers(
                &[RemotePeerInput {
                    client_id: "peer-bob",
                    name: "Bob",
                    color: [255, 160, 80],
                    wire: None,
                }],
                1_000,
            );
        });
        let mut driver = RaidDriver::default();
        let mut invocations = Vec::new();
        let mut chimes = Vec::new();
        let mut records_changed = false;

        driver.apply_action(
            RaidUiAction::SetMemberAssignment {
                work: "  1-30  ".into(),
            },
            &raid_ui,
            &mut doc,
            None,
            "peer-lead",
            "Lead",
            1_100,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );
        assert!(records_changed);
        driver.flush_records_to_ui(&doc, &raid_ui);
        raid_ui.read_state(|s| {
            assert_eq!(s.assignment_for("peer-lead").as_deref(), Some("1-30"));
            assert_eq!(s.ready_check_unassigned_online(), vec!["Bob"]);
        });

        // Persist Bob's assignment and start ready check as Lead.
        let bob_assign = RaidRecord::new_member_assignment("peer-bob", "Bob", "31-60", 1_200);
        records_changed = false;
        driver.apply_action(
            RaidUiAction::UpsertRecord(bob_assign),
            &raid_ui,
            &mut doc,
            None,
            "peer-bob",
            "Bob",
            1_200,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );
        driver.flush_records_to_ui(&doc, &raid_ui);

        raid_ui.mutate_state(|s| {
            s.start_ready_check("Move to review", 1_300);
            s.cast_ready_vote(
                s.active_ready_check.as_ref().unwrap().check_id.clone(),
                bae_raid::ReadyVoteState::Ready,
                None,
                1_350,
            );
        });
        let check_id =
            raid_ui.read_state(|s| s.active_ready_check.as_ref().unwrap().check_id.clone());
        let bob_wire = RaidWireV1 {
            ready_vote: Some(bae_raid::ReadyVote {
                check_id: check_id.clone(),
                state: bae_raid::ReadyVoteState::Ready,
                reason: None,
                updated_ms: 1_400,
            }),
            ..Default::default()
        };
        raid_ui.mutate_state(|s| {
            s.ingest_peers(
                &[RemotePeerInput {
                    client_id: "peer-bob",
                    name: "Bob",
                    color: [255, 160, 80],
                    wire: Some(bob_wire),
                }],
                1_450,
            );
            assert!(s.ready_check_passed());
        });

        // Non-starter never writes stage advance.
        let mut advanced = false;
        assert!(!driver.maybe_auto_advance_ready_check(
            &raid_ui,
            &mut doc,
            "peer-bob",
            "Bob",
            1_500,
            &mut invocations,
            &mut advanced,
        ));
        assert!(!advanced);
        assert!(driver.last_advanced_check_id.is_none());

        // Starter advances exactly once: InProgress -> InReview.
        assert!(driver.maybe_auto_advance_ready_check(
            &raid_ui,
            &mut doc,
            "peer-lead",
            "Lead",
            1_500,
            &mut invocations,
            &mut advanced,
        ));
        assert!(advanced);
        assert_eq!(
            driver.last_advanced_check_id.as_deref(),
            Some(check_id.as_str())
        );
        driver.flush_records_to_ui(&doc, &raid_ui);
        raid_ui.read_state(|s| {
            let info = s.project_stage();
            assert_eq!(info.stage, bae_raid::ProjectStage::InReview);
            assert_eq!(info.history.last().unwrap().reason, "ready_check_passed");
        });

        // Repeating the check does not write a duplicate stage transition.
        advanced = false;
        assert!(!driver.maybe_auto_advance_ready_check(
            &raid_ui,
            &mut doc,
            "peer-lead",
            "Lead",
            1_600,
            &mut invocations,
            &mut advanced,
        ));
        assert!(!advanced);

        // Manual SetProjectStage persists Approved and appends history.
        records_changed = false;
        driver.apply_action(
            RaidUiAction::SetProjectStage {
                stage: bae_raid::ProjectStage::Approved,
                reason: "client_ok".into(),
            },
            &raid_ui,
            &mut doc,
            None,
            "peer-lead",
            "Lead",
            2_000,
            &mut invocations,
            &mut chimes,
            &mut records_changed,
        );
        assert!(records_changed);
        driver.flush_records_to_ui(&doc, &raid_ui);
        raid_ui.read_state(|s| {
            let info = s.project_stage();
            assert_eq!(info.stage, bae_raid::ProjectStage::Approved);
            assert_eq!(info.history.len(), 2);
            assert_eq!(info.history[1].reason, "client_ok");
        });

        // Final stage Approved has no next(), so no further auto-advance.
        driver.last_advanced_check_id = None;
        advanced = false;
        assert!(!driver.maybe_auto_advance_ready_check(
            &raid_ui,
            &mut doc,
            "peer-lead",
            "Lead",
            2_100,
            &mut invocations,
            &mut advanced,
        ));
        assert!(!advanced);
    }
}
