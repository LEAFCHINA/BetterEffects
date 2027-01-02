//! Remote peer presence ingestion, shell notice formatting, chimes, and identity resolution.

use std::collections::{BTreeMap, HashSet};

use bae_app::App;
use bae_model::Stage;
use bae_raid::plugins::is_effect_known;
use bae_raid::{
    Anchor, IncomingNotification, RaidState, RaidWireV1, ReadyVoteState, RemotePeerInput,
};
use bae_raid_ui::{ChimeKind, RaidUi, play_chime};
use bae_sync::PeerPresence;
use bae_ui::Invocation;
use bae_ui::action::ids;
use serde_json::json;

use crate::document::Document;
use crate::i18n::tr;

use super::activity::active_comp_fps;
use super::{COLLABORATORS_PANEL, RaidDriver, unix_now_ms};

/// Ingest raw [`PeerPresence`] entries (before `collaborator()` drops `extra`).
pub(crate) fn ingest_remote_peers(
    driver: &mut RaidDriver,
    peers: &[PeerPresence],
    app: &App,
    stage: &Stage,
    local_client_id: Option<&bae_sync::ClientId>,
    fallback_author: &str,
) -> Vec<Invocation> {
    let Some(raid_ui) = app.resource::<RaidUi>() else {
        return Vec::new();
    };
    let now_ms = unix_now_ms();
    let owned: Vec<(String, String, [u8; 3], Option<RaidWireV1>)> = peers
        .iter()
        .map(|peer| {
            let id = peer.client.as_str().to_owned();
            let name = if !peer.state.name.is_empty() {
                peer.state.name.clone()
            } else {
                peer.state
                    .user
                    .as_ref()
                    .map(|u| u.as_str().trim_start_matches("user:").to_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| id.clone())
            };
            let wire = RaidWireV1::decode_from_extra(&peer.state.extra);
            (id, name, peer.state.color, wire)
        })
        .collect();

    // Detect newly joined peers so our next presence publish attaches full plugins,
    // and latch folder collaboration mode once any peer is seen in this project.
    if !owned.is_empty() {
        driver.seen_peer_in_project = true;
    }
    let gained_peer = owned
        .iter()
        .any(|(id, _, _, _)| !driver.last_known_peer_ids.contains(id));
    driver.last_known_peer_ids = owned.iter().map(|(id, _, _, _)| id.clone()).collect();
    if gained_peer {
        driver.pending_new_peer_plugins = true;
    }

    let inputs: Vec<RemotePeerInput<'_>> = owned
        .iter()
        .map(|(id, name, color, wire)| RemotePeerInput {
            client_id: id.as_str(),
            name: name.as_str(),
            color: *color,
            wire: wire.clone(),
        })
        .collect();

    let local_id = local_client_id
        .map(|c| c.as_str().to_owned())
        .unwrap_or_else(|| fallback_author.to_owned());

    let (notifications, all_clear_id, next_hashes) = raid_ui.mutate_state(|state| {
        let notifs = state.ingest_peers(&inputs, now_ms);
        let all_clear =
            should_fire_all_clear(state, &local_id, driver.last_ready_all_clear_id.as_deref())
                .then(|| {
                    state
                        .active_ready_check
                        .as_ref()
                        .map(|c| c.check_id.clone())
                })
                .flatten();
        // Read merged peer plugin hashes (preserved across slim ticks without `plugins`).
        let hashes: BTreeMap<String, u64> = state
            .peers
            .iter()
            .filter_map(|(id, peer)| Some((id.clone(), peer.plugins.as_ref()?.hash)))
            .collect();
        (notifs, all_clear, hashes)
    });
    if let Some(check_id) = all_clear_id {
        driver.last_ready_all_clear_id = Some(check_id);
        play_chime(ChimeKind::AllClear);
    }
    driver.clear_need_help_if_support_resolved(raid_ui);

    if next_hashes != driver.last_peer_plugin_hashes {
        driver.last_peer_plugin_hashes = next_hashes;
        driver.plugin_report_dirty = true;
        super::plugins::rebuild_plugin_report(driver, raid_ui);
    }

    let fps = active_comp_fps(app, stage);
    let toast_on_ping = bae_raid::current_raid_prefs().toast_on_ping;
    let (invocations, chimes) = notifications_to_notices_and_chimes(
        &notifications,
        stage,
        fps,
        &driver.local_known_effects,
        toast_on_ping,
    );
    for chime in chimes {
        play_chime(chime);
    }
    invocations
}

/// Convert newly ingested remote events into clickable shell notices and chime cues.
pub(crate) fn notifications_to_notices_and_chimes(
    notifications: &[IncomingNotification],
    stage: &Stage,
    fps: f64,
    local_known_effects: &HashSet<String>,
    toast_on_ping: bool,
) -> (Vec<Invocation>, Vec<ChimeKind>) {
    let mut invocations = Vec::new();
    let mut chimes = Vec::new();

    for notif in notifications {
        match notif {
            IncomingNotification::Ping(ping) => {
                if toast_on_ping {
                    let chip = ping.anchor.format_chip(stage, fps);
                    let text = if ping.label.trim().is_empty() {
                        format!("{} · {chip}", ping.author_name)
                    } else {
                        format!("{} · {} ({chip})", ping.author_name, ping.label.trim())
                    };
                    invocations.push(notice_invocation(
                        text,
                        Some(tr("Go")),
                        Some(ping.anchor.to_goto_invocation()),
                    ));
                }
                chimes.push(ChimeKind::Ping);
            }
            IncomingNotification::Chat(msg) => {
                let text = format!("{}: {}", msg.author_name, msg.text);
                let (label, action) = match &msg.anchor {
                    Some(anchor) => (Some(tr("Go")), Some(anchor.to_goto_invocation())),
                    None => (None, None),
                };
                invocations.push(notice_invocation(text, label, action));
                chimes.push(ChimeKind::Mention);
            }
            IncomingNotification::ReadyCheck(check) => {
                let text = if check.prompt.trim().is_empty() {
                    tr("{name} started a ready check").replace("{name}", &check.starter_name)
                } else {
                    format!(
                        "{}: {}",
                        tr("{name} started a ready check").replace("{name}", &check.starter_name),
                        check.prompt.trim()
                    )
                };
                invocations.push(notice_invocation(
                    text,
                    Some(tr("Open panel")),
                    Some(Invocation::with_params(
                        ids::SHOW_PANEL,
                        json!({ "panel": COLLABORATORS_PANEL, "raid_tab": 1 }),
                    )),
                ));
                chimes.push(ChimeKind::ReadyCheck);
            }
            IncomingNotification::Summon(summon) => {
                let chip = summon.anchor.format_chip(stage, fps);
                let text = if summon.message.trim().is_empty() {
                    tr("{name} summoned party ({chip})")
                        .replace("{name}", &summon.author_name)
                        .replace("{chip}", &chip)
                } else {
                    format!(
                        "{} · {}",
                        tr("{name} summoned party ({chip})")
                            .replace("{name}", &summon.author_name)
                            .replace("{chip}", &chip),
                        summon.message.trim()
                    )
                };
                invocations.push(notice_invocation(
                    text,
                    Some(tr("Go")),
                    Some(summon.anchor.to_goto_invocation()),
                ));
                chimes.push(ChimeKind::Summon);
            }
            IncomingNotification::MissingPluginAlert {
                author_name,
                match_name,
                display_name,
                anchor,
                ..
            } => {
                if is_effect_known(match_name, local_known_effects) {
                    continue;
                }
                let text = tr("{name} used missing effect: {effect}")
                    .replace("{name}", author_name)
                    .replace("{effect}", display_name);
                let action = anchor
                    .as_ref()
                    .map(Anchor::to_goto_invocation)
                    .unwrap_or_else(|| {
                        Invocation::with_params(
                            ids::SHOW_PANEL,
                            json!({ "panel": COLLABORATORS_PANEL, "raid_tab": 0 }),
                        )
                    });
                let label = if anchor.is_some() {
                    tr("Go")
                } else {
                    tr("Open panel")
                };
                invocations.push(notice_invocation(text, Some(label), Some(action)));
                chimes.push(ChimeKind::MissingPlugin);
            }
            IncomingNotification::SupportOpened {
                requester_name,
                message,
                anchor,
                ..
            } => {
                let chip = anchor.format_chip(stage, fps);
                let trimmed = message.trim();
                let text = if trimmed.is_empty() {
                    tr("{name} requested support ({chip})")
                        .replace("{name}", requester_name)
                        .replace("{chip}", &chip)
                } else {
                    format!(
                        "{} · {}",
                        tr("{name} requested support ({chip})")
                            .replace("{name}", requester_name)
                            .replace("{chip}", &chip),
                        trimmed
                    )
                };
                invocations.push(notice_invocation(
                    text,
                    Some(tr("Go")),
                    Some(anchor.to_goto_invocation()),
                ));
                chimes.push(ChimeKind::Summon);
            }
            IncomingNotification::Mentioned {
                by_name,
                title,
                anchor,
                ..
            } => {
                let trimmed = title.trim();
                let base = tr("{name} mentioned you").replace("{name}", by_name);
                let text = if trimmed.is_empty() {
                    base
                } else {
                    format!("{base}: {trimmed}")
                };
                let (label, action) = match anchor {
                    Some(a) => (Some(tr("Go")), Some(a.to_goto_invocation())),
                    None => (None, None),
                };
                invocations.push(notice_invocation(text, label, action));
                chimes.push(ChimeKind::Ping);
            }
            IncomingNotification::Like { .. } => {
                chimes.push(ChimeKind::Like);
            }
        }
    }

    (invocations, chimes)
}

/// Build a `ui.notice` invocation with an optional clickable action link.
pub(crate) fn notice_invocation(
    text: String,
    action_label: Option<&str>,
    action_inv: Option<Invocation>,
) -> Invocation {
    let mut params = json!({ "text": text });
    if let (Some(label), Some(inv)) = (action_label, action_inv) {
        params["action"] = json!({
            "label": label,
            "id": inv.id,
            "params": inv.params,
        });
    }
    Invocation::with_params(ids::NOTICE, params)
}

pub(crate) fn should_fire_all_clear(
    state: &RaidState,
    local_id: &str,
    last_fired_id: Option<&str>,
) -> bool {
    let Some(check) = &state.active_ready_check else {
        return false;
    };
    if state.peers.is_empty() || last_fired_id == Some(check.check_id.as_str()) {
        return false;
    }
    let local_ready = check
        .votes
        .get(local_id)
        .is_some_and(|v| v.state == ReadyVoteState::Ready);
    let peers_ready = state.peers.keys().all(|peer_id| {
        check
            .votes
            .get(peer_id)
            .is_some_and(|v| v.state == ReadyVoteState::Ready)
    });
    local_ready && peers_ready
}

pub(crate) fn resolve_local_identity(
    document: &Document,
    collab_client: Option<&bae_sync::ClientId>,
    prefs: &bae_prefs::PrefsStore,
) -> (String, String, [u8; 3]) {
    let chosen = prefs
        .current()
        .str(bae_prefs::keys::COLLABORATOR_NAME)
        .trim()
        .to_owned();
    let doc_name = document
        .author()
        .as_str()
        .trim_start_matches("user:")
        .trim();
    let name = if !chosen.is_empty() {
        chosen
    } else if !doc_name.is_empty() && !doc_name.eq_ignore_ascii_case("user") {
        doc_name.to_owned()
    } else {
        std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| tr("Me").to_owned())
    };
    match collab_client {
        Some(client) => {
            let color = crate::collab::color_of(client);
            (
                client.as_str().to_owned(),
                name,
                [color.r(), color.g(), color.b()],
            )
        }
        None => (document.author().as_str().to_owned(), name, [86, 166, 245]),
    }
}
