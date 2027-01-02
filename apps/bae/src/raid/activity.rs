//! Active composition inspection, automatic activity inference, and status precedence.

use std::time::{Duration, Instant};

use bae_app::App;
use bae_model::{PrimPath, Stage};
use bae_raid::{AutoActivityKind, StatusSlot, comp_matches};
use bae_raid_ui::RaidUi;

use super::{
    ManualStatusOverride, RaidDriver, STATUS_TAG_CAUTION, STATUS_TAG_NEED_HELP, StatusKey,
};

pub(crate) const SCRUB_HOLD_DURATION: Duration = Duration::from_millis(1200);
const DEFAULT_FPS: f64 = 24.0;
const KEYING_MASK_TERMS: &[&str] = &["key", "matte", "mask", "roto", "track"];

impl RaidDriver {
    /// Update timeline-scrub tracking and report whether recent scrubbing holds `Playing`.
    pub(crate) fn update_scrub_state(
        &mut self,
        active_comp: Option<&PrimPath>,
        time_flicks: Option<i64>,
        playing: bool,
        now: Instant,
    ) -> bool {
        match (active_comp, time_flicks) {
            (Some(path), Some(flicks)) => {
                let same_comp_moved = !playing
                    && self.last_active_time_flicks.as_ref().is_some_and(
                        |(prev_path, prev_flicks)| prev_path == path && *prev_flicks != flicks,
                    );
                if same_comp_moved {
                    self.last_scrub_at = Some(now);
                    self.last_user_input_at = now;
                }
                self.last_active_time_flicks = Some((path.clone(), flicks));
            }
            _ => {
                self.last_active_time_flicks = None;
            }
        }
        self.last_scrub_at
            .is_some_and(|t| now.saturating_duration_since(t) < SCRUB_HOLD_DURATION)
    }

    /// Snapshot active composition, track timeline scrubbing, and infer automatic activity.
    pub(crate) fn inspect_active_comp_and_activity(
        &mut self,
        app: &App,
        stage: &Stage,
        afk_threshold: Duration,
        now: Instant,
    ) -> (Option<(Option<i32>, PrimPath)>, AutoActivityKind) {
        let rendering = crate::view_state::rendering(app).is_some();
        let (
            active_path,
            time_flicks,
            playing,
            selected_layers,
            selected_props,
            selected_effects,
            selected_groups,
        ) = app
            .resource::<bae_ui_motion::SharedSession>()
            .map(|session| {
                let s = session.lock();
                let flicks = s.active_comp.as_ref().map(|p| s.time(p).flicks());
                (
                    s.active_comp.clone(),
                    flicks,
                    s.is_playing(),
                    s.selected_layers.clone(),
                    s.selected_props.clone(),
                    s.selected_effects.clone(),
                    s.selected_groups.clone(),
                )
            })
            .unwrap_or_default();

        let scrubbing = self.update_scrub_state(active_path.as_ref(), time_flicks, playing, now);
        let idle = now.saturating_duration_since(self.last_user_input_at);

        let active_comp = active_path.map(|path| {
            let ae_id = stage.ae_id(&path).and_then(|id| i32::try_from(id).ok());
            (ae_id, path)
        });
        let tool = app
            .resource::<bae_ui_motion::SharedTools>()
            .map(bae_ui_motion::SharedTools::current);

        let mut selection_texts = Vec::new();
        for path in &selected_effects {
            push_effect_labels(stage, path, &mut selection_texts);
        }
        for (path, attr) in &selected_props {
            push_effect_labels(stage, path, &mut selection_texts);
            if !attr.is_empty() {
                selection_texts.push(attr.clone());
            }
        }
        for group_id in &selected_groups {
            let tail = group_id
                .split_once('#')
                .map(|(_, rest)| rest)
                .unwrap_or(group_id.as_str());
            if let Ok(path) = PrimPath::new(tail) {
                push_effect_labels(stage, &path, &mut selection_texts);
            } else {
                selection_texts.push(tail.to_owned());
            }
        }
        let has_text_or_shape_layer = selected_layers.iter().any(|layer| {
            matches!(
                bae_motion::query::layer_kind(stage, layer).as_deref(),
                Some("text" | "shape")
            )
        });

        let kind = infer_auto_activity(
            idle,
            afk_threshold,
            rendering,
            playing,
            scrubbing,
            tool,
            &selection_texts,
            has_text_or_shape_layer,
        );
        (active_comp, kind)
    }

    /// Apply effective status (`caution` > `need_help` > `custom` > `auto`) when changed.
    pub(crate) fn sync_effective_status(
        &mut self,
        raid_ui: &RaidUi,
        active_comp: Option<&(Option<i32>, PrimPath)>,
        auto_kind: AutoActivityKind,
        now_ms: i64,
    ) -> bool {
        if let ManualStatusOverride::CautionComp { ae_id, path } = &self.manual_status {
            let still_here = active_comp
                .is_some_and(|(a_ae_id, a_path)| comp_matches(*ae_id, path, *a_ae_id, a_path));
            if !still_here {
                self.manual_status = ManualStatusOverride::None;
            }
        }
        let status = match &self.manual_status {
            ManualStatusOverride::CautionComp { ae_id, path } => {
                let (busy_ae_id, busy_path) = match active_comp {
                    Some((a_ae_id, a_path)) => ((*a_ae_id).or(*ae_id), a_path),
                    None => (*ae_id, path),
                };
                StatusSlot {
                    tag: STATUS_TAG_CAUTION.into(),
                    note: None,
                    busy_comp_ae_id: busy_ae_id,
                    busy_comp_path: Some(busy_path.as_str().to_owned()),
                    caution: true,
                    auto: false,
                    updated_ms: now_ms,
                }
            }
            ManualStatusOverride::NeedHelp => StatusSlot {
                tag: STATUS_TAG_NEED_HELP.into(),
                note: None,
                busy_comp_ae_id: None,
                busy_comp_path: None,
                caution: false,
                auto: false,
                updated_ms: now_ms,
            },
            ManualStatusOverride::Custom(custom) => custom.clone(),
            ManualStatusOverride::None => StatusSlot {
                tag: auto_kind.tag().into(),
                note: None,
                busy_comp_ae_id: None,
                busy_comp_path: None,
                caution: false,
                auto: true,
                updated_ms: now_ms,
            },
        };
        let key = status_key_of(&status);
        if self.last_status_key.as_ref() == Some(&key) {
            return false;
        }
        raid_ui.mutate_state(|state| {
            state.set_local_status(status);
        });
        self.last_status_key = Some(key);
        true
    }
}

pub(crate) fn status_key_of(status: &StatusSlot) -> StatusKey {
    (
        status.tag.clone(),
        status.caution,
        status.auto,
        status.busy_comp_ae_id,
        status.busy_comp_path.clone(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn infer_auto_activity(
    idle: Duration,
    afk_threshold: Duration,
    rendering: bool,
    playing: bool,
    scrubbing: bool,
    tool: Option<bae_ui_motion::Tool>,
    selection_texts: &[String],
    has_text_or_shape_layer: bool,
) -> AutoActivityKind {
    if idle >= afk_threshold {
        return AutoActivityKind::Afk;
    }
    if rendering {
        return AutoActivityKind::Rendering;
    }
    if playing || scrubbing {
        return AutoActivityKind::Playing;
    }
    if tool.is_some_and(is_keying_mask_tool) || matches_any_term(selection_texts, KEYING_MASK_TERMS)
    {
        return AutoActivityKind::KeyingMask;
    }
    if tool.is_some_and(is_text_shape_tool) || has_text_or_shape_layer {
        return AutoActivityKind::TextShape;
    }
    AutoActivityKind::Adjusting
}

pub(crate) fn active_comp_fps(app: &App, stage: &Stage) -> f64 {
    let comp: Option<PrimPath> = app
        .resource::<bae_ui_motion::SharedSession>()
        .and_then(|session| session.lock().active_comp.clone());
    comp.and_then(|p| bae_motion::query::comp_info(stage, &p))
        .map(|info| info.frame_rate.as_f64())
        .filter(|fps| fps.is_finite() && *fps > 0.0)
        .unwrap_or(DEFAULT_FPS)
}

fn push_effect_labels(stage: &Stage, path: &PrimPath, out: &mut Vec<String>) {
    out.push(path.as_str().to_owned());
    if let Some(prim) = stage.prim(path) {
        for attr in ["match_name", "name"] {
            if let Some(text) = prim.value(attr).and_then(|v| v.as_str())
                && !text.is_empty()
            {
                out.push(text.to_owned());
            }
        }
    }
}

fn is_keying_mask_tool(tool: bae_ui_motion::Tool) -> bool {
    use bae_ui_motion::Tool;
    matches!(
        tool,
        Tool::Pen
            | Tool::AddVertex
            | Tool::DeleteVertex
            | Tool::ConvertVertex
            | Tool::MaskFeather
            | Tool::RotoBrush
            | Tool::QuickSelection
            | Tool::SelectionBrush
            | Tool::RefineEdge
    )
}

fn is_text_shape_tool(tool: bae_ui_motion::Tool) -> bool {
    use bae_ui_motion::Tool;
    matches!(
        tool,
        Tool::TypeHorizontal
            | Tool::TypeVertical
            | Tool::Rectangle
            | Tool::RoundedRectangle
            | Tool::Ellipse
            | Tool::Polygon
            | Tool::Star
    )
}

fn matches_any_term(texts: &[String], terms: &[&str]) -> bool {
    texts.iter().any(|text| {
        let lower = text.to_ascii_lowercase();
        terms.iter().any(|term| lower.contains(term))
    })
}
