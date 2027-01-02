//! Universal rename-resilient project anchors and viewport jump payloads.

use bae_actions::Invocation;
use bae_actions::ids::UI_GOTO;
use bae_model::{FrameRate, PrimPath, PrimType, Stage, Time, Value};
use serde::{Deserialize, Serialize};

const LAYERS_FOLDER: &str = "layers";

/// A deep link to a composition, optional layer/property, time, and viewport point.
///
/// Stores AE numeric ids (`Stage::ae_id`) alongside `PrimPath`s so links survive
/// renames and reordering while falling back to paths when ids are absent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Anchor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comp_ae_id: Option<i32>,
    pub comp_path: PrimPath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_ae_id: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_path: Option<PrimPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_flicks: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport_pos: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_peer: Option<String>,
}

/// Pending viewer camera jump consumed by the composition viewer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewportJump {
    pub comp: PrimPath,
    pub pos: [f64; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f32>,
}

/// An [`Anchor`] resolved against a live [`Stage`].
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedAnchor {
    pub comp: PrimPath,
    pub layer: Option<PrimPath>,
    pub property: Option<String>,
    pub time_flicks: Option<i64>,
    pub viewport_pos: Option<[f64; 2]>,
    pub zoom: Option<f32>,
    pub follow_peer: Option<String>,
}

impl ResolvedAnchor {
    /// Convert this resolved anchor's viewport coordinates into a [`ViewportJump`].
    pub fn viewport_jump(&self) -> Option<ViewportJump> {
        let pos = self.viewport_pos?;
        Some(ViewportJump {
            comp: self.comp.clone(),
            pos,
            zoom: self.zoom,
        })
    }
}

impl Anchor {
    /// Build an anchor from stage paths, capturing current `Stage::ae_id` values.
    #[allow(clippy::too_many_arguments)]
    pub fn from_stage_paths(
        stage: &Stage,
        comp_path: PrimPath,
        layer_path: Option<PrimPath>,
        property: Option<String>,
        time_flicks: Option<i64>,
        viewport_pos: Option<[f64; 2]>,
        zoom: Option<f32>,
        follow_peer: Option<String>,
    ) -> Self {
        let comp_ae_id = ae_id_i32(stage, &comp_path);
        let layer_ae_id = layer_path.as_ref().and_then(|lp| ae_id_i32(stage, lp));
        Self {
            comp_ae_id,
            comp_path,
            layer_ae_id,
            layer_path,
            property,
            time_flicks,
            viewport_pos,
            zoom,
            follow_peer,
        }
    }

    /// Resolve this anchor against `stage`.
    ///
    /// Prefers `comp_ae_id` across `stage.prims_of(&PrimType::COMP)` and
    /// `layer_ae_id` across layers under the resolved comp so renames never break
    /// deep links, falling back to `comp_path` and `layer_path`.
    pub fn resolve(&self, stage: &Stage) -> Option<ResolvedAnchor> {
        let comp = resolve_comp(stage, self.comp_ae_id, &self.comp_path)?;
        let layer = resolve_layer(stage, &comp, self.layer_ae_id, self.layer_path.as_ref());
        Some(ResolvedAnchor {
            comp,
            layer,
            property: self.property.clone(),
            time_flicks: self.time_flicks,
            viewport_pos: self.viewport_pos,
            zoom: self.zoom,
            follow_peer: self.follow_peer.clone(),
        })
    }

    /// Encode this anchor as a JSON value for actions or notices.
    pub fn to_json_value(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }

    /// Decode an anchor from a JSON value.
    pub fn from_json_value(value: &serde_json::Value) -> Option<Self> {
        serde_json::from_value(value.clone()).ok()
    }

    /// Build a `ui.goto` shell invocation targeting this anchor.
    pub fn to_goto_invocation(&self) -> Invocation {
        Invocation::with_params(UI_GOTO, self.to_json_value())
    }

    /// Format a compact chip label such as `@Main / Title · f42`.
    pub fn format_chip(&self, stage: &Stage, fps: f64) -> String {
        let resolved = self.resolve(stage);
        let comp_path = resolved
            .as_ref()
            .map(|r| &r.comp)
            .unwrap_or(&self.comp_path);
        let layer_path = resolved
            .as_ref()
            .and_then(|r| r.layer.as_ref())
            .or(self.layer_path.as_ref());

        let comp_label = prim_display_name(stage, comp_path);
        let mut chip = match layer_path {
            Some(lp) => format!("@{comp_label} / {}", prim_display_name(stage, lp)),
            None => format!("@{comp_label}"),
        };
        if let Some(prop) = self.property.as_deref().filter(|s| !s.is_empty()) {
            chip.push_str(" · ");
            chip.push_str(prop);
        }
        if let Some(flicks) = self.time_flicks
            && fps.is_finite()
            && fps > 0.0
        {
            let frame = FrameRate::from_fps(fps).time_to_frame(Time::from_flicks(flicks));
            chip.push_str(&format!(" · f{frame}"));
        }
        chip
    }
}

fn ae_id_i32(stage: &Stage, path: &PrimPath) -> Option<i32> {
    stage.ae_id(path).and_then(|id| i32::try_from(id).ok())
}

fn resolve_comp(stage: &Stage, comp_ae_id: Option<i32>, comp_path: &PrimPath) -> Option<PrimPath> {
    let comps = stage.prims_of(&PrimType::COMP);
    if let Some(target_id) = comp_ae_id {
        let target_i64 = i64::from(target_id);
        if let Some(found) = comps.iter().find(|p| stage.ae_id(p) == Some(target_i64)) {
            return Some(found.clone());
        }
    }
    if stage
        .prim(comp_path)
        .is_some_and(|v| v.is_a(&PrimType::COMP))
    {
        return Some(comp_path.clone());
    }
    None
}

fn layers_in_comp(stage: &Stage, comp: &PrimPath) -> Vec<PrimPath> {
    let mut out = if let Ok(folder) = comp.child(LAYERS_FOLDER) {
        stage.children_of_type(&folder, &PrimType::LAYER)
    } else {
        Vec::new()
    };
    if out.is_empty() {
        out = stage.children_of_type(comp, &PrimType::LAYER);
    }
    out
}

fn resolve_layer(
    stage: &Stage,
    comp: &PrimPath,
    layer_ae_id: Option<i32>,
    layer_path: Option<&PrimPath>,
) -> Option<PrimPath> {
    let layers = layers_in_comp(stage, comp);
    if let Some(target_id) = layer_ae_id {
        let target_i64 = i64::from(target_id);
        if let Some(found) = layers.iter().find(|p| stage.ae_id(p) == Some(target_i64)) {
            return Some(found.clone());
        }
    }
    let path = layer_path?;
    if comp.is_ancestor_of(path) && stage.prim(path).is_some_and(|v| v.is_a(&PrimType::LAYER)) {
        return Some(path.clone());
    }
    None
}

fn prim_display_name(stage: &Stage, path: &PrimPath) -> String {
    stage
        .prim(path)
        .and_then(|v| v.value("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let name = path.name();
            if name.is_empty() {
                path.as_str().to_owned()
            } else {
                name.to_owned()
            }
        })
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

    fn make_stage() -> Stage {
        let mut stage = Stage::new();
        stage
            .transact(&author(), "setup", |tx| {
                tx.apply(Op::CreatePrim {
                    path: p("/comps"),
                    specifier: Specifier::Def,
                    prim_type: Some(PrimType::FOLDER),
                    index: None,
                })?;
                tx.apply(Op::CreatePrim {
                    path: p("/comps/main"),
                    specifier: Specifier::Def,
                    prim_type: Some(PrimType::COMP),
                    index: None,
                })?;
                tx.apply(Op::SetValue {
                    path: p("/comps/main"),
                    attr: AE_ID.into(),
                    value: Some(Value::Int(10)),
                })?;
                tx.apply(Op::SetValue {
                    path: p("/comps/main"),
                    attr: "name".into(),
                    value: Some(Value::String("Main Comp".into())),
                })?;
                tx.apply(Op::CreatePrim {
                    path: p("/comps/main/layers"),
                    specifier: Specifier::Def,
                    prim_type: Some(PrimType::FOLDER),
                    index: None,
                })?;
                tx.apply(Op::CreatePrim {
                    path: p("/comps/main/layers/title"),
                    specifier: Specifier::Def,
                    prim_type: Some(PrimType::LAYER),
                    index: None,
                })?;
                tx.apply(Op::SetValue {
                    path: p("/comps/main/layers/title"),
                    attr: AE_ID.into(),
                    value: Some(Value::Int(20)),
                })?;
                tx.apply(Op::SetValue {
                    path: p("/comps/main/layers/title"),
                    attr: "name".into(),
                    value: Some(Value::String("Title".into())),
                })
            })
            .unwrap();
        stage
    }

    #[test]
    fn resolve_survives_comp_and_layer_rename_via_ae_id() {
        let mut stage = make_stage();
        let anchor = Anchor::from_stage_paths(
            &stage,
            p("/comps/main"),
            Some(p("/comps/main/layers/title")),
            Some("opacity".into()),
            Some(FrameRate::FPS_24.frame_to_time(42).flicks()),
            Some([640.0, 360.0]),
            Some(1.5),
            Some("peer-1".into()),
        );
        assert_eq!(anchor.comp_ae_id, Some(10));
        assert_eq!(anchor.layer_ae_id, Some(20));

        // Rename both the comp prim and its child layer prim.
        stage
            .transact(&author(), "rename", |tx| {
                tx.apply(Op::MovePrim {
                    from: p("/comps/main/layers/title"),
                    to: p("/comps/main/layers/hero_title"),
                    index: None,
                })?;
                tx.apply(Op::MovePrim {
                    from: p("/comps/main"),
                    to: p("/comps/hero_comp"),
                    index: None,
                })?;
                tx.apply(Op::SetValue {
                    path: p("/comps/hero_comp"),
                    attr: "name".into(),
                    value: Some(Value::String("Hero Comp".into())),
                })?;
                tx.apply(Op::SetValue {
                    path: p("/comps/hero_comp/layers/hero_title"),
                    attr: "name".into(),
                    value: Some(Value::String("Hero Title".into())),
                })
            })
            .unwrap();

        let resolved = anchor.resolve(&stage).expect("should resolve via ae_id");
        assert_eq!(resolved.comp, p("/comps/hero_comp"));
        assert_eq!(
            resolved.layer,
            Some(p("/comps/hero_comp/layers/hero_title"))
        );
        assert_eq!(resolved.property.as_deref(), Some("opacity"));
        assert_eq!(
            resolved.viewport_jump(),
            Some(ViewportJump {
                comp: p("/comps/hero_comp"),
                pos: [640.0, 360.0],
                zoom: Some(1.5),
            })
        );
        assert_eq!(
            anchor.format_chip(&stage, 24.0),
            "@Hero Comp / Hero Title · opacity · f42"
        );
    }

    #[test]
    fn resolve_falls_back_to_prim_path_and_roundtrips_json() {
        let stage = make_stage();
        let anchor = Anchor {
            comp_ae_id: Some(999),
            comp_path: p("/comps/main"),
            layer_ae_id: None,
            layer_path: Some(p("/comps/main/layers/title")),
            property: None,
            time_flicks: None,
            viewport_pos: None,
            zoom: None,
            follow_peer: None,
        };
        let resolved = anchor.resolve(&stage).expect("path fallback");
        assert_eq!(resolved.comp, p("/comps/main"));
        assert_eq!(resolved.layer, Some(p("/comps/main/layers/title")));

        let json = anchor.to_json_value();
        assert_eq!(Anchor::from_json_value(&json), Some(anchor.clone()));
        assert_eq!(anchor.to_goto_invocation().id, UI_GOTO);

        let missing = Anchor {
            comp_ae_id: None,
            comp_path: p("/comps/gone"),
            layer_ae_id: None,
            layer_path: None,
            property: None,
            time_flicks: None,
            viewport_pos: None,
            zoom: None,
            follow_peer: None,
        };
        assert_eq!(missing.resolve(&stage), None);
    }
}
