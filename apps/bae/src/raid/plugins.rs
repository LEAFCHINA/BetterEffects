//! Local plugin metadata collection, deduplication/capping, and advisory report rebuild.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use bae_app::App;
use bae_model::effect::registered_name;
use bae_raid::{PluginEntry, PluginInventory, PluginKind, StageEffectUse, build_missing_report};
use bae_raid_ui::RaidUi;

use super::RaidDriver;

/// Upper bound on plugin entries transmitted in `PresenceState.extra["raid"]`.
pub(crate) const MAX_WIRE_PLUGINS: usize = 128;

/// Collect local plugin metadata (no local paths) and all known effect match names.
///
/// Returns `(uncapped_inventory, wire_inventory, known_effects)`. The uncapped
/// inventory and `known_effects` keep advisory missing/peer-only reports 100%
/// accurate while `wire_inventory` stays deduplicated and bounded on the wire.
pub(crate) fn collect_local_plugins(
    app: &App,
    stage_uses: &[StageEffectUse],
) -> (PluginInventory, PluginInventory, HashSet<String>) {
    let mut entries = Vec::new();
    let mut known_effects = HashSet::new();

    if let Some(runtime) = app.resource::<bae_plugin::PluginRuntime>() {
        runtime.with_host(|host| {
            for loaded in host.plugins() {
                let id = loaded.id().to_owned();
                let manifest_name = loaded.package.manifest.plugin.name.trim();
                let name = if manifest_name.is_empty() {
                    id.clone()
                } else {
                    manifest_name.to_owned()
                };
                entries.push(PluginEntry {
                    id,
                    name,
                    kind: PluginKind::Bae,
                    version: loaded.package.version().to_string(),
                });
                for fx in &loaded.package.effects {
                    if !fx.def.match_name.is_empty() {
                        known_effects.insert(fx.def.match_name.clone());
                    }
                }
            }
        });
    }

    if let Some(registries) = bae_effects::registries::registries(app.resources()) {
        let aex_owner = bae_app::Owner::plugin(bae_aex::catalog::OWNER);
        let snap = registries.defs.snapshot();
        for entry in snap.iter() {
            let def = entry.item();
            if def.match_name.is_empty() {
                continue;
            }
            known_effects.insert(def.match_name.clone());
            let is_aex = def
                .plugin
                .as_ref()
                .is_some_and(|p| p.id == bae_aex::catalog::OWNER)
                || entry.owner() == &aex_owner;
            if is_aex {
                let name = if def.name.trim().is_empty() {
                    def.match_name.clone()
                } else {
                    def.name.clone()
                };
                let version = def
                    .plugin
                    .as_ref()
                    .map(|p| p.version.clone())
                    .unwrap_or_default();
                entries.push(PluginEntry {
                    id: def.match_name.clone(),
                    name,
                    kind: PluginKind::Aex,
                    version,
                });
            }
        }
    }

    if let Some(installed) = app.resource::<bae_app::InstalledEffects>() {
        for fx in installed.all(Duration::ZERO) {
            if !fx.match_name.is_empty() {
                known_effects.insert(fx.match_name);
            }
        }
    }

    if let Some(extensions) = app.resource::<Arc<crate::cep::Extensions>>() {
        for loaded in extensions.all() {
            let id = loaded.extension.id.clone();
            let name = loaded
                .extension
                .menu
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(id.as_str())
                .to_owned();
            let version = loaded
                .extension
                .version
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(loaded.bundle.version.as_str())
                .to_owned();
            entries.push(PluginEntry {
                id,
                name,
                kind: PluginKind::Cep,
                version,
            });
        }
    }

    let all_inv = dedup_plugin_entries(entries);
    let wire_inv = build_wire_inventory(&all_inv, stage_uses);
    (all_inv, wire_inv, known_effects)
}

/// Deduplicate entries by `(kind, id)`, keeping the richest non-empty metadata.
pub(crate) fn dedup_plugin_entries(entries: Vec<PluginEntry>) -> PluginInventory {
    let mut map: BTreeMap<(PluginKind, String), PluginEntry> = BTreeMap::new();
    for entry in entries {
        if entry.id.trim().is_empty() {
            continue;
        }
        let key = (entry.kind, entry.id.clone());
        map.entry(key)
            .and_modify(|existing| {
                if existing.name.trim().is_empty() && !entry.name.trim().is_empty() {
                    existing.name = entry.name.clone();
                }
                if existing.version.trim().is_empty() && !entry.version.trim().is_empty() {
                    existing.version = entry.version.clone();
                }
            })
            .or_insert(entry);
    }
    PluginInventory::new(map.into_values().collect())
}

/// Build a bounded outbound inventory prioritizing stage-used and third-party plugins.
///
/// Built-in `ADBE ` match names are skipped unless referenced directly on the stage.
pub(crate) fn build_wire_inventory(
    all_installed: &PluginInventory,
    stage_uses: &[StageEffectUse],
) -> PluginInventory {
    let mut stage_ids: HashSet<&str> = HashSet::new();
    for used in stage_uses {
        stage_ids.insert(used.match_name.as_str());
        stage_ids.insert(registered_name(&used.match_name));
        if let Some(pid) = used.plugin_id.as_deref()
            && !pid.is_empty()
            && pid != bae_aex::catalog::OWNER
        {
            stage_ids.insert(pid);
        }
    }

    let mut ranked: Vec<(u8, &PluginEntry)> = all_installed
        .plugins
        .iter()
        .filter_map(|entry| {
            let is_stage_used = stage_ids.contains(entry.id.as_str())
                || stage_ids.contains(registered_name(&entry.id))
                || bae_model::effect::whole_name(&entry.id, stage_ids.iter().copied()).is_some()
                || stage_ids.iter().any(|sid| {
                    bae_model::effect::whole_name(sid, std::iter::once(entry.id.as_str())).is_some()
                });
            if !is_stage_used && entry.kind == PluginKind::Aex && is_stock_builtin_id(&entry.id) {
                return None;
            }
            let rank = if is_stage_used {
                0
            } else if matches!(entry.kind, PluginKind::Bae | PluginKind::Cep) {
                1
            } else {
                2
            };
            Some((rank, entry))
        })
        .collect();

    ranked.sort_by(|(ra, a), (rb, b)| {
        ra.cmp(rb)
            .then_with(|| a.id.cmp(&b.id))
            .then_with(|| a.name.cmp(&b.name))
    });
    ranked.truncate(MAX_WIRE_PLUGINS);
    PluginInventory::new(ranked.into_iter().map(|(_, entry)| entry.clone()).collect())
}

pub(crate) fn rebuild_plugin_report(driver: &mut RaidDriver, raid_ui: &RaidUi) {
    let report = raid_ui.read_state(|state| {
        let peer_invs: Vec<(String, &PluginInventory)> = state
            .peers
            .values()
            .filter_map(|peer| Some((peer.name.clone(), peer.plugins.as_ref()?)))
            .collect();
        build_missing_report(
            &driver.last_stage_uses,
            &driver.local_installed_all,
            &driver.local_known_effects,
            &peer_invs,
            &state.records,
        )
    });
    raid_ui.mutate_state(|state| {
        state.set_plugin_report(report);
    });
    driver.plugin_report_dirty = false;
}

fn is_stock_builtin_id(match_name: &str) -> bool {
    match_name.starts_with("ADBE ")
}
