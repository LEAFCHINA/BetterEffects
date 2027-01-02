//! Advisory "Missing Mod Checkup" engine across stage effects, local installs, peers, and hints.
//!
//! This module is strictly read-only and advisory: it never downloads or installs anything.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use bae_model::effect::{left_out, registered_name, whole_name};
use bae_model::{PrimPath, PrimType, Stage, Value};

use crate::anchor::Anchor;
use crate::records::{
    EXTRA_DOWNLOAD_URL, EXTRA_PLUGIN_ID, EXTRA_RECOMMENDED_VERSION, RECORD_PLUGIN_HINT, RaidRecord,
    RecordState,
};
use crate::wire::{PluginEntry, PluginInventory, PluginKind};

const AEX_COMPAT_PLUGIN_ID: &str = "bae.aex-compat";

/// Unique effect match name referenced anywhere on a [`Stage`].
#[derive(Clone, Debug, PartialEq)]
pub struct StageEffectUse {
    pub match_name: String,
    pub display_name: String,
    pub plugin_id: Option<String>,
    pub plugin_version: Option<String>,
    pub comp_paths: Vec<PrimPath>,
    pub first_anchor: Anchor,
}

/// An effect required by the project that is missing locally.
#[derive(Clone, Debug, PartialEq)]
pub struct RequiredMissingPlugin {
    pub id: String,
    pub display_name: String,
    pub kind: PluginKind,
    pub expected_version: Option<String>,
    pub used_in_comps: Vec<PrimPath>,
    pub first_anchor: Anchor,
    pub installed_by_peers: Vec<String>,
    pub download_hint: Option<String>,
    pub recommended_version: Option<String>,
}

/// A plugin installed by at least one peer that is absent locally (and not required-missing).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerOnlyPlugin {
    pub entry: PluginEntry,
    pub peer_names: Vec<String>,
    pub download_hint: Option<String>,
}

/// Combined advisory report of missing required effects and peer-only plugins.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MissingPluginReport {
    pub required_missing: Vec<RequiredMissingPlugin>,
    pub peer_only: Vec<PeerOnlyPlugin>,
}

impl MissingPluginReport {
    /// Return required missing plugins used in `(comp, comp_ae_id)`.
    ///
    /// Matches against `used_in_comps` by path, falling back to `first_anchor.comp_ae_id`
    /// only when `first_anchor` belongs to the same entry (for rename tolerance before rescan)
    /// or when `used_in_comps` is empty.
    pub fn required_missing_for_comp(
        &self,
        comp: &PrimPath,
        comp_ae_id: Option<i32>,
    ) -> Vec<&RequiredMissingPlugin> {
        self.required_missing
            .iter()
            .filter(|req| {
                if req.used_in_comps.iter().any(|c| c == comp) {
                    return true;
                }
                if req.used_in_comps.is_empty() {
                    return crate::state::comp_matches(
                        req.first_anchor.comp_ae_id,
                        &req.first_anchor.comp_path,
                        comp_ae_id,
                        comp,
                    );
                }
                comp_ae_id.is_some()
                    && req.first_anchor.comp_ae_id == comp_ae_id
                    && req
                        .used_in_comps
                        .iter()
                        .any(|c| c == &req.first_anchor.comp_path)
            })
            .collect()
    }
}

/// Scan `stage` for effect instances, skipping intentionally omitted effects (`left_out`).
pub fn scan_stage_effects(stage: &Stage) -> Vec<StageEffectUse> {
    let mut grouped: BTreeMap<String, StageEffectUse> = BTreeMap::new();

    for path in stage.prims_of(&PrimType::EFFECT).iter() {
        let Some(prim) = stage.prim(path) else {
            continue;
        };
        let Some(match_name) = prim
            .value("match_name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if left_out(match_name).is_some() {
            continue;
        }
        let has_inline_def = prim
            .value(bae_model::effect::DEFINITION_ATTR)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if bae_model::effect::is_pseudo(match_name) && has_inline_def {
            continue;
        }
        let display_name = prim
            .value("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(match_name);
        let plugin_id = prim
            .value("plugin:id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let plugin_version = prim
            .value("plugin:version")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let (owning_comp, owning_layer) = owning_comp_and_layer(stage, path);
        let comp_for_anchor = owning_comp.clone().unwrap_or_else(PrimPath::root);

        if let Some(entry) = grouped.get_mut(match_name) {
            if let Some(comp) = owning_comp
                && !entry.comp_paths.contains(&comp)
            {
                entry.comp_paths.push(comp);
            }
            if entry.plugin_id.is_none() {
                entry.plugin_id = plugin_id;
            }
            if entry.plugin_version.is_none() {
                entry.plugin_version = plugin_version;
            }
        } else {
            let anchor = Anchor::from_stage_paths(
                stage,
                comp_for_anchor,
                owning_layer,
                Some(match_name.to_owned()),
                None,
                None,
                None,
                None,
            );
            let comp_paths = owning_comp.into_iter().collect();
            grouped.insert(
                match_name.to_owned(),
                StageEffectUse {
                    match_name: match_name.to_owned(),
                    display_name: display_name.to_owned(),
                    plugin_id,
                    plugin_version,
                    comp_paths,
                    first_anchor: anchor,
                },
            );
        }
    }

    grouped.into_values().collect()
}

/// Build an advisory [`MissingPluginReport`] comparing stage effects and peers against local state.
pub fn build_missing_report(
    stage_uses: &[StageEffectUse],
    local_installed: &PluginInventory,
    local_known_effects: &HashSet<String>,
    peer_inventories: &[(String, &PluginInventory)],
    records: &[RaidRecord],
) -> MissingPluginReport {
    let hints = collect_hints(records);
    let mut missing_by_id: BTreeMap<String, RequiredMissingPlugin> = BTreeMap::new();
    let mut missing_ids: HashSet<String> = HashSet::new();

    for used in stage_uses {
        if is_effect_known(&used.match_name, local_known_effects) {
            continue;
        }
        let id = missing_plugin_id(used);
        missing_ids.insert(id.clone());
        missing_ids.insert(used.match_name.clone());

        let mut peer_names = BTreeSet::new();
        let mut peer_kind = None;
        for (peer_name, inv) in peer_inventories {
            if let Some(entry) = inv.plugins.iter().find(|e| {
                e.id == id
                    || e.id == used.match_name
                    || (used.plugin_id.as_deref() != Some(AEX_COMPAT_PLUGIN_ID)
                        && used.plugin_id.as_deref() == Some(e.id.as_str()))
            }) {
                peer_names.insert(peer_name.clone());
                if peer_kind.is_none() {
                    peer_kind = Some(entry.kind);
                }
            }
        }
        let hint = lookup_hint(&hints, &id)
            .or_else(|| lookup_hint(&hints, &used.match_name))
            .or_else(|| {
                used.plugin_id
                    .as_deref()
                    .filter(|pid| *pid != AEX_COMPAT_PLUGIN_ID)
                    .and_then(|pid| lookup_hint(&hints, pid))
            });
        let kind = peer_kind.unwrap_or_else(|| infer_plugin_kind(used));

        if let Some(existing) = missing_by_id.get_mut(&id) {
            for comp in &used.comp_paths {
                if !existing.used_in_comps.contains(comp) {
                    existing.used_in_comps.push(comp.clone());
                }
            }
            for peer in peer_names {
                if !existing.installed_by_peers.contains(&peer) {
                    existing.installed_by_peers.push(peer);
                }
            }
            existing.installed_by_peers.sort();
            if existing.expected_version.is_none() {
                existing.expected_version = used.plugin_version.clone();
            }
            if existing.download_hint.is_none() {
                existing.download_hint = hint.and_then(|h| h.download_hint.clone());
            }
            if existing.recommended_version.is_none() {
                existing.recommended_version = hint.and_then(|h| h.recommended_version.clone());
            }
        } else {
            missing_by_id.insert(
                id.clone(),
                RequiredMissingPlugin {
                    id,
                    display_name: used.display_name.clone(),
                    kind,
                    expected_version: used.plugin_version.clone(),
                    used_in_comps: used.comp_paths.clone(),
                    first_anchor: used.first_anchor.clone(),
                    installed_by_peers: peer_names.into_iter().collect(),
                    download_hint: hint.and_then(|h| h.download_hint.clone()),
                    recommended_version: hint.and_then(|h| h.recommended_version.clone()),
                },
            );
        }
    }

    let local_keys: HashSet<(PluginKind, &str)> = local_installed
        .plugins
        .iter()
        .map(|e| (e.kind, e.id.as_str()))
        .collect();
    let mut peer_only_map: BTreeMap<(PluginKind, String), (PluginEntry, BTreeSet<String>)> =
        BTreeMap::new();
    for (peer_name, inv) in peer_inventories {
        for entry in &inv.plugins {
            if local_keys.contains(&(entry.kind, entry.id.as_str()))
                || missing_ids.contains(&entry.id)
            {
                continue;
            }
            peer_only_map
                .entry((entry.kind, entry.id.clone()))
                .and_modify(|(_, peers)| {
                    peers.insert(peer_name.clone());
                })
                .or_insert_with(|| {
                    let mut peers = BTreeSet::new();
                    peers.insert(peer_name.clone());
                    (entry.clone(), peers)
                });
        }
    }
    let peer_only = peer_only_map
        .into_values()
        .map(|(entry, peers)| {
            let download_hint =
                lookup_hint(&hints, &entry.id).and_then(|h| h.download_hint.clone());
            PeerOnlyPlugin {
                entry,
                peer_names: peers.into_iter().collect(),
                download_hint,
            }
        })
        .collect();

    MissingPluginReport {
        required_missing: missing_by_id.into_values().collect(),
        peer_only,
    }
}

/// Return effects missing locally in `next` that were not already missing in `prev`.
pub fn detect_newly_missing_effects(
    prev: &[StageEffectUse],
    next: &[StageEffectUse],
    local_known_effects: &HashSet<String>,
) -> Vec<StageEffectUse> {
    let prev_missing: HashSet<&str> = prev
        .iter()
        .filter(|u| !is_effect_known(&u.match_name, local_known_effects))
        .map(|u| u.match_name.as_str())
        .collect();

    next.iter()
        .filter(|u| {
            !is_effect_known(&u.match_name, local_known_effects)
                && !prev_missing.contains(u.match_name.as_str())
        })
        .cloned()
        .collect()
}

fn owning_comp_and_layer(stage: &Stage, path: &PrimPath) -> (Option<PrimPath>, Option<PrimPath>) {
    let mut comp = None;
    let mut layer = None;
    for anc in path.ancestors() {
        if anc.is_root() {
            break;
        }
        match stage.prim(&anc).and_then(|v| v.prim_type()) {
            Some(t) if *t == PrimType::LAYER && layer.is_none() => layer = Some(anc),
            Some(t) if *t == PrimType::COMP && comp.is_none() => {
                comp = Some(anc);
                break;
            }
            _ => {}
        }
    }
    (comp, layer)
}

/// Return whether `match_name` is satisfied by `local_known_effects`, matching
/// exact names, AE-registered names, or truncated 31-byte prefixes.
pub fn is_effect_known(match_name: &str, local_known_effects: &HashSet<String>) -> bool {
    if local_known_effects.contains(match_name) {
        return true;
    }
    let reg = registered_name(match_name);
    if local_known_effects.contains(reg) {
        return true;
    }
    whole_name(match_name, local_known_effects.iter().map(String::as_str)).is_some()
}

fn missing_plugin_id(used: &StageEffectUse) -> String {
    match used.plugin_id.as_deref() {
        Some(pid) if pid != AEX_COMPAT_PLUGIN_ID => pid.to_owned(),
        _ => used.match_name.clone(),
    }
}

fn infer_plugin_kind(used: &StageEffectUse) -> PluginKind {
    match used.plugin_id.as_deref() {
        Some(AEX_COMPAT_PLUGIN_ID) => PluginKind::Aex,
        Some(pid) if pid.starts_with("cep.") => PluginKind::Cep,
        Some(_) => PluginKind::Bae,
        None if used.match_name.contains('/') => PluginKind::Bae,
        None => PluginKind::Aex,
    }
}

#[derive(Clone)]
struct PluginHintInfo {
    updated_ms: i64,
    download_hint: Option<String>,
    recommended_version: Option<String>,
}

fn collect_hints(records: &[RaidRecord]) -> HashMap<String, PluginHintInfo> {
    let mut hints: HashMap<String, PluginHintInfo> = HashMap::new();
    for rec in records {
        if rec.kind != RECORD_PLUGIN_HINT || rec.state == RecordState::Archived {
            continue;
        }
        let Some(plugin_id) = rec
            .extra
            .get(EXTRA_PLUGIN_ID)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let download_hint = rec
            .extra
            .get(EXTRA_DOWNLOAD_URL)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let body = rec.body.trim();
                (!body.is_empty()).then_some(body)
            })
            .map(str::to_owned);
        let recommended_version = rec
            .extra
            .get(EXTRA_RECOMMENDED_VERSION)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let info = PluginHintInfo {
            updated_ms: rec.updated_ms,
            download_hint,
            recommended_version,
        };
        match hints.get(plugin_id) {
            Some(prev) if prev.updated_ms > info.updated_ms => {}
            _ => {
                hints.insert(plugin_id.to_owned(), info);
            }
        }
    }
    hints
}

fn lookup_hint<'a>(
    hints: &'a HashMap<String, PluginHintInfo>,
    id: &str,
) -> Option<&'a PluginHintInfo> {
    hints.get(id).or_else(|| hints.get(registered_name(id)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bae_model::{AE_ID, AuthorId, Op, Specifier};

    fn author() -> AuthorId {
        AuthorId::new("user:test").unwrap()
    }

    fn p(s: &str) -> PrimPath {
        PrimPath::new(s).unwrap()
    }

    fn add_effect(
        stage: &mut Stage,
        path: &str,
        match_name: &str,
        name: &str,
        plugin_id: Option<&str>,
        plugin_version: Option<&str>,
    ) {
        stage
            .transact(&author(), "add_fx", |tx| {
                tx.apply(Op::CreatePrim {
                    path: p(path),
                    specifier: Specifier::Def,
                    prim_type: Some(PrimType::EFFECT),
                    index: None,
                })?;
                tx.apply(Op::SetValue {
                    path: p(path),
                    attr: "match_name".into(),
                    value: Some(Value::String(match_name.into())),
                })?;
                tx.apply(Op::SetValue {
                    path: p(path),
                    attr: "name".into(),
                    value: Some(Value::String(name.into())),
                })?;
                if let Some(pid) = plugin_id {
                    tx.apply(Op::SetValue {
                        path: p(path),
                        attr: "plugin:id".into(),
                        value: Some(Value::String(pid.into())),
                    })?;
                }
                if let Some(ver) = plugin_version {
                    tx.apply(Op::SetValue {
                        path: p(path),
                        attr: "plugin:version".into(),
                        value: Some(Value::String(ver.into())),
                    })?;
                }
                Ok::<_, bae_model::ModelError>(())
            })
            .unwrap();
    }

    fn make_stage_with_effects() -> Stage {
        let mut stage = Stage::new();
        stage
            .transact(&author(), "setup", |tx| {
                for (path, ty) in [
                    ("/comps", PrimType::FOLDER),
                    ("/comps/main", PrimType::COMP),
                    ("/comps/main/layers", PrimType::FOLDER),
                    ("/comps/main/layers/bg", PrimType::LAYER),
                    ("/comps/main/layers/bg/effects", PrimType::FOLDER),
                ] {
                    tx.apply(Op::CreatePrim {
                        path: p(path),
                        specifier: Specifier::Def,
                        prim_type: Some(ty),
                        index: None,
                    })?;
                }
                tx.apply(Op::SetValue {
                    path: p("/comps/main"),
                    attr: AE_ID.into(),
                    value: Some(Value::Int(1)),
                })?;
                tx.apply(Op::SetValue {
                    path: p("/comps/main/layers/bg"),
                    attr: AE_ID.into(),
                    value: Some(Value::Int(2)),
                })
            })
            .unwrap();

        add_effect(
            &mut stage,
            "/comps/main/layers/bg/effects/c4d",
            "CINEMA 4D Effect",
            "Cineware",
            None,
            None,
        );
        add_effect(
            &mut stage,
            "/comps/main/layers/bg/effects/blur",
            "ADBE Gaussian Blur 2",
            "Gaussian Blur",
            None,
            None,
        );
        // Truncated 31-byte AE match_name for a known full BAE plugin name.
        add_effect(
            &mut stage,
            "/comps/main/layers/bg/effects/trunc",
            "com.vendor.very.long.pkg/super_",
            "Super FX",
            Some("com.vendor.very.long.pkg"),
            Some("1.0.0"),
        );
        add_effect(
            &mut stage,
            "/comps/main/layers/bg/effects/glow",
            "RG Glow Pro",
            "RG Glow Pro",
            Some("bae.aex-compat"),
            Some("2.3.1"),
        );
        stage
    }

    #[test]
    fn scan_report_truncation_hints_and_newly_missing() {
        let mut stage = make_stage_with_effects();
        let uses = scan_stage_effects(&stage);
        // CINEMA 4D Effect is skipped via `left_out`.
        assert_eq!(uses.len(), 3);
        assert!(uses.iter().all(|u| u.match_name != "CINEMA 4D Effect"));

        let local_known: HashSet<String> = [
            "ADBE Gaussian Blur 2".to_owned(),
            "com.vendor.very.long.pkg/super_long_effect_name".to_owned(),
        ]
        .into_iter()
        .collect();
        let local_installed = PluginInventory::new(vec![PluginEntry {
            id: "com.local.only".into(),
            name: "Local".into(),
            kind: PluginKind::Bae,
            version: "1.0.0".into(),
        }]);
        let peer_inv = PluginInventory::new(vec![
            PluginEntry {
                id: "RG Glow Pro".into(),
                name: "RG Glow Pro".into(),
                kind: PluginKind::Aex,
                version: "2.3.1".into(),
            },
            PluginEntry {
                id: "cep.cool.panel".into(),
                name: "Cool Panel".into(),
                kind: PluginKind::Cep,
                version: "0.9.0".into(),
            },
        ]);
        let records = vec![
            RaidRecord::new_plugin_hint(
                "RG Glow Pro",
                "RG Glow Pro",
                "https://vendor.invalid/rg-glow",
                Some("2.4.0".into()),
                "user:lead",
                100,
            ),
            RaidRecord::new_plugin_hint(
                "cep.cool.panel",
                "Cool Panel",
                "https://vendor.invalid/cool-panel",
                None,
                "user:lead",
                100,
            ),
        ];

        let report = build_missing_report(
            &uses,
            &local_installed,
            &local_known,
            &[("Alice".into(), &peer_inv)],
            &records,
        );
        assert_eq!(report.required_missing.len(), 1);
        let req = &report.required_missing[0];
        assert_eq!(req.id, "RG Glow Pro");
        assert_eq!(req.kind, PluginKind::Aex);
        assert_eq!(req.installed_by_peers, vec!["Alice"]);
        assert_eq!(
            req.download_hint.as_deref(),
            Some("https://vendor.invalid/rg-glow")
        );
        assert_eq!(req.recommended_version.as_deref(), Some("2.4.0"));
        assert_eq!(req.used_in_comps, vec![p("/comps/main")]);

        assert_eq!(report.peer_only.len(), 1);
        assert_eq!(report.peer_only[0].entry.id, "cep.cool.panel");
        assert_eq!(report.peer_only[0].peer_names, vec!["Alice"]);
        assert_eq!(
            report.peer_only[0].download_hint.as_deref(),
            Some("https://vendor.invalid/cool-panel")
        );

        // Adding another missing effect triggers detect_newly_missing_effects only for the new one.
        add_effect(
            &mut stage,
            "/comps/main/layers/bg/effects/spark",
            "com.fx/spark",
            "Spark",
            Some("com.fx"),
            None,
        );
        let next_uses = scan_stage_effects(&stage);
        let newly_missing = detect_newly_missing_effects(&uses, &next_uses, &local_known);
        assert_eq!(newly_missing.len(), 1);
        assert_eq!(newly_missing[0].match_name, "com.fx/spark");
    }

    #[test]
    fn scan_skips_inline_pseudo_effects_only() {
        let mut stage = make_stage_with_effects();
        add_effect(
            &mut stage,
            "/comps/main/layers/bg/effects/pseudo_inline",
            "Pseudo/Controls",
            "Controls",
            None,
            None,
        );
        stage
            .transact(&author(), "add_pseudo_def", |tx| {
                tx.apply(Op::SetValue {
                    path: p("/comps/main/layers/bg/effects/pseudo_inline"),
                    attr: bae_model::effect::DEFINITION_ATTR.into(),
                    value: Some(Value::String("{\"match_name\":\"Pseudo/Controls\"}".into())),
                })
            })
            .unwrap();
        add_effect(
            &mut stage,
            "/comps/main/layers/bg/effects/pseudo_missing",
            "Pseudo/Missing",
            "Missing Pseudo",
            None,
            None,
        );
        let uses = scan_stage_effects(&stage);
        assert!(uses.iter().all(|u| u.match_name != "Pseudo/Controls"));
        assert!(uses.iter().any(|u| u.match_name == "Pseudo/Missing"));
    }

    #[test]
    fn required_missing_for_comp_filters_by_path_and_renamed_ae_id() {
        let comp_a = p("/comps/main");
        let comp_a_renamed = p("/comps/main_renamed");
        let comp_b = p("/comps/title");
        let comp_c = p("/comps/clean");
        let mk_anchor = |path: &PrimPath, ae_id: Option<i32>| Anchor {
            comp_ae_id: ae_id,
            comp_path: path.clone(),
            layer_ae_id: None,
            layer_path: None,
            property: None,
            time_flicks: None,
            viewport_pos: None,
            zoom: None,
            follow_peer: None,
        };
        let report = MissingPluginReport {
            required_missing: vec![
                RequiredMissingPlugin {
                    id: "fx.a".into(),
                    display_name: "FX A".into(),
                    kind: PluginKind::Aex,
                    expected_version: Some("1.0".into()),
                    used_in_comps: vec![comp_a.clone()],
                    first_anchor: mk_anchor(&comp_a, Some(10)),
                    installed_by_peers: Vec::new(),
                    download_hint: None,
                    recommended_version: None,
                },
                RequiredMissingPlugin {
                    id: "fx.b".into(),
                    display_name: "FX B".into(),
                    kind: PluginKind::Aex,
                    expected_version: None,
                    used_in_comps: vec![comp_b.clone()],
                    first_anchor: mk_anchor(&comp_b, Some(20)),
                    installed_by_peers: Vec::new(),
                    download_hint: None,
                    recommended_version: None,
                },
                RequiredMissingPlugin {
                    id: "fx.empty".into(),
                    display_name: "FX Empty".into(),
                    kind: PluginKind::Bae,
                    expected_version: None,
                    used_in_comps: Vec::new(),
                    first_anchor: mk_anchor(&comp_b, Some(20)),
                    installed_by_peers: Vec::new(),
                    download_hint: None,
                    recommended_version: None,
                },
                RequiredMissingPlugin {
                    id: "fx.mismatched".into(),
                    display_name: "FX Mismatched".into(),
                    kind: PluginKind::Aex,
                    expected_version: None,
                    used_in_comps: vec![comp_b.clone()],
                    first_anchor: mk_anchor(&comp_a, Some(10)),
                    installed_by_peers: Vec::new(),
                    download_hint: None,
                    recommended_version: None,
                },
            ],
            peer_only: Vec::new(),
        };

        let a_ids: Vec<&str> = report
            .required_missing_for_comp(&comp_a, Some(10))
            .into_iter()
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(a_ids, vec!["fx.a"]);

        let a_renamed_ids: Vec<&str> = report
            .required_missing_for_comp(&comp_a_renamed, Some(10))
            .into_iter()
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(a_renamed_ids, vec!["fx.a"]);

        let b_ids: Vec<&str> = report
            .required_missing_for_comp(&comp_b, Some(20))
            .into_iter()
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(b_ids, vec!["fx.b", "fx.empty", "fx.mismatched"]);

        assert!(
            report
                .required_missing_for_comp(&comp_c, Some(30))
                .is_empty()
        );
        assert!(report.required_missing_for_comp(&comp_c, None).is_empty());
    }
}
