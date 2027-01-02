//! Editing mask paths with the Selection tool (AE-SHP-044): click a vertex to
//! select it (Shift adds or removes), drag selected vertices, drag a selected
//! vertex's direction handle (a smooth vertex keeps its opposite handle in line),
//! arrow keys nudge and Delete removes selected vertices. Each gesture is one
//! `path.set_vertices` / `path.delete_vertex` (one undo step).

use bae_anim::glam::{DVec2, DVec3};
use bae_model::{BezierPath, PrimPath};
use bae_motion::query::{self, CompInfo};
use bae_motion::spline::{self, SplineControl, SplineMode};
use bae_ui::PanelContext;
use egui::{Painter, Pos2, Stroke};
use serde_json::json;

use super::overlay::{self, EditablePath};
use crate::render::View;
use crate::session::SharedSession;

/// Selected vertices of one path, and the masks selected whole.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct VertexSelection {
    pub prim: Option<PrimPath>,
    pub indices: Vec<usize>,
    /// Masks selected as a whole: their Timeline rows (AE selects only whole
    /// masks there), read from the session every frame. All their vertices
    /// show selected and move together.
    pub masks: Vec<PrimPath>,
}

impl VertexSelection {
    /// Deselect the vertices (the whole masks are the session's).
    pub fn clear(&mut self) {
        self.prim = None;
        self.indices.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.prim.is_none() || self.indices.is_empty()
    }

    fn has(&self, prim: &PrimPath, i: usize) -> bool {
        self.masks.contains(prim) || self.prim.as_ref() == Some(prim) && self.indices.contains(&i)
    }

    /// The selected vertices of `p`.
    fn of(&self, p: &EditablePath) -> Vec<usize> {
        if self.masks.contains(&p.prim) {
            (0..p.point_count()).collect()
        } else if self.prim.as_ref() == Some(&p.prim) {
            self.indices.clone()
        } else {
            Vec::new()
        }
    }
}

/// What the pointer is over on the editable paths.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Hit {
    /// A direction handle of a selected Bezier vertex.
    Handle {
        path: usize,
        index: usize,
        out: bool,
    },
    /// A weight handle of a selected spline control point.
    WeightHandle {
        path: usize,
        index: usize,
    },
    Vertex {
        path: usize,
        index: usize,
    },
}

/// The handle (of a selected vertex / control point) or vertex under `pos`.
pub(super) fn hit(
    paths: &[EditablePath],
    sel: &VertexSelection,
    view: &View,
    pos: Pos2,
) -> Option<Hit> {
    const VERTEX_CORE: f32 = 3.5;
    let mut best = overlay::nearest_vertex(paths, view, pos)
        .map(|(d, path, index)| (d, Hit::Vertex { path, index }));
    if let Some((d, vertex)) = best
        && d <= VERTEX_CORE
    {
        return Some(vertex);
    }
    let mut consider = |tip: Pos2, radius: f32, handle: Hit| {
        let distance = tip.distance(pos);
        if distance <= radius && best.is_none_or(|(d, _)| distance < d) {
            best = Some((distance, handle));
        }
    };
    for (pi, p) in paths.iter().enumerate() {
        if p.is_spline()
            && let Some(ctrl) = &p.spline
        {
            for i in sel.of(p) {
                if let Some((_, h)) = overlay::weight_handle_screen(view, &p.to_comp, ctrl, i) {
                    consider(h, 6.0, Hit::WeightHandle { path: pi, index: i });
                }
            }
            continue;
        }
        for i in sel.of(p) {
            if i >= p.path.vertices.len() {
                continue;
            }
            for (out, t) in [
                (false, p.path.in_tangents[i]),
                (true, p.path.out_tangents[i]),
            ] {
                if t[0].hypot(t[1]) < 1e-9 {
                    continue;
                }
                let v = p.path.vertices[i];
                let h = overlay::to_screen(view, &p.to_comp, [v[0] + t[0], v[1] + t[1]]);
                consider(
                    h,
                    5.0,
                    Hit::Handle {
                        path: pi,
                        index: i,
                        out,
                    },
                );
            }
        }
    }
    best.map(|(_, hit)| hit)
}

/// A press on a vertex: select it (Shift toggles; an already selected vertex
/// keeps the selection so several can be dragged).
pub(super) fn press_vertex(sel: &mut VertexSelection, prim: &PrimPath, i: usize, shift: bool) {
    if sel.prim.as_ref() != Some(prim) {
        sel.prim = Some(prim.clone());
        sel.indices.clear();
    }
    if shift {
        if let Some(k) = sel.indices.iter().position(|x| *x == i) {
            sel.indices.remove(k);
        } else {
            sel.indices.push(i);
        }
    } else if !sel.indices.contains(&i) {
        sel.indices = vec![i];
    }
}

/// A drag of vertices, a Bezier direction handle, or a spline weight handle.
pub(super) struct PathDrag {
    path: EditablePath,
    now: BezierPath,
    now_spline: Option<SplineControl>,
    what: Hit,
    indices: Vec<usize>,
    /// Other masks selected whole: they move with the dragged vertices.
    others: Vec<(EditablePath, BezierPath, Option<SplineControl>)>,
    start: DVec2,
    /// Weight change per comp pixel, projected onto the displayed handle axis.
    weight_per_pixel: DVec2,
    /// Guide and grid lines the grabbed vertex snaps to (`(vertical, at)`,
    /// comp pixels) and how near it must come.
    lines: Vec<(bool, f64)>,
    line_snap: f64,
}

impl PathDrag {
    pub fn new(path: EditablePath, what: Hit, sel: &VertexSelection, start: DVec2) -> Self {
        let now_spline = path.spline.clone().filter(|_| path.is_spline());
        PathDrag {
            now: path.path.clone(),
            now_spline,
            indices: sel.of(&path),
            path,
            what,
            others: Vec::new(),
            start,
            weight_per_pixel: DVec2::ZERO,
            lines: Vec::new(),
            line_snap: 0.0,
        }
    }

    /// Use the same projected axis as the painted handle, including non-square pixels.
    pub fn with_weight_view(mut self, view: &View) -> Self {
        if let (Hit::WeightHandle { index, .. }, Some(ctrl)) = (self.what, &self.now_spline) {
            let dir = overlay::weight_handle_screen_dir(view, &self.path.to_comp, ctrl, index);
            self.weight_per_pixel = DVec2::new(f64::from(dir.x * view.aspect), f64::from(dir.y))
                * (f64::from(view.scale) / f64::from(overlay::WEIGHT_HANDLE_LEN));
        }
        self
    }

    /// Move these masks (selected whole) along with a vertex drag.
    pub fn with_others(mut self, others: Vec<EditablePath>) -> Self {
        self.others = others
            .into_iter()
            .filter(|p| p.prim != self.path.prim)
            .map(|p| {
                let now = p.path.clone();
                let now_spline = p.spline.clone().filter(|_| p.is_spline());
                (p, now, now_spline)
            })
            .collect();
        self
    }

    /// Snap the grabbed vertex to these guide and grid lines (AE: Snap to
    /// Guides / Grid apply to mask and shape vertices too).
    pub fn with_lines(mut self, lines: Vec<(bool, f64)>, distance: f64) -> Self {
        self.lines = lines;
        self.line_snap = distance;
        self
    }

    /// `d` moved so the grabbed vertex lands on a line within reach, each axis
    /// on its own.
    fn snapped(&self, mut d: DVec2) -> DVec2 {
        let Hit::Vertex { index, .. } = self.what else {
            return d;
        };
        let v = if self.path.is_spline() {
            self.path
                .spline
                .as_ref()
                .and_then(|c| c.points.get(index))
                .map(|pt| pt.pos)
        } else {
            self.path.path.vertices.get(index).copied()
        };
        let Some(v) = v else {
            return d;
        };
        let at = self
            .path
            .to_comp
            .project_point3(DVec3::new(v[0], v[1], 0.0));
        let to = DVec2::new(at.x, at.y) + d;
        for (vertical, value) in [(true, to.x), (false, to.y)] {
            if let Some((_, line)) = self
                .lines
                .iter()
                .filter(|(vv, l)| *vv == vertical && (value - l).abs() <= self.line_snap)
                .min_by(|a, b| (value - a.1).abs().total_cmp(&(value - b.1).abs()))
            {
                if vertical {
                    d.x += line - value;
                } else {
                    d.y += line - value;
                }
            }
        }
        d
    }

    fn local_vector(&self, d: DVec2) -> [f64; 2] {
        local_vector(&self.path, self.start, d)
    }

    /// Follow the pointer (comp space).
    pub fn update(&mut self, p: DVec2, shift: bool) {
        let mut d = p - self.start;
        let base = &self.path.path;
        self.now = base.clone();
        self.now_spline = self.path.spline.clone().filter(|_| self.path.is_spline());
        match self.what {
            Hit::Vertex { .. } => {
                if shift {
                    if d.x.abs() > d.y.abs() {
                        d.y = 0.0;
                    } else {
                        d.x = 0.0;
                    }
                }
                let d = self.snapped(d);
                let l = self.local_vector(d);
                if self.path.is_spline()
                    && let Some(mut ctrl) = self.path.spline.clone()
                {
                    for &i in &self.indices {
                        if let Some(pt) = ctrl.points.get_mut(i) {
                            pt.pos = [pt.pos[0] + l[0], pt.pos[1] + l[1]];
                        }
                    }
                    ctrl.snapshot = None;
                    self.now = self.path.bake_spline(&ctrl);
                    self.now_spline = Some(ctrl);
                } else {
                    for &i in &self.indices {
                        if let Some(v) = self.now.vertices.get_mut(i) {
                            *v = [v[0] + l[0], v[1] + l[1]];
                        }
                    }
                }
                for (p, now, now_spline) in &mut self.others {
                    let l = local_vector(p, self.start, d);
                    if p.is_spline()
                        && let Some(mut ctrl) = p.spline.clone()
                    {
                        for pt in &mut ctrl.points {
                            pt.pos = [pt.pos[0] + l[0], pt.pos[1] + l[1]];
                        }
                        ctrl.snapshot = None;
                        *now = p.bake_spline(&ctrl);
                        *now_spline = Some(ctrl);
                    } else {
                        *now = p.path.clone();
                        for v in &mut now.vertices {
                            *v = [v[0] + l[0], v[1] + l[1]];
                        }
                    }
                }
            }
            Hit::WeightHandle { index, .. } => {
                if self.path.is_spline()
                    && let Some(mut ctrl) = self.path.spline.clone()
                    && let Some(pt) = ctrl.points.get_mut(index)
                {
                    let delta = d.dot(self.weight_per_pixel);
                    let (min_w, max_w) = self.path.spline_mode.weight_range();
                    pt.weight = spline::clamp_finite(pt.weight + delta, min_w, max_w);
                    ctrl.snapshot = None;
                    self.now = self.path.bake_spline(&ctrl);
                    self.now_spline = Some(ctrl);
                }
            }
            Hit::Handle { index, out, .. } => {
                let v = base.vertices[index];
                let (own, other) = if out {
                    (base.out_tangents[index], base.in_tangents[index])
                } else {
                    (base.in_tangents[index], base.out_tangents[index])
                };
                let l = self.local_vector(d);
                let new = [own[0] + l[0], own[1] + l[1]];
                // A smooth vertex (handles in line) keeps the opposite handle in
                // line, with its own length.
                let cross = own[0] * other[1] - own[1] * other[0];
                let dot = own[0] * other[0] + own[1] * other[1];
                let lo = other[0].hypot(other[1]);
                let ln = new[0].hypot(new[1]);
                let smooth = lo > 1e-9
                    && own[0].hypot(own[1]) > 1e-9
                    && dot < 0.0
                    && cross.abs() < 1e-6 * lo.max(1.0) * own[0].hypot(own[1]).max(1.0);
                let opposite =
                    (smooth && ln > 1e-9).then(|| [-new[0] / ln * lo, -new[1] / ln * lo]);
                let _ = v;
                if out {
                    self.now.out_tangents[index] = new;
                    if let Some(o) = opposite {
                        self.now.in_tangents[index] = o;
                    }
                } else {
                    self.now.in_tangents[index] = new;
                    if let Some(o) = opposite {
                        self.now.out_tangents[index] = o;
                    }
                }
            }
        }
    }

    pub fn changed(&self) -> bool {
        self.now != self.path.path
            || self.now_spline != self.path.spline
            || self
                .others
                .iter()
                .any(|(p, now, s)| *now != p.path || *s != p.spline)
    }

    /// One undo step, for every mask moved.
    pub fn commit(&self, cx: &mut PanelContext<'_>, session: &SharedSession, info: &CompInfo) {
        if self.others.is_empty() {
            if let Some(ctrl) = &self.now_spline
                && self.path.is_spline()
            {
                set_spline(
                    cx,
                    session,
                    info,
                    &self.path.prim,
                    self.path.spline_mode,
                    ctrl,
                );
            } else {
                set_vertices(cx, session, info, &self.path.prim, &self.now);
            }
            return;
        }
        cx.one_step(|cx| {
            let main = std::iter::once((
                &self.path.prim,
                self.path.spline_mode,
                &self.now,
                &self.now_spline,
            ));
            let rest = self
                .others
                .iter()
                .map(|(p, now, s)| (&p.prim, p.spline_mode, now, s));
            for (prim, mode, path, ctrl) in main.chain(rest) {
                if let Some(ctrl) = ctrl
                    && mode != SplineMode::Bezier
                {
                    set_spline(cx, session, info, prim, mode, ctrl);
                } else {
                    let params = vertices_params(cx, session, info, prim, path);
                    cx.invoke_with("path.set_vertices", params);
                }
            }
        });
    }

    /// Every path being moved and its value now.
    pub fn previews(&self) -> Vec<(PrimPath, BezierPath)> {
        std::iter::once((self.path.prim.clone(), self.now.clone()))
            .chain(
                self.others
                    .iter()
                    .map(|(p, now, _)| (p.prim.clone(), now.clone())),
            )
            .collect()
    }

    /// Carry the cage and curve together, including masks moved as a group.
    pub fn editable_previews(&self) -> Vec<EditablePath> {
        std::iter::once(self.preview())
            .chain(self.others.iter().map(|(p, path, spline)| EditablePath {
                path: path.clone(),
                spline: spline.clone(),
                ..p.clone()
            }))
            .collect()
    }

    pub fn includes(&self, prim: &PrimPath) -> bool {
        &self.path.prim == prim || self.others.iter().any(|(p, ..)| &p.prim == prim)
    }

    /// The path being edited, for drawing.
    pub fn preview(&self) -> EditablePath {
        EditablePath {
            path: self.now.clone(),
            spline: self.now_spline.clone().or_else(|| self.path.spline.clone()),
            ..self.path.clone()
        }
    }

    pub fn prim(&self) -> &PrimPath {
        &self.path.prim
    }
}

pub(super) fn set_spline(
    cx: &mut PanelContext<'_>,
    session: &SharedSession,
    info: &CompInfo,
    prim: &PrimPath,
    mode: SplineMode,
    control: &SplineControl,
) {
    let time = session.lock().time(&info.path);
    let mut clean = control.sanitized(mode);
    clean.snapshot = None;
    cx.invoke_with(
        "spline.set_points",
        json!({
            "path": prim,
            "time": query::to_key_time(cx.stage, prim, time),
            "mode": mode,
            "control": clean,
        }),
    );
}

pub(super) fn set_vertices(
    cx: &mut PanelContext<'_>,
    session: &SharedSession,
    info: &CompInfo,
    prim: &PrimPath,
    path: &BezierPath,
) {
    set_vertices_with_edit(cx, session, info, prim, path, None);
}

pub(super) fn edit_only_current_mask(cx: &PanelContext<'_>, prim: &PrimPath) -> bool {
    cx.stage
        .prim(prim)
        .is_some_and(|v| v.is_a(&bae_model::PrimType::MASK))
        && !crate::prefs::current(cx.resources)
            .bool("composition.preserve_constant_vertex_feather_count")
}

/// `d` (comp space) in `p`'s layer space.
fn local_vector(p: &EditablePath, start: DVec2, d: DVec2) -> [f64; 2] {
    // A perspective displacement depends on where the drag started.
    let a = p.to_local(start);
    let b = p.to_local(start + d);
    [b[0] - a[0], b[1] - a[1]]
}

fn vertices_params(
    cx: &PanelContext<'_>,
    session: &SharedSession,
    info: &CompInfo,
    prim: &PrimPath,
    path: &BezierPath,
) -> serde_json::Value {
    let time = session.lock().time(&info.path);
    let mut params = serde_json::to_value(path).unwrap();
    params["path"] = json!(prim);
    params["time"] = json!(query::to_key_time(cx.stage, prim, time));
    params
}

pub(super) fn set_vertices_with_edit(
    cx: &mut PanelContext<'_>,
    session: &SharedSession,
    info: &CompInfo,
    prim: &PrimPath,
    path: &BezierPath,
    edit: Option<bae_motion::path::MaskTopologyEdit>,
) {
    let mut params = vertices_params(cx, session, info, prim, path);
    if let Some(edit) = edit
        && crate::prefs::current(cx.resources)
            .bool("composition.preserve_constant_vertex_feather_count")
    {
        params["topology"] = json!(edit);
    }
    cx.invoke_with("path.set_vertices", params);
}

/// Delete with vertices selected: remove them (highest index first, one
/// command each; AE keeps at least one vertex).
pub(super) fn delete(
    cx: &mut PanelContext<'_>,
    session: &SharedSession,
    info: &CompInfo,
    paths: &[EditablePath],
    sel: &VertexSelection,
) -> bool {
    let Some(p) = paths.iter().find(|p| sel.prim.as_ref() == Some(&p.prim)) else {
        return false;
    };
    if p.is_spline()
        && let Some(ctrl) = &p.spline
    {
        let mut idx: Vec<usize> = sel
            .indices
            .iter()
            .copied()
            .filter(|i| *i < ctrl.points.len())
            .collect();
        idx.sort_unstable();
        idx.dedup();
        if idx.is_empty() {
            return false;
        }
        if ctrl.points.len().saturating_sub(idx.len()) == 0 {
            idx.remove(0);
        }
        let mut next = ctrl.clone();
        for &i in idx.iter().rev() {
            next = spline::remove_control_point(&next, i);
        }
        set_spline(cx, session, info, &p.prim, p.spline_mode, &next);
        return true;
    }
    let mut idx: Vec<usize> = sel
        .indices
        .iter()
        .copied()
        .filter(|i| *i < p.path.vertices.len())
        .collect();
    idx.sort_unstable();
    idx.dedup();
    if idx.is_empty() {
        return false;
    }
    let keep = p.path.vertices.len().saturating_sub(idx.len());
    if keep == 0 {
        idx.remove(0);
    }
    let mut path = p.path.clone();
    for &i in idx.iter().rev() {
        path = bae_motion::path::remove(&path, i);
    }
    // One undo step: the whole path at once.
    set_vertices_with_edit(
        cx,
        session,
        info,
        &p.prim,
        &path,
        Some(bae_motion::path::MaskTopologyEdit::RemoveVertices(idx)),
    );
    true
}

/// The paths of a selected shape group (AE, before one of them is edited):
/// each vertex a small dot, the first one ringed.
pub(super) fn paint_dots(painter: &Painter, view: &View, paths: &[EditablePath]) {
    for p in paths {
        for i in 0..p.point_count() {
            let Some(c) = p.control_screen(view, i) else {
                continue;
            };
            painter.circle_filled(c, 3.0, p.color);
            if i == 0 {
                painter.circle_stroke(c, 5.0, Stroke::new(1.0, p.color));
            }
        }
    }
}

/// Mask paths of the selected layers with their vertices (selected ones filled)
/// and the handles of the selected vertices (or spline cages, points, and weight handles).
pub(super) fn paint(
    painter: &Painter,
    view: &View,
    paths: &[EditablePath],
    sel: &VertexSelection,
    filled: Option<&PrimPath>,
) {
    // AE 26 with Path Point Size 5: hollow 7 pt squares, selected ones filled
    // 9 pt, the first vertex ringed by an 11 pt square.
    let square = |c: egui::Pos2, side: f32| {
        egui::Rect::from_center_size(
            egui::pos2(c.x.round() + 0.5, c.y.round() + 0.5),
            egui::vec2(side, side),
        )
    };
    for p in paths {
        if p.is_spline()
            && let Some(ctrl) = &p.spline
        {
            overlay::paint_spline_cage(painter, view, ctrl, &p.to_comp, p.color);
            for (i, pt) in ctrl.points.iter().enumerate() {
                let selected = sel.has(&p.prim, i);
                overlay::paint_spline_point(
                    painter,
                    view,
                    &p.to_comp,
                    *pt,
                    selected,
                    i == 0,
                    p.color,
                );
                if selected {
                    overlay::paint_weight_handle(painter, view, &p.to_comp, ctrl, i);
                }
            }
            continue;
        }
        for i in 0..p.path.vertices.len() {
            let vs = p.screen(view, i);
            if sel.has(&p.prim, i) || filled == Some(&p.prim) {
                overlay::handle_square(painter, square(vs, view.point + 4.0), p.color);
                let v = p.path.vertices[i];
                for t in [p.path.in_tangents[i], p.path.out_tangents[i]] {
                    if t[0].hypot(t[1]) < 1e-9 {
                        continue;
                    }
                    let h = overlay::to_screen(view, &p.to_comp, [v[0] + t[0], v[1] + t[1]]);
                    painter.line_segment([vs, h], Stroke::new(1.0, p.color));
                    overlay::handle_dot(painter, h, view.point / 2.0 + 0.5, p.color);
                }
            } else {
                let rect = square(vs, view.point + 2.0);
                overlay::handle_square(painter, rect, egui::Color32::TRANSPARENT);
                painter.rect_stroke(
                    rect,
                    0.0,
                    Stroke::new(1.0, p.color),
                    egui::StrokeKind::Inside,
                );
            }
            if i == 0 {
                painter.rect_stroke(
                    square(vs, view.point + 6.0),
                    0.0,
                    Stroke::new(1.0, p.color),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bae_anim::glam::DMat4;
    use spline::SplinePoint;

    fn fixture(mode: SplineMode, weight: f64) -> (EditablePath, VertexSelection, View) {
        let ctrl = SplineControl {
            closed: false,
            points: vec![
                SplinePoint::new([0.0, 40.0], 0.0),
                SplinePoint::new([40.0, 40.0], weight),
                SplinePoint::new([80.0, 0.0], 0.0),
            ],
            snapshot: None,
        };
        let path = EditablePath {
            prim: PrimPath::new("/mask").unwrap(),
            path: spline::bake_to_bezier(mode, &ctrl),
            to_comp: DMat4::IDENTITY,
            color: egui::Color32::WHITE,
            spline_mode: mode,
            spline: (mode != SplineMode::Bezier).then_some(ctrl),
            spline_time: None,
        };
        let mut sel = VertexSelection::default();
        press_vertex(&mut sel, &path.prim, 1, false);
        let view = View {
            origin: Pos2::ZERO,
            scale: 1.0,
            aspect: 1.0,
            point: 5.0,
            camera: None,
        };
        (path, sel, view)
    }

    #[test]
    fn short_tangent_respects_vertex_core_distance_and_ties() {
        let (mut p, sel, view) = fixture(SplineMode::Bezier, 0.0);
        p.path.out_tangents[1] = [3.0, 0.0];
        let pick =
            |p: &EditablePath, x| hit(std::slice::from_ref(p), &sel, &view, egui::pos2(x, 40.0));
        let vertex = Some(Hit::Vertex { path: 0, index: 1 });
        assert_eq!(pick(&p, 40.0), vertex);
        assert_eq!(pick(&p, 43.5), vertex);
        p.path.out_tangents[1] = [8.0, 0.0];
        assert_eq!(pick(&p, 44.0), vertex);
        assert!(matches!(
            pick(&p, 44.5),
            Some(Hit::Handle { out: true, .. })
        ));
        p.path.vertices[0] = [38.0, 40.0];
        assert_eq!(pick(&p, 40.0), vertex);
    }

    #[test]
    fn hard_corner_weight_can_be_dragged_on_the_displayed_axis() {
        for mode in [SplineMode::BSpline, SplineMode::XSpline] {
            for weight in [0.0, 0.01, 0.12, 0.15, 0.25] {
                let (p, sel, mut view) = fixture(mode, weight);
                view.aspect = 2.0;
                view.scale = 1.5;
                let ctrl = p.spline.as_ref().unwrap();
                assert!(overlay::weight_handle_screen(&view, &p.to_comp, ctrl, 0).is_none());
                let (vs, h) = overlay::weight_handle_screen(&view, &p.to_comp, ctrl, 1).unwrap();
                let dir = overlay::weight_handle_screen_dir(&view, &p.to_comp, ctrl, 1);
                let paths = std::slice::from_ref(&p);
                assert_eq!(
                    hit(paths, &sel, &view, vs),
                    Some(Hit::Vertex { path: 0, index: 1 })
                );
                let what = hit(paths, &sel, &view, h).unwrap();
                assert_eq!(what, Hit::WeightHandle { path: 0, index: 1 });
                let mut d = PathDrag::new(p, what, &sel, view.to_comp(h)).with_weight_view(&view);
                d.update(view.to_comp(h + dir * 9.0), false);
                let moved = d.now_spline.as_ref().unwrap().points[1];
                assert!((moved.weight - weight - 0.25).abs() < 1e-5);
                assert_eq!(moved.pos, [40.0, 40.0]);
            }
        }
    }
}
