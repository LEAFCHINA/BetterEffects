//! Pen tools in the Composition viewer (AE-SHP-055, AE-SHP-044).
//!
//! Pen: a click adds a corner vertex, click-drag a smooth vertex whose handles
//! follow the drag (Alt/Option-drag moves only the outgoing handle, Shift
//! constrains the segment or handle to 45°, Space moves the vertex being placed).
//! Clicking the first vertex closes the path. The first click creates the shape
//! (a "Shape N" group with "Path 1" in the same targets as the shape tools) or the
//! mask; every further click is one `path.set_vertices` (one undo step each, as in
//! AE). Switching away from the Pen, or deselecting the layer, ends an open path.
//!
//! Over the paths of selected layers the Pen works as the vertex tools: over a
//! segment Add Vertex, over a vertex Delete Vertex, Alt/Option over a vertex
//! Convert Vertex. Cmd/Ctrl makes it the Selection tool (handled by the viewer).

use super::path_edit::set_vertices;
use bae_anim::EvaluatedComp;
use bae_anim::glam::{DMat4, DVec2, DVec3};
use bae_model::{BezierPath, PrimPath, PrimType, Value};
use bae_motion::path::{is_corner, roto_bezier, to_corner};
use bae_motion::query::{self, CompInfo};
use bae_motion::shape::{Geometry, ShapeKind};
use bae_motion::spline::{self, SplineControl, SplineMode, SplinePoint};
use bae_ui::PanelContext;
use egui::{Color32, Key, Painter, Pos2, Rect, Response, Shape, Stroke, Ui, pos2, vec2};
use serde_json::json;

use super::overlay::{self, EditablePath, PathHit};
use super::shape_tool::{self, Target};
use crate::render::View;
use crate::session::SharedSession;
use crate::tools::{Tool, ToolOptions};

/// Screen distance under which a click on the first vertex closes the path.
const CLOSE_PICK: f32 = 6.0;
/// Pointer travel (points) after which a Pen press makes a smooth vertex.
const DRAG_START: f32 = 2.0;
/// Pointer travel (points) before a closing click adjusts vertex 0 handles or weight.
const CLOSE_DRAG_START: f32 = 4.0;

/// Unreversed stage snapshots guarded after resuming an open path from its start endpoint,
/// so `sync_open_path` keeps the reversed working copy until the first commit or stage change
/// even if the user switches spline mode before committing.
struct ResumedFrom {
    bezier: BezierPath,
    spline: Option<SplineControl>,
}

/// An open path being drawn with the Pen.
pub(crate) struct PenPath {
    comp: PrimPath,
    target: Target,
    /// Captured when starting a new layer. Adding paths to it later keeps its anchor.
    center_new_anchor: bool,
    /// Path space (the target layer's space) → comp space.
    to_comp: DMat4,
    pub(super) path: BezierPath,
    /// Active spline mode for this open path.
    spline_mode: SplineMode,
    /// Control polygon when `spline_mode` is B-Spline or X-Spline.
    pub(super) spline: SplineControl,
    /// Waiting for the first `spline.set_points` / `attr.set_many` to write `bae:spline_data`.
    spline_pending_init: bool,
    /// Baked preview changed locally (e.g. after a mode switch) and should be shown on GPU.
    preview_dirty: bool,
    /// Original unreversed stage value when resumed from vertex 0 (cleared on commit or stage change).
    resumed_from: Option<ResumedFrom>,
    /// The mask or shape Path prim, once the creating command has run.
    prim: Option<PrimPath>,
    /// Where the new prim appears (`masks` or `contents` of the layer) and the
    /// children it had before.
    awaiting: Option<(PrimPath, Vec<PrimPath>)>,
    placing: Option<Placing>,
    pub(super) color: Color32,
}

/// The vertex the pointer is placing (mouse button down).
struct Placing {
    index: usize,
    /// Vertex position, comp space (moves with Space).
    origin: DVec2,
    /// Pointer position at mouse-down, comp space (moves with Space).
    press_origin: DVec2,
    /// Pointer last frame, comp space.
    last: DVec2,
    /// Initial weight when placing, closing, or resuming a spline control point.
    base_weight: f64,
    /// Initial Bezier incoming handle at press time (restored on Esc/cancel).
    base_in: [f64; 2],
    /// Initial Bezier outgoing handle at press time (restored on Esc/cancel).
    base_out: [f64; 2],
    /// Pressed on the first vertex: closes the path.
    closing: bool,
    /// Pressed directly on an existing open-path endpoint to resume drawing.
    resuming: bool,
    dragged: bool,
}

/// Convert Vertex press on a vertex: a click makes a smooth vertex a corner, a
/// drag pulls out new symmetric handles (or adjusts weight on spline control points).
struct ConvertDrag {
    path: EditablePath,
    index: usize,
    origin: Pos2,
    base_weight: f64,
    dragged: bool,
}

/// Pen-tool state of the viewer.
#[derive(Default)]
pub(crate) struct PenState {
    pub(crate) drawing: Option<PenPath>,
    convert: Option<ConvertDrag>,
    /// This frame's press added a motion-path keyframe: it adds no vertex.
    pub(crate) press_taken: bool,
}

impl PenState {
    /// The path a Convert Vertex drag or live spline placement is changing and its previewed value.
    pub(crate) fn path_preview(&self) -> Option<(PrimPath, bae_model::BezierPath)> {
        if let Some(c) = self.convert.as_ref().filter(|c| c.dragged) {
            return Some((c.path.prim.clone(), c.path.path.clone()));
        }
        if let Some(d) = self.drawing.as_ref()
            && d.spline_mode != SplineMode::Bezier
            && (d.placing.as_ref().is_some_and(|p| p.dragged) || d.preview_dirty)
            && let Some(prim) = &d.prim
        {
            return Some((prim.clone(), d.path.clone()));
        }
        None
    }

    /// A Pen vertex or Convert Vertex drag is in progress: keys belong to it.
    pub(crate) fn busy(&self) -> bool {
        self.convert.is_some() || self.places_point()
    }

    /// The button is down on a point of the path being drawn.
    pub(super) fn places_point(&self) -> bool {
        self.drawing.as_ref().is_some_and(|d| d.placing.is_some())
    }
}

/// What the pointer looks like over the viewer with a pen-group tool.
pub(crate) struct PenCursor {
    /// The tool whose pointer to show (the Pen becomes a vertex tool over paths).
    pub tool: Tool,
    /// Over the first vertex of the open path: the click closes it.
    pub close: bool,
}

fn sub(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

/// `v` (comp space) constrained to the nearest multiple of 45°, keeping its
/// projection on that direction.
fn constrain45(v: DVec2) -> DVec2 {
    if v.length_squared() == 0.0 {
        return v;
    }
    let step = std::f64::consts::FRAC_PI_4;
    let a = (v.y.atan2(v.x) / step).round() * step;
    let d = DVec2::new(a.cos(), a.sin());
    d * v.dot(d)
}

impl PenPath {
    fn to_local(&self, p: DVec2) -> [f64; 2] {
        let v = self
            .to_comp
            .inverse()
            .project_point3(DVec3::new(p.x, p.y, 0.0));
        [v.x, v.y]
    }

    fn local_vector(&self, origin: DVec2, d: DVec2) -> [f64; 2] {
        let a = self.to_local(origin);
        let b = self.to_local(origin + d);
        [b[0] - a[0], b[1] - a[1]]
    }

    fn point_count(&self) -> usize {
        if self.spline_mode != SplineMode::Bezier {
            self.spline.points.len()
        } else {
            self.path.vertices.len()
        }
    }

    fn comp_point(&self, i: usize) -> DVec2 {
        let [x, y] = if self.spline_mode != SplineMode::Bezier {
            self.spline.points[i].pos
        } else {
            self.path.vertices[i]
        };
        let v = self.to_comp.project_point3(DVec3::new(x, y, 0.0));
        DVec2::new(v.x, v.y)
    }

    fn screen(&self, view: &View, i: usize) -> Pos2 {
        view.to_screen(self.comp_point(i))
    }

    /// Comp-space position for a new vertex at screen `pos`, applying Shift 45°
    /// constraint relative to the last placed point.
    fn candidate_point(&self, view: &View, pos: Pos2, shift: bool) -> DVec2 {
        let mut at = view.to_comp(pos);
        if shift && let Some(last) = self.point_count().checked_sub(1) {
            let prev = self.comp_point(last);
            at = prev + constrain45(at - prev);
        }
        at
    }

    /// The pointer is over the first vertex and the path can close there.
    fn over_first(&self, view: &View, pos: Pos2) -> bool {
        self.point_count() >= 2 && self.screen(view, 0).distance(pos) <= CLOSE_PICK
    }

    fn push_vertex(&mut self, at: DVec2) {
        let local = self.to_local(at);
        self.path.vertices.push(local);
        self.path.in_tangents.push([0.0, 0.0]);
        self.path.out_tangents.push([0.0, 0.0]);
    }

    fn push_spline_point(&mut self, at: DVec2, weight: f64) {
        let local = self.to_local(at);
        self.spline.points.push(SplinePoint::new(local, weight));
        self.rebake_spline();
    }

    fn rebake_spline(&mut self) {
        if self.spline_mode != SplineMode::Bezier {
            self.path = spline::bake_to_bezier(self.spline_mode, &self.spline);
        }
    }

    /// Convert an active open path when the user changes `spline_mode` in the toolbar.
    fn switch_spline_mode(
        &mut self,
        stage: &bae_model::Stage,
        comp_time: bae_model::Time,
        next: SplineMode,
    ) {
        if self.spline_mode == next {
            return;
        }
        let prev = self.spline_mode;
        let new_ctrl = spline::convert_control(
            prev,
            (prev != SplineMode::Bezier).then_some(&self.spline),
            &self.path,
            next,
        );
        self.spline_mode = next;
        self.spline = new_ctrl;
        if next != SplineMode::Bezier {
            self.rebake_spline();
            self.spline_pending_init = self.prim.as_ref().is_none_or(|p| {
                let kt = query::to_key_time(stage, p, comp_time);
                spline::read_control(stage, p, Some(kt)).is_none()
            });
            self.preview_dirty = self.prim.is_some();
        } else {
            self.spline_pending_init = false;
            self.preview_dirty = false;
        }
    }

    /// The layer the path belongs to (once it exists).
    fn layer(&self, stage: &bae_model::Stage) -> Option<PrimPath> {
        match &self.target {
            Target::Shape(l) | Target::Mask(l) => Some(l.clone()),
            Target::NewLayer => self
                .prim
                .as_ref()
                .and_then(|p| query::owning_layer(stage, p)),
        }
    }
}

/// The first Path prim of a new shape group.
fn path_prim_of_group(stage: &bae_model::Stage, group: &PrimPath) -> Option<PrimPath> {
    let contents = group.child(query::CONTENTS).ok()?;
    stage
        .children(&contents)
        .into_iter()
        .find(|c| stage.prim(c).and_then(|v| v.prim_type().cloned()) == Some(PrimType::PATH))
}

fn is_open_path(p: &EditablePath) -> bool {
    !p.path.closed && !p.spline.as_ref().is_some_and(|c| c.closed) && p.point_count() >= 1
}

fn is_open_endpoint(p: &EditablePath, index: usize) -> bool {
    is_open_path(p) && (index == 0 || index + 1 == p.point_count())
}

fn placing_base(d: &PenPath, index: usize) -> (f64, [f64; 2], [f64; 2]) {
    if d.spline_mode != SplineMode::Bezier {
        let weight = d.spline.points.get(index).map_or(0.0, |pt| pt.weight);
        (weight, [0.0, 0.0], [0.0, 0.0])
    } else {
        let base_in = d.path.in_tangents.get(index).copied().unwrap_or([0.0, 0.0]);
        let base_out = d
            .path
            .out_tangents
            .get(index)
            .copied()
            .unwrap_or([0.0, 0.0]);
        (0.0, base_in, base_out)
    }
}

fn restore_placing(d: &mut PenPath, pl: &Placing) {
    if d.spline_mode != SplineMode::Bezier {
        if pl.closing {
            d.spline.closed = false;
        }
        if let Some(pt) = d.spline.points.get_mut(pl.index) {
            pt.weight = pl.base_weight;
        }
        d.spline.snapshot = None;
        d.rebake_spline();
    } else {
        if pl.closing {
            d.path.closed = false;
        }
        if let Some(t_in) = d.path.in_tangents.get_mut(pl.index) {
            *t_in = pl.base_in;
        }
        if let Some(t_out) = d.path.out_tangents.get_mut(pl.index) {
            *t_out = pl.base_out;
        }
    }
}

fn evaluated_bezier(comp: &EvaluatedComp, prim: &PrimPath) -> Option<BezierPath> {
    fn find_in_contents(items: &[bae_anim::EvaluatedPrim], prim: &PrimPath) -> Option<BezierPath> {
        for item in items {
            if item.path == *prim {
                return match item.get(bae_motion::path::PATH_ATTR) {
                    Some(Value::Bezier(b)) => Some(BezierPath::clone(b)),
                    _ => None,
                };
            }
            if let Some(found) = find_in_contents(&item.children, prim) {
                return Some(found);
            }
        }
        None
    }
    for layer in &comp.layers {
        if let Some(m) = layer.masks.iter().find(|m| m.path == *prim) {
            return Some(m.shape.clone());
        }
        if let Some(found) = find_in_contents(&layer.contents, prim) {
            return Some(found);
        }
    }
    None
}

/// Resume drawing an open path from either endpoint (`0` or `point_count - 1`).
/// When resuming from vertex `0` of a multi-point path, the working copy is reversed
/// so the resumed endpoint becomes the tail and the old tail becomes the closing target.
fn resume_open_path(
    state: &mut PenState,
    tools: &crate::tools::SharedTools,
    options: &mut ToolOptions,
    stage: &bae_model::Stage,
    info: &CompInfo,
    p: &EditablePath,
    endpoint_index: usize,
) -> bool {
    if !is_open_endpoint(p, endpoint_index) {
        return false;
    }
    let Some(layer) = query::owning_layer(stage, &p.prim) else {
        return false;
    };
    let is_mask = stage.prim(&p.prim).and_then(|v| v.prim_type().cloned()) == Some(PrimType::MASK);
    let target = if is_mask {
        Target::Mask(layer)
    } else {
        Target::Shape(layer)
    };
    let spline_mode = if p.is_spline() {
        p.spline_mode
    } else {
        SplineMode::Bezier
    };
    let count = p.point_count();
    let reverse = endpoint_index == 0 && count >= 2;
    let (path, spline_ctrl, resumed_from) = if reverse {
        if spline_mode != SplineMode::Bezier {
            let stage_ctrl = spline::read_control(stage, &p.prim, p.spline_time)
                .unwrap_or_else(|| p.spline.clone().unwrap_or_default());
            let mut reversed = p.spline.clone().unwrap_or_default();
            reversed.points.reverse();
            reversed.closed = false;
            reversed.snapshot = None;
            let baked = spline::bake_to_bezier(spline_mode, &reversed);
            let reversed_old = bae_motion::path::reversed(&p.path);
            let path = spline::remap_feathers(&reversed_old, &baked);
            (
                path,
                reversed,
                Some(ResumedFrom {
                    bezier: p.path.clone(),
                    spline: Some(stage_ctrl),
                }),
            )
        } else {
            let reversed = bae_motion::path::reversed(&p.path);
            (
                reversed,
                SplineControl::default(),
                Some(ResumedFrom {
                    bezier: p.path.clone(),
                    spline: None,
                }),
            )
        }
    } else {
        (p.path.clone(), p.spline.clone().unwrap_or_default(), None)
    };
    tools.lock().options.spline_mode = spline_mode;
    options.spline_mode = spline_mode;
    state.drawing = Some(PenPath {
        comp: info.path.clone(),
        target,
        center_new_anchor: false,
        to_comp: p.to_comp,
        path,
        spline_mode,
        spline: spline_ctrl,
        spline_pending_init: false,
        preview_dirty: false,
        resumed_from,
        prim: Some(p.prim.clone()),
        awaiting: None,
        placing: None,
        color: p.color,
    });
    true
}

/// Pen-group input for one viewer frame. `tool` is the tool in effect (the Pen
/// with Cmd/Ctrl held is the Selection tool and never gets here). `on`: the layer of
/// a Layer panel, whose masks these are.
#[allow(clippy::too_many_arguments)]
pub(super) fn frame(
    state: &mut PenState,
    ui: &Ui,
    resp: &Response,
    cx: &mut PanelContext<'_>,
    session: &SharedSession,
    info: &CompInfo,
    comp: &EvaluatedComp,
    view: &View,
    tool: Tool,
    painter: &Painter,
    on: Option<&PrimPath>,
    selected_vertices: &mut super::path_edit::VertexSelection,
) -> Option<PenCursor> {
    let stage = cx.stage;
    let tools = crate::tools::shared(cx.resources);
    let current = tools.lock().current();
    let selected = match on {
        Some(layer) => vec![layer.clone()],
        None => session.lock().selected_layers.clone(),
    };
    let press_taken = std::mem::take(&mut state.press_taken);
    if let Some(path) = sync_open_path(state, stage, info, comp, current, &selected) {
        super::select_tool::target_path(stage, &mut session.lock(), &path);
    }
    if !tool.is_pen() {
        state.convert = None;
        if let Some(d) = state.drawing.as_mut() {
            if let Some(pl) = d.placing.take()
                && (pl.closing || pl.resuming)
            {
                restore_placing(d, &pl);
            }
            paint_open_path(painter, view, d);
        }
        return None;
    }
    let mut options = tools.lock().options.clone();
    let prefs = super::prefs::ViewerPrefs::current(cx.resources);
    let paths = if on.is_some() || session.lock().view_options.paths {
        overlay::editable_paths(stage, comp, &selected, Some(prefs), Some(view))
    } else {
        Vec::new()
    };
    // Auto-resume only when Pen itself is active (never hijack Cmd+Alt temporary vertex
    // tools while in Selection mode) and the path is not selected as a whole mask.
    if current == Tool::Pen
        && tool == Tool::Pen
        && state.drawing.is_none()
        && state.convert.is_none()
    {
        let resume_target = (selected_vertices.indices.len() == 1)
            .then(|| {
                let idx = selected_vertices.indices[0];
                let sel_prim = selected_vertices.prim.as_ref()?;
                if selected_vertices.masks.contains(sel_prim) {
                    return None;
                }
                let path_idx = paths.iter().position(|p| &p.prim == sel_prim)?;
                is_open_endpoint(&paths[path_idx], idx).then_some((path_idx, idx))
            })
            .flatten();
        if let Some((path_idx, idx)) = resume_target
            && resume_open_path(
                state,
                &tools,
                &mut options,
                stage,
                info,
                &paths[path_idx],
                idx,
            )
        {
            selected_vertices.clear();
        }
    }
    if let Some(d) = state.drawing.as_mut() {
        d.switch_spline_mode(stage, comp.time, options.spline_mode);
    }
    let (alt, shift, space, escape, primary_down, pressed) = ui.input(|i| {
        (
            i.modifiers.alt,
            i.modifiers.shift,
            i.key_down(Key::Space),
            i.key_pressed(Key::Escape),
            i.pointer.primary_down(),
            i.pointer.primary_pressed(),
        )
    });
    if escape {
        if state.convert.take().is_some() {
            return Some(PenCursor { tool, close: false });
        }
        if let Some(d) = state.drawing.as_mut()
            && let Some(pl) = d.placing.take()
        {
            if pl.closing || pl.resuming {
                restore_placing(d, &pl);
            } else if d.spline_mode != SplineMode::Bezier {
                if pl.index < d.spline.points.len() {
                    d.spline.points.remove(pl.index);
                    d.rebake_spline();
                }
                if d.spline.points.is_empty() && d.prim.is_none() {
                    state.drawing = None;
                }
            } else {
                if pl.index < d.path.vertices.len() {
                    d.path.vertices.remove(pl.index);
                    d.path.in_tangents.remove(pl.index);
                    d.path.out_tangents.remove(pl.index);
                }
                if d.path.vertices.is_empty() && d.prim.is_none() {
                    state.drawing = None;
                }
            }
            return Some(PenCursor { tool, close: false });
        }
    }
    let hover = resp.hover_pos();
    let pointer = resp.interact_pointer_pos().or(hover);
    let drawing = state.drawing.as_ref();
    // The Pen over existing paths acts as the vertex tools, except Alt over the closing
    // vertex of the active open path still closes it with a broken handle. When resumed
    // from vertex 0, `d` is reversed relative to the unreversed stage path in `paths`.
    let path_hit = match (hover, drawing) {
        (Some(pos), None) => overlay::hit(&paths, view, pos),
        (Some(pos), Some(d)) if d.placing.is_none() && alt => overlay::hit(&paths, view, pos)
            .filter(|h| match h {
                PathHit::Vertex { path, index } => {
                    let close_index = if d.resumed_from.is_some() {
                        paths[*path].point_count().saturating_sub(1)
                    } else {
                        0
                    };
                    !(d.prim.as_ref() == Some(&paths[*path].prim)
                        && *index == close_index
                        && d.over_first(view, pos))
                }
                _ => false,
            }),
        _ => None,
    };
    let acting = if state.convert.is_some() {
        Tool::ConvertVertex
    } else {
        match (tool, path_hit) {
            (Tool::Pen, Some(PathHit::Vertex { .. })) if alt => Tool::ConvertVertex,
            (Tool::Pen, Some(PathHit::Vertex { path, index }))
                if drawing.is_none() && is_open_endpoint(&paths[path], index) =>
            {
                Tool::Pen
            }
            (Tool::Pen, Some(PathHit::Vertex { .. })) => Tool::DeleteVertex,
            (Tool::Pen, Some(PathHit::Segment { .. })) => Tool::AddVertex,
            (t, _) => t,
        }
    };
    let close = hover.is_some_and(|p| drawing.is_some_and(|d| d.over_first(view, p)));

    // Presses.
    if pressed
        && !press_taken
        && resp.hovered()
        && let Some(pos) = hover
    {
        match (acting, path_hit) {
            (Tool::Pen, Some(PathHit::Vertex { path, index }))
                if state.drawing.is_none() && !alt && is_open_endpoint(&paths[path], index) =>
            {
                session.lock().stop();
                if resume_open_path(
                    state,
                    &tools,
                    &mut options,
                    stage,
                    info,
                    &paths[path],
                    index,
                ) {
                    selected_vertices.clear();
                    if let Some(d) = state.drawing.as_mut() {
                        let last = d.point_count() - 1;
                        let (base_weight, base_in, base_out) = placing_base(d, last);
                        let at = view.to_comp(pos);
                        d.placing = Some(Placing {
                            index: last,
                            origin: d.comp_point(last),
                            press_origin: at,
                            last: at,
                            base_weight,
                            base_in,
                            base_out,
                            closing: false,
                            resuming: true,
                            dragged: false,
                        });
                    }
                }
            }
            (Tool::Pen, _) => {
                session.lock().stop();
                start_vertex(
                    state,
                    cx,
                    session,
                    info,
                    comp,
                    view,
                    pos,
                    shift,
                    alt,
                    options.spline_mode,
                    on,
                );
            }
            (Tool::AddVertex, Some(PathHit::Segment { path, segment, t })) => {
                let p = &paths[path];
                if p.is_spline()
                    && let Some(ctrl) = &p.spline
                    && let Some((after_index, local_pos)) =
                        overlay::spline_insert_after(p, segment, t)
                {
                    let next = spline::insert_control_point(
                        ctrl,
                        after_index,
                        local_pos,
                        p.spline_mode.default_weight(),
                    );
                    cx.invoke_with(
                        "spline.set_points",
                        json!({
                            "path": p.prim,
                            "time": p.spline_time,
                            "mode": p.spline_mode,
                            "control": next,
                        }),
                    );
                } else if super::path_edit::edit_only_current_mask(cx, &p.prim) {
                    set_vertices(
                        cx,
                        session,
                        info,
                        &p.prim,
                        &bae_motion::path::split(&p.path, segment, t),
                    );
                } else {
                    cx.invoke_with(
                        "path.insert_vertex",
                        json!({"path": p.prim, "segment": segment, "t": t}),
                    );
                }
            }
            (Tool::DeleteVertex, Some(PathHit::Vertex { path, index })) => {
                let p = &paths[path];
                if p.is_spline()
                    && let Some(ctrl) = &p.spline
                {
                    if ctrl.points.len() > 1 {
                        let next = spline::remove_control_point(ctrl, index);
                        cx.invoke_with(
                            "spline.set_points",
                            json!({
                                "path": p.prim,
                                "time": p.spline_time,
                                "mode": p.spline_mode,
                                "control": next,
                            }),
                        );
                    }
                } else if p.path.vertices.len() > 1 {
                    if super::path_edit::edit_only_current_mask(cx, &p.prim) {
                        set_vertices(
                            cx,
                            session,
                            info,
                            &p.prim,
                            &bae_motion::path::remove(&p.path, index),
                        );
                    } else {
                        cx.invoke_with(
                            "path.delete_vertex",
                            json!({"path": p.prim, "index": index}),
                        );
                    }
                }
            }
            (Tool::ConvertVertex, Some(PathHit::Vertex { path, index })) => {
                let p = paths[path].clone();
                let base_weight = p
                    .spline
                    .as_ref()
                    .filter(|_| p.is_spline())
                    .and_then(|c| c.points.get(index))
                    .map_or(0.0, |pt| pt.weight);
                state.convert = Some(ConvertDrag {
                    path: p,
                    index,
                    origin: pos,
                    base_weight,
                    dragged: false,
                });
            }
            _ => {}
        }
    }

    // A vertex being placed follows the pointer.
    if let Some(d) = state.drawing.as_mut()
        && let Some(mut pl) = d.placing.take()
    {
        if let Some(pos) = pointer {
            let at = view.to_comp(pos);
            let threshold = if pl.closing {
                CLOSE_DRAG_START
            } else {
                DRAG_START
            };
            if d.spline_mode != SplineMode::Bezier {
                if space {
                    if !pl.closing && !pl.resuming {
                        let delta = d.local_vector(pl.last, at - pl.last);
                        let p = &mut d.spline.points[pl.index].pos;
                        *p = [p[0] + delta[0], p[1] + delta[1]];
                        pl.origin += at - pl.last;
                        pl.press_origin += at - pl.last;
                        d.rebake_spline();
                    }
                } else if pl.dragged || view.to_screen(pl.press_origin).distance(pos) > threshold {
                    pl.dragged = true;
                    if pl.closing {
                        d.spline.closed = true;
                    }
                    let origin_screen = view.to_screen(pl.press_origin);
                    let mut drag_px = pos - origin_screen;
                    if shift {
                        let c = constrain45(DVec2::new(drag_px.x.into(), drag_px.y.into()));
                        drag_px = vec2(c.x as f32, c.y as f32);
                    }
                    let (min_w, max_w) = d.spline_mode.weight_range();
                    let w = match d.spline_mode {
                        SplineMode::BSpline => {
                            let delta = f64::from(drag_px.length() / overlay::WEIGHT_HANDLE_LEN);
                            if pl.base_weight <= overlay::CORNER_EPS {
                                spline::clamp_finite(delta, min_w, max_w)
                            } else {
                                spline::clamp_finite(pl.base_weight - delta, min_w, max_w)
                            }
                        }
                        SplineMode::XSpline => {
                            let sdir = overlay::weight_handle_screen_dir(
                                view, &d.to_comp, &d.spline, pl.index,
                            );
                            let delta = f64::from(drag_px.dot(sdir) / overlay::WEIGHT_HANDLE_LEN);
                            spline::clamp_finite(pl.base_weight + delta, min_w, max_w)
                        }
                        SplineMode::Bezier => 0.0,
                    };
                    d.spline.points[pl.index].weight = w;
                    d.spline.snapshot = None;
                    d.rebake_spline();
                }
            } else if space {
                // Space moves a newly placed vertex, never an existing closing or resumed vertex.
                if !pl.closing && !pl.resuming {
                    let delta = d.local_vector(pl.last, at - pl.last);
                    let v = &mut d.path.vertices[pl.index];
                    *v = [v[0] + delta[0], v[1] + delta[1]];
                    pl.origin += at - pl.last;
                    pl.press_origin += at - pl.last;
                }
            } else if pl.dragged || view.to_screen(pl.press_origin).distance(pos) > threshold {
                pl.dragged = true;
                let mut handle = at - pl.origin;
                if shift {
                    handle = constrain45(handle);
                }
                let out = d.local_vector(pl.origin, handle);
                if pl.closing {
                    d.path.closed = true;
                    if alt {
                        d.path.in_tangents[pl.index] = [-out[0], -out[1]];
                        d.path.out_tangents[pl.index] = pl.base_out;
                    } else {
                        d.path.out_tangents[pl.index] = out;
                        d.path.in_tangents[pl.index] = [-out[0], -out[1]];
                    }
                } else {
                    d.path.out_tangents[pl.index] = out;
                    if !alt {
                        d.path.in_tangents[pl.index] = [-out[0], -out[1]];
                    }
                }
            }
            pl.last = at;
        }
        d.placing = Some(pl);
    }
    if !primary_down
        && let Some(d) = state.drawing.as_mut()
        && let Some(pl) = d.placing.take()
    {
        if pl.closing {
            if d.spline_mode != SplineMode::Bezier {
                d.spline.closed = true;
                d.rebake_spline();
            } else {
                d.path.closed = true;
            }
        }
        if !(pl.resuming && !pl.dragged) {
            commit(d, cx, session, info, &options);
        }
        if pl.closing {
            state.drawing = None;
        }
    }

    // Convert Vertex: drag pulls out handles (or tunes spline weight), a click toggles.
    if let Some(cv) = state.convert.as_mut()
        && let Some(pos) = pointer
        && pos.distance(cv.origin) > DRAG_START
    {
        cv.dragged = true;
        if cv.path.is_spline() {
            let mode = cv.path.spline_mode;
            if let Some(mut ctrl) = cv.path.spline.clone() {
                let sdir =
                    overlay::weight_handle_screen_dir(view, &cv.path.to_comp, &ctrl, cv.index);
                let delta = f64::from((pos - cv.origin).dot(sdir) / overlay::WEIGHT_HANDLE_LEN);
                let (min_w, max_w) = mode.weight_range();
                ctrl.points[cv.index].weight =
                    spline::clamp_finite(cv.base_weight + delta, min_w, max_w);
                ctrl.snapshot = None;
                cv.path.path = cv.path.bake_spline(&ctrl);
                cv.path.spline = Some(ctrl);
            }
        } else {
            let local = cv.path.to_local(view.to_comp(pos));
            let out = sub(local, cv.path.path.vertices[cv.index]);
            cv.path.path.out_tangents[cv.index] = out;
            cv.path.path.in_tangents[cv.index] = [-out[0], -out[1]];
        }
    }
    if !primary_down && let Some(cv) = state.convert.take() {
        if cv.path.is_spline() {
            if let Some(mut ctrl) = cv.path.spline {
                if !cv.dragged {
                    let next_w = if ctrl.points[cv.index].weight.abs() < overlay::CORNER_EPS {
                        cv.path.spline_mode.default_weight()
                    } else {
                        0.0
                    };
                    ctrl.points[cv.index].weight = next_w;
                }
                ctrl.snapshot = None;
                cx.invoke_with(
                    "spline.set_points",
                    json!({
                        "path": cv.path.prim,
                        "time": cv.path.spline_time,
                        "mode": cv.path.spline_mode,
                        "control": ctrl,
                    }),
                );
            }
        } else {
            // A click makes a smooth vertex a corner (a corner stays one); a drag
            // pulls out symmetric handles (AE 26).
            let new = if cv.dragged {
                Some(cv.path.path.clone())
            } else if !is_corner(&cv.path.path, cv.index) {
                Some(to_corner(&cv.path.path, cv.index))
            } else {
                None
            };
            if let Some(new) = new {
                set_vertices(cx, session, info, &cv.path.prim, &new);
            }
        }
    }

    // Paint: editable paths with their vertices, the open path, a convert drag.
    for p in &paths {
        if state.drawing.as_ref().and_then(|d| d.prim.as_ref()) == Some(&p.prim) {
            continue;
        }
        if state
            .convert
            .as_ref()
            .is_some_and(|cv| cv.path.prim == p.prim)
        {
            continue;
        }
        let stroke = Stroke::new(1.0, p.color);
        painter.extend(overlay::path_shapes(&p.path, &p.to_comp, view, stroke));
        overlay::vertices(painter, view, p, None);
    }
    if let Some(d) = &state.drawing {
        if tool == Tool::Pen
            && acting == Tool::Pen
            && d.placing.is_none()
            && state.convert.is_none()
            && resp.hovered()
            && let Some(pos) = hover
        {
            let roto = options.roto_bezier
                || d.prim
                    .as_ref()
                    .is_some_and(|p| bae_motion::path::is_roto_bezier(stage, p));
            paint_hover_preview(painter, view, d, pos, shift, alt, roto);
        }
        paint_open_path(painter, view, d);
    }
    if let Some(cv) = &state.convert {
        let stroke = Stroke::new(1.0, cv.path.color);
        painter.extend(overlay::path_shapes(
            &cv.path.path,
            &cv.path.to_comp,
            view,
            stroke,
        ));
        if cv.path.is_spline()
            && let Some(ctrl) = &cv.path.spline
        {
            overlay::paint_spline_cage(painter, view, ctrl, &cv.path.to_comp, cv.path.color);
            overlay::paint_spline_points(
                painter,
                view,
                ctrl,
                &cv.path.to_comp,
                cv.path.color,
                Some(cv.index),
            );
            overlay::paint_weight_handle(painter, view, &cv.path.to_comp, ctrl, cv.index);
        } else {
            paint_handles(
                painter,
                view,
                &cv.path.path,
                &cv.path.to_comp,
                cv.index,
                cv.path.color,
            );
        }
    }
    Some(PenCursor {
        tool: acting,
        close,
    })
}

/// End the open path when it no longer applies: the Pen is not the tool any
/// more, another comp is active, its layer was deselected, or it was undone.
/// Otherwise pick up the created prim and follow the model (undo of a vertex).
/// Returns a shape path the Pen just created: AE selects it, so the
/// Selection tool edits its points right away.
fn sync_open_path(
    state: &mut PenState,
    stage: &bae_model::Stage,
    info: &CompInfo,
    comp: &EvaluatedComp,
    current: Tool,
    selected: &[PrimPath],
) -> Option<PrimPath> {
    let d = state.drawing.as_mut()?;
    let mut created = None;
    if d.prim.is_none()
        && let Some((container, before)) = &d.awaiting
        && let Some(new) = stage
            .children(container)
            .into_iter()
            .find(|c| !before.contains(c))
    {
        d.prim = match d.target {
            Target::Mask(_) => Some(new),
            _ => path_prim_of_group(stage, &new),
        };
        if !matches!(d.target, Target::Mask(_)) {
            created.clone_from(&d.prim);
        }
        d.awaiting = None;
    }
    let mut end = current != Tool::Pen || d.comp != info.path;
    if d.placing.is_none() {
        if let Some(prim) = &d.prim {
            if d.spline_mode != SplineMode::Bezier {
                let key_time = query::to_key_time(stage, prim, comp.time);
                if !stage.has_prim(prim) {
                    end = true;
                } else if let Some(ctrl) = spline::read_control(stage, prim, Some(key_time)) {
                    d.spline_pending_init = false;
                    if let Some(guard) = &d.resumed_from {
                        if guard.spline.as_ref() != Some(&ctrl) {
                            d.resumed_from = None;
                            if !d.preview_dirty && ctrl != d.spline {
                                d.spline = ctrl;
                                d.rebake_spline();
                            }
                        }
                    } else if !d.preview_dirty && ctrl != d.spline {
                        d.spline = ctrl;
                        d.rebake_spline();
                    }
                } else if !d.spline_pending_init {
                    match stage
                        .prim(prim)
                        .and_then(|v| query::static_value(&v, bae_motion::path::PATH_ATTR))
                    {
                        Some(Value::Bezier(b)) => {
                            if b.vertices.len() < d.spline.points.len() {
                                d.resumed_from = None;
                                d.spline = spline::convert_control(
                                    SplineMode::Bezier,
                                    None,
                                    &b,
                                    d.spline_mode,
                                );
                                d.rebake_spline();
                            }
                        }
                        _ => end = true,
                    }
                }
            } else if !stage.has_prim(prim) {
                end = true;
            } else {
                // Prefer the evaluated path so animated masks and shape paths reflect
                // keyframes at `comp.time` instead of a stale static `path` attribute.
                let stage_path = evaluated_bezier(comp, prim).or_else(|| {
                    stage
                        .prim(prim)
                        .and_then(|v| query::static_value(&v, bae_motion::path::PATH_ATTR))
                        .and_then(|v| match v {
                            Value::Bezier(b) => Some(std::sync::Arc::unwrap_or_clone(b)),
                            _ => None,
                        })
                });
                match stage_path {
                    Some(b) => {
                        if let Some(guard) = &d.resumed_from {
                            if b != guard.bezier {
                                d.resumed_from = None;
                                if b != d.path {
                                    d.path = b;
                                }
                            }
                        } else if b != d.path {
                            d.path = b;
                        }
                    }
                    None => end = true,
                }
            }
        }
        if let Some(layer) = d.layer(stage)
            && (d.prim.is_some() || !matches!(d.target, Target::NewLayer))
            && !selected.contains(&layer)
        {
            end = true;
        }
    }
    if end {
        state.drawing = None;
    }
    created
}

/// A Pen press at `pos`: close the open path on its first vertex, add a vertex
/// to it, or start a new path.
#[allow(clippy::too_many_arguments)]
fn start_vertex(
    state: &mut PenState,
    cx: &PanelContext<'_>,
    session: &SharedSession,
    info: &CompInfo,
    comp: &EvaluatedComp,
    view: &View,
    pos: Pos2,
    shift: bool,
    alt: bool,
    spline_mode: SplineMode,
    on: Option<&PrimPath>,
) {
    let at = view.to_comp(pos);
    if let Some(d) = state.drawing.as_mut() {
        if d.over_first(view, pos) {
            let (base_weight, base_in, base_out) = placing_base(d, 0);
            d.placing = Some(Placing {
                index: 0,
                origin: d.comp_point(0),
                press_origin: at,
                last: at,
                base_weight,
                base_in,
                base_out,
                closing: true,
                resuming: false,
                dragged: false,
            });
            return;
        }
        let at = d.candidate_point(view, pos, shift);
        let (index, base_weight) = if d.spline_mode != SplineMode::Bezier {
            let weight = if alt {
                0.0
            } else {
                d.spline_mode.default_weight()
            };
            d.push_spline_point(at, weight);
            (d.spline.points.len() - 1, weight)
        } else {
            d.push_vertex(at);
            (d.path.vertices.len() - 1, 0.0)
        };
        d.placing = Some(Placing {
            index,
            origin: at,
            press_origin: at,
            last: at,
            base_weight,
            base_in: [0.0, 0.0],
            base_out: [0.0, 0.0],
            closing: false,
            resuming: false,
            dragged: false,
        });
        return;
    }
    let tools = crate::tools::shared(cx.resources);
    let mask = tools.lock().options.creates_mask;
    let selected = session.lock().selected_layers.clone();
    let target = match on {
        Some(layer) => Target::Mask(layer.clone()),
        None => Target::of(cx.stage, &info.path, &selected, mask),
    };
    let to_comp = shape_tool::target_matrix(info, comp, &target, view);
    let color = shape_tool::preview_color(cx, &target, info, session.lock().info.color);
    let center_new_anchor = matches!(target, Target::NewLayer)
        && super::prefs::ViewerPrefs::current(cx.resources).center_shape_anchor;
    let mut d = PenPath {
        comp: info.path.clone(),
        target,
        center_new_anchor,
        to_comp,
        path: BezierPath {
            vertices: Vec::new(),
            in_tangents: Vec::new(),
            out_tangents: Vec::new(),
            closed: false,
            feather: Vec::new(),
        },
        spline_mode,
        spline: SplineControl::default(),
        spline_pending_init: spline_mode != SplineMode::Bezier,
        preview_dirty: false,
        resumed_from: None,
        prim: None,
        awaiting: None,
        placing: None,
        color,
    };
    let base_weight = if spline_mode != SplineMode::Bezier {
        let weight = if alt {
            0.0
        } else {
            spline_mode.default_weight()
        };
        d.push_spline_point(at, weight);
        weight
    } else {
        d.push_vertex(at);
        0.0
    };
    d.placing = Some(Placing {
        index: 0,
        origin: at,
        press_origin: at,
        last: at,
        base_weight,
        base_in: [0.0, 0.0],
        base_out: [0.0, 0.0],
        closing: false,
        resuming: false,
        dragged: false,
    });
    state.drawing = Some(d);
}

/// Write the open path to the model: the first vertex creates the shape or mask,
/// later ones edit its path.
fn commit(
    d: &mut PenPath,
    cx: &mut PanelContext<'_>,
    session: &SharedSession,
    info: &CompInfo,
    options: &ToolOptions,
) {
    let path = if d.spline_mode != SplineMode::Bezier {
        d.rebake_spline();
        d.path.clone()
    } else if options.roto_bezier {
        roto_bezier(&d.path)
    } else {
        d.path.clone()
    };
    if let Some(prim) = &d.prim {
        d.resumed_from = None;
        let had_spline = d.spline_mode == SplineMode::Bezier
            && spline::spline_mode(cx.stage, prim) != SplineMode::Bezier;
        let time = query::to_key_time(cx.stage, prim, session.lock().time(&info.path));
        if d.center_new_anchor
            && let Some(layer) = d.layer(cx.stage)
        {
            // The path remains in its original coordinates. Move the anchor and
            // compensate Position in the same undo step as each new vertex.
            let [x, y] = bae_motion::path::drawing_center(&path);
            let position = d.to_comp.project_point3(DVec3::new(x, y, 0.0));
            let mut edits = Vec::new();
            if d.spline_mode != SplineMode::Bezier {
                let mut clean = d.spline.sanitized(d.spline_mode);
                clean.snapshot = None;
                let encoded = spline::encode_control(&clean);
                edits.push(json!({"path": prim, "attr": spline::SPLINE_MODE_ATTR, "time": time, "value": Value::String(d.spline_mode.as_str().into())}));
                edits.push(json!({"path": prim, "attr": spline::SPLINE_DATA_ATTR, "time": time, "value": Value::String(encoded)}));
            }
            edits.push(json!({"path": prim, "attr": bae_motion::path::PATH_ATTR, "time": time, "value": Value::Bezier(path.clone().into())}));
            edits.push(json!({"path": layer, "attr": "transform:anchor_point", "time": time, "value": Value::Vec3([x, y, 0.0])}));
            // Separate Dimensions: the layer evaluates X / Y (/ Z) Position,
            // so those move (the combined value would leave the shape jumping).
            if bae_motion::dimensions::is_separated(cx.stage, &layer) {
                let axes = if crate::common::is_3d(cx.stage, &layer) {
                    3
                } else {
                    2
                };
                for (attr, v) in bae_motion::dimensions::COMPONENTS
                    .iter()
                    .zip(position.to_array())
                    .take(axes)
                {
                    edits.push(json!({"path": layer, "attr": attr, "time": time, "value": Value::Float(v)}));
                }
            } else {
                edits.push(json!({"path": layer, "attr": "transform:position", "time": time, "value": Value::Vec3(position.to_array())}));
            }
            d.preview_dirty = false;
            if had_spline {
                let ctrl =
                    spline::convert_control(SplineMode::Bezier, None, &path, SplineMode::Bezier);
                cx.one_step(|cx| {
                    cx.invoke_with(
                        "spline.set_points",
                        json!({
                            "path": prim,
                            "time": time,
                            "mode": SplineMode::Bezier,
                            "control": ctrl,
                        }),
                    );
                    cx.invoke_with("attr.set_many", json!({ "edits": edits }));
                });
            } else {
                cx.invoke_with("attr.set_many", json!({ "edits": edits }));
            }
            return;
        }
        d.preview_dirty = false;
        if d.spline_mode != SplineMode::Bezier {
            let mut clean = d.spline.sanitized(d.spline_mode);
            clean.snapshot = None;
            cx.invoke_with(
                "spline.set_points",
                json!({
                    "path": prim,
                    "time": time,
                    "mode": d.spline_mode,
                    "control": clean,
                }),
            );
            return;
        }
        if had_spline {
            let ctrl = spline::convert_control(SplineMode::Bezier, None, &path, SplineMode::Bezier);
            cx.one_step(|cx| {
                cx.invoke_with(
                    "spline.set_points",
                    json!({
                        "path": prim,
                        "time": time,
                        "mode": SplineMode::Bezier,
                        "control": ctrl,
                    }),
                );
                set_vertices(cx, session, info, prim, &path);
            });
            return;
        }
        set_vertices(cx, session, info, prim, &path);
        return;
    }
    if d.awaiting.is_some() {
        // The creating command has not run yet; the next commit sends all.
        return;
    }
    let g = Geometry {
        kind: ShapeKind::Path,
        position: [0.0, 0.0],
        size: None,
        roundness: 0.0,
        points: None,
        outer_radius: None,
        inner_radius: None,
        rotation: 0.0,
        outer_roundness: 0.0,
        inner_roundness: 0.0,
        path: Some(path),
    };
    let container_name = match d.target {
        Target::Mask(_) => "masks",
        _ => query::CONTENTS,
    };
    let Some(layer) = shape_tool::run(cx, session, info, &d.target, g, false, options, d.color)
    else {
        return;
    };
    if let Ok(container) = layer.child(container_name) {
        let before = cx.stage.children(&container);
        d.awaiting = Some((container, before));
    }
}

fn paint_handles(
    painter: &Painter,
    view: &View,
    path: &BezierPath,
    to_comp: &DMat4,
    i: usize,
    color: Color32,
) {
    let v = path.vertices[i];
    let vs = overlay::to_screen(view, to_comp, v);
    for t in [path.in_tangents[i], path.out_tangents[i]] {
        if t[0].hypot(t[1]) < 1e-9 {
            continue;
        }
        let h = overlay::to_screen(view, to_comp, [v[0] + t[0], v[1] + t[1]]);
        painter.line_segment([vs, h], Stroke::new(1.0, color));
        painter.circle_filled(h, view.point / 2.0, color);
    }
}

/// Lighter, translucent tint for hover curve previews so they read clearly on
/// both dark and light footage while staying distinct from committed segments.
pub(super) fn preview_color(color: Color32) -> Color32 {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    let lift = |c: u8| -> u8 { (f32::from(c) + (255.0 - f32::from(c)) * 0.3).round() as u8 };
    let alpha = (f32::from(a) * 0.52).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_unmultiplied(lift(r), lift(g), lift(b), alpha)
}

/// Simulated curve preview produced by placing the next point at `at` (or closing).
pub(super) struct HoverPreview {
    pub path: BezierPath,
    pub at: DVec2,
    pub closing: bool,
}

/// Pure simulation of the curve that hovering at `pos` will produce.
pub(super) fn hover_preview(
    d: &PenPath,
    view: &View,
    pos: Pos2,
    shift: bool,
    alt: bool,
    roto_bezier_opt: bool,
) -> Option<HoverPreview> {
    let count = d.point_count();
    if count == 0 {
        return None;
    }
    let last = count - 1;
    let closing = d.over_first(view, pos);
    let at = if closing {
        d.comp_point(0)
    } else {
        d.candidate_point(view, pos, shift)
    };
    if !closing && view.to_screen(at).distance(d.screen(view, last)) < 1.0 {
        return None;
    }
    let path = hover_preview_path(d, at, closing, alt, roto_bezier_opt);
    Some(HoverPreview { path, at, closing })
}

/// Simulate the preview `BezierPath` for `d` given comp-space candidate `at`.
pub(super) fn hover_preview_path(
    d: &PenPath,
    at: DVec2,
    closing: bool,
    alt: bool,
    roto_bezier_opt: bool,
) -> BezierPath {
    let count = d.point_count();
    debug_assert!(count >= 1);
    let last = count - 1;
    if d.spline_mode != SplineMode::Bezier {
        let mut preview_ctrl = SplineControl {
            closed: if closing { true } else { d.spline.closed },
            points: d.spline.points.clone(),
            snapshot: None,
        };
        if !closing {
            let weight = if alt {
                0.0
            } else {
                d.spline_mode.default_weight()
            };
            preview_ctrl
                .points
                .push(SplinePoint::new(d.to_local(at), weight));
        }
        return spline::bake_to_bezier(d.spline_mode, &preview_ctrl);
    }
    if roto_bezier_opt {
        let mut preview = d.path.clone();
        if closing {
            preview.closed = true;
        } else {
            preview.vertices.push(d.to_local(at));
            preview.in_tangents.push([0.0, 0.0]);
            preview.out_tangents.push([0.0, 0.0]);
        }
        return roto_bezier(&preview);
    }
    let end = if closing {
        d.path.vertices[0]
    } else {
        d.to_local(at)
    };
    let end_in = if closing {
        d.path.in_tangents[0]
    } else {
        [0.0, 0.0]
    };
    BezierPath {
        vertices: vec![d.path.vertices[last], end],
        in_tangents: vec![[0.0, 0.0], end_in],
        out_tangents: vec![d.path.out_tangents[last], [0.0, 0.0]],
        closed: false,
        feather: Vec::new(),
    }
}

/// Paint the translucent hover rubber-band curve and ghost candidate point before
/// the committed open path so unchanged segments and real vertices stay crisp on top.
fn paint_hover_preview(
    painter: &Painter,
    view: &View,
    d: &PenPath,
    pos: Pos2,
    shift: bool,
    alt: bool,
    roto_bezier_opt: bool,
) {
    let Some(preview) = hover_preview(d, view, pos, shift, alt, roto_bezier_opt) else {
        return;
    };
    let preview_col = preview_color(d.color);
    let preview_stroke = Stroke::new(1.0, preview_col);
    painter.extend(overlay::path_shapes(
        &preview.path,
        &d.to_comp,
        view,
        preview_stroke,
    ));
    let at_screen = view.to_screen(preview.at);
    if d.spline_mode != SplineMode::Bezier {
        let last = d.point_count() - 1;
        let cage_stroke = Stroke::new(1.0, preview_col.gamma_multiply(0.65));
        overlay::dashed_segment(
            painter,
            d.screen(view, last),
            at_screen,
            cage_stroke,
            4.0,
            3.0,
        );
        if !preview.closing {
            let r = (view.point / 2.0 + 1.0).max(3.5);
            let w = if alt {
                0.0
            } else {
                d.spline_mode.default_weight()
            };
            if w.abs() < overlay::CORNER_EPS {
                let pts = vec![
                    pos2(at_screen.x, at_screen.y - r),
                    pos2(at_screen.x + r, at_screen.y),
                    pos2(at_screen.x, at_screen.y + r),
                    pos2(at_screen.x - r, at_screen.y),
                ];
                painter.add(Shape::closed_line(pts, preview_stroke));
            } else {
                painter.circle_stroke(at_screen, r, preview_stroke);
            }
        }
    } else if !preview.closing {
        let r = Rect::from_center_size(at_screen, vec2(view.point, view.point));
        painter.rect_stroke(r, 0.0, preview_stroke, egui::StrokeKind::Middle);
    }
}

/// The open path: its segments, hollow vertices (or spline cage and control points)
/// with the last one filled, and the handles of the vertex being placed.
fn paint_open_path(painter: &Painter, view: &View, d: &PenPath) {
    let stroke = Stroke::new(1.0, d.color);
    painter.extend(overlay::path_shapes(&d.path, &d.to_comp, view, stroke));
    if d.spline_mode != SplineMode::Bezier {
        overlay::paint_spline_cage(painter, view, &d.spline, &d.to_comp, d.color);
        let n = d.spline.points.len();
        overlay::paint_spline_points(
            painter,
            view,
            &d.spline,
            &d.to_comp,
            d.color,
            n.checked_sub(1),
        );
        if let Some(pl) = &d.placing {
            if d.spline.closed || (pl.index > 0 && pl.index + 1 < d.spline.points.len()) {
                overlay::paint_weight_handle(painter, view, &d.to_comp, &d.spline, pl.index);
            } else if pl.dragged {
                overlay::paint_open_weight_indicator(
                    painter, view, &d.to_comp, &d.spline, pl.index,
                );
            }
        }
        return;
    }
    let n = d.path.vertices.len();
    for i in 0..n {
        let r = Rect::from_center_size(d.screen(view, i), vec2(view.point, view.point));
        if i + 1 == n {
            painter.rect_filled(r, 0.0, d.color);
        } else {
            painter.rect_filled(r, 0.0, Color32::from_black_alpha(160));
            painter.rect_stroke(r, 0.0, stroke, egui::StrokeKind::Middle);
        }
    }
    if let Some(pl) = &d.placing {
        paint_handles(painter, view, &d.path, &d.to_comp, pl.index, d.color);
    }
}
