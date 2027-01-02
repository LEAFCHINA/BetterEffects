//! Viewer overlays for layer-local mask and shape paths.

use bae_anim::EvaluatedComp;
use bae_anim::glam::{DMat4, DVec2, DVec3};
use bae_model::{BezierPath, PrimPath, Stage, Time, Value};
use bae_motion::query;
use bae_motion::spline::{SplineControl, SplineMode, SplinePoint};
use egui::{Color32, Painter, Pos2, Shape, Stroke, Vec2, pos2, vec2};

use crate::render::View;

/// Keep the edge dark over footage, even when Light inverts workbench grays.
pub(super) fn handle_edge() -> Stroke {
    Stroke::new(1.25, Color32::from_rgb(16, 16, 25))
}

pub(super) fn handle_dot(painter: &Painter, centre: Pos2, radius: f32, ink: Color32) {
    let edge = handle_edge();
    painter.circle(centre, radius + edge.width * 0.5, ink, edge);
}

pub(super) fn handle_square(painter: &Painter, rect: egui::Rect, ink: Color32) {
    painter.rect(rect, 0.0, ink, handle_edge(), egui::StrokeKind::Outside);
}

/// Draw the wireframes of visible component layers in a collapsed composition:
/// where the pre-comps around them (`outer`) place 3D layers, and where they
/// place 2D ones (`flat`, also under a 3D pre-comp layer).
pub(super) fn precomp_bounds(
    painter: &Painter,
    layer: &bae_anim::EvaluatedLayer,
    view: &View,
    outer: &crate::render::Affine,
    flat: &crate::render::Affine,
    color: Color32,
) {
    if !layer.switches.collapse_transformation {
        return;
    }
    let bae_anim::LayerSource::Comp {
        nested: Some(comp), ..
    } = &layer.source
    else {
        return;
    };
    let outer = outer.then(&layer.world_matrix);
    let flat = flat.then(&layer.flat_matrix);
    for child in comp.layers.iter().filter(|l| {
        l.visible
            && !matches!(
                l.kind,
                bae_model::LayerKind::Camera | bae_model::LayerKind::Light
            )
    }) {
        let three_d = crate::render::is_3d(child);
        let place = if three_d { &outer } else { &flat };
        if let Some(quad) = crate::render::projected_bounds(child, view, place, three_d) {
            painter.add(Shape::closed_line(quad.to_vec(), Stroke::new(1.0, color)));
        }
        precomp_bounds(painter, child, view, &outer, &flat, color);
    }
}

/// Screen position of a point in a layer's space.
pub(super) fn to_screen(view: &View, m: &DMat4, p: [f64; 2]) -> Pos2 {
    let w = m.project_point3(DVec3::new(p[0], p[1], 0.0));
    view.to_screen(DVec2::new(w.x, w.y))
}

/// `path` (in the space `m` maps to comp space) as lines on the screen: as few as can be, and
/// straight where the path is, for every selected layer has its paths drawn in every frame.
pub(crate) fn path_shapes(path: &BezierPath, m: &DMat4, view: &View, stroke: Stroke) -> Vec<Shape> {
    let n = path.vertices.len();
    if n == 0 || !path.is_consistent() {
        return Vec::new();
    }
    let segments = if path.closed { n } else { n - 1 };
    let mut points = Vec::with_capacity(n);
    let mut from = to_screen(view, m, path.vertices[0]);
    points.push(from);
    for i in 0..segments {
        let j = (i + 1) % n;
        let to = to_screen(view, m, path.vertices[j]);
        let (out, back) = (path.out_tangents[i], path.in_tangents[j]);
        if out != [0.0; 2] || back != [0.0; 2] {
            let add = |a: [f64; 2], b: [f64; 2]| [a[0] + b[0], a[1] + b[1]];
            let c = to_screen(view, m, add(path.vertices[i], out));
            let d = to_screen(view, m, add(path.vertices[j], back));
            flatten([from, c, d, to], &mut points);
        }
        points.push(to);
        from = to;
    }
    if path.closed {
        points.pop();
    }
    stroke_polyline(points, path.closed, stroke)
}

/// Stroke a polyline while splitting at sharp corners so `epaint`'s unclamped miter joins
/// never spike across the viewport.
pub(super) fn stroke_polyline(points: Vec<Pos2>, closed: bool, stroke: Stroke) -> Vec<Shape> {
    let mut clean: Vec<Pos2> = Vec::with_capacity(points.len());
    for p in points {
        if !p.x.is_finite() || !p.y.is_finite() {
            continue;
        }
        if clean.last().is_none_or(|prev| prev.distance_sq(p) > 1e-6) {
            clean.push(p);
        }
    }
    if closed {
        while clean.len() > 1 && clean.last().unwrap().distance_sq(clean[0]) <= 1e-6 {
            clean.pop();
        }
    }
    let n = clean.len();
    if n < 2 {
        return Vec::new();
    }
    if n == 2 {
        return vec![Shape::line(clean, stroke)];
    }
    // The corners of a line are pointed, and the point of a sharp one is far off: a line ends
    // there and another begins.
    let sharp = |&k: &usize| {
        let [a, b, c] = [k + n - 1, k, k + 1].map(|k| clean[k % n]);
        (b - a).dot(c - b) < 0.0
    };
    let mut ends: Vec<usize> = match closed {
        true => (0..n).filter(sharp).collect(),
        false => (1..n - 1).filter(sharp).collect(),
    };
    match (closed, ends.first().copied()) {
        (true, None) => return vec![Shape::closed_line(clean, stroke)],
        (false, None) => return vec![Shape::line(clean, stroke)],
        // Around to where the first begins.
        (true, Some(first)) => ends.push(first + n),
        (false, Some(_)) => {
            ends.insert(0, 0);
            ends.push(n - 1);
        }
    }
    let line = |from: usize, to: usize| (from..=to).map(|k| clean[k % n]).collect();
    ends.windows(2)
        .map(|e| Shape::line(line(e[0], e[1]), stroke))
        .collect()
}

/// Points between the ends of a curve, close enough that a line through them is nowhere more than
/// a tenth of a pixel off.
fn flatten(curve: [Pos2; 4], out: &mut Vec<Pos2>) {
    let [a, b, c, d] = curve.map(Pos2::to_vec2);
    let bend = (a - 2.0 * b + c).length().max((b - 2.0 * c + d).length());
    // (Half the second derivative, 6 * `bend` at most, over 4 n^2.)
    let steps = (0.75 * bend / 0.1).sqrt().ceil().clamp(1.0, 200.0);
    for i in 1..steps as usize {
        let t = i as f32 / steps;
        let u = 1.0 - t;
        let at = u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d;
        out.push(at.to_pos2());
    }
}

/// A mask's outline color (its `color` attribute).
pub(crate) fn mask_color(stage: &Stage, mask: &PrimPath) -> Color32 {
    let c = stage
        .prim(mask)
        .and_then(|v| query::static_value(&v, "color"))
        .and_then(|v| match v {
            Value::Color(c) => Some(c),
            _ => None,
        })
        .unwrap_or([1.0, 1.0, 0.0, 1.0]);
    let u = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgb(u(c[0]), u(c[1]), u(c[2]))
}

/// Show a mask or shape path being edited in the evaluated comp, so the
/// picture follows the drag (#593): the mask's shape, or the Path item's
/// `path` in the layer's contents (copied on write: contents are shared).
pub(crate) fn apply_path_preview(comp: &mut EvaluatedComp, prim: &PrimPath, path: &BezierPath) {
    fn holds(items: &[bae_anim::EvaluatedPrim], prim: &PrimPath) -> bool {
        items
            .iter()
            .any(|i| i.path == *prim || holds(&i.children, prim))
    }
    fn patch(
        items: &mut std::sync::Arc<[bae_anim::EvaluatedPrim]>,
        prim: &PrimPath,
        path: &BezierPath,
    ) -> bool {
        let Some(i) = items
            .iter()
            .position(|item| item.path == *prim || holds(&item.children, prim))
        else {
            return false;
        };
        let item = &mut std::sync::Arc::make_mut(items)[i];
        if item.path != *prim {
            return patch(&mut item.children, prim, path);
        }
        item.attrs
            .insert("path", Value::Bezier(path.clone().into()));
        true
    }
    for layer in &mut comp.layers {
        if let Some(m) = layer.masks.iter_mut().find(|m| m.path == *prim) {
            m.shape = path.clone();
            return;
        }
        if patch(&mut layer.contents, prim, path) {
            return;
        }
    }
}

/// Mask vertices stay in layer space, including masks used as effect
/// parameters. Embed the camera's plane homography so the same map and its
/// inverse serve the outline, vertex handles and pointer edits.
pub(crate) fn mask_matrix(
    comp: &EvaluatedComp,
    layer: &bae_anim::EvaluatedLayer,
    view: Option<&View>,
) -> DMat4 {
    if !layer.switches.three_d {
        return layer.world_matrix;
    }
    let size = DVec2::new(comp.width.into(), comp.height.into());
    let camera = view
        .and_then(|v| v.camera)
        .map_or_else(|| super::view3d::active_camera(comp, size), |(c, _)| c);
    let h = camera.plane_homography(&layer.world_matrix, size);
    let column = |v: DVec3| bae_anim::glam::DVec4::new(v.x, v.y, 0., v.z);
    DMat4::from_cols(
        column(h.x_axis),
        column(h.y_axis),
        bae_anim::glam::DVec4::Z,
        column(h.z_axis),
    )
}

/// Mask outlines of the selected layers.
pub(super) fn masks(
    stage: &Stage,
    comp: &EvaluatedComp,
    view: &View,
    selected: &[PrimPath],
    painted: impl Fn(&PrimPath) -> bool,
) -> Shape {
    let mut outlines = Vec::new();
    for l in crate::common::layers_in(comp, selected) {
        for m in l.masks.iter().filter(|m| {
            crate::masks::shown(stage, &l.path, &m.path)
                && (!painted(&m.path) || crate::masks::locked(stage, &m.path))
        }) {
            let stroke = Stroke::new(1.0, mask_color(stage, &m.path));
            outlines.extend(path_shapes(
                &m.shape,
                &mask_matrix(comp, l, Some(view)),
                view,
                stroke,
            ));
        }
    }
    Shape::Vec(outlines)
}

/// Screen points per unit spline weight along the weight handle direction.
pub(super) const WEIGHT_HANDLE_LEN: f32 = 36.0;
/// Weight magnitude below which a spline control point is drawn and treated as a hard corner.
pub(super) const CORNER_EPS: f64 = 1e-4;
/// Keep the grab point outside the vertex even for a hard corner.
const WEIGHT_HANDLE_MIN_PX: f32 = 9.0;

/// A path the pen and vertex tools can edit: a mask of a selected layer, or a
/// Bezier Path in a selected shape layer.
#[derive(Clone, Debug)]
pub(crate) struct EditablePath {
    /// The mask or shape Path prim.
    pub prim: PrimPath,
    /// Its value at the current time, in its own space.
    pub path: BezierPath,
    /// Path space → comp space.
    pub to_comp: DMat4,
    pub color: Color32,
    /// Active spline solver mode (`Bezier` for standard AE paths).
    pub spline_mode: SplineMode,
    /// Control polygon when `spline_mode` is B-Spline or X-Spline.
    pub spline: Option<SplineControl>,
    /// Layer key time used when reading `spline` from the stage.
    pub spline_time: Option<Time>,
}

impl EditablePath {
    /// Whether this path is authored as a B-Spline or X-Spline with control data.
    pub fn is_spline(&self) -> bool {
        self.spline_mode != SplineMode::Bezier && self.spline.is_some()
    }

    /// Number of editable points (control points for splines, vertices for Beziers).
    pub fn point_count(&self) -> usize {
        if self.is_spline() {
            self.spline.as_ref().map_or(0, |c| c.points.len())
        } else {
            self.path.vertices.len()
        }
    }

    /// Screen position of a Bezier vertex.
    pub fn screen(&self, view: &View, i: usize) -> Pos2 {
        to_screen(view, &self.to_comp, self.path.vertices[i])
    }

    /// Screen position of editable point `i` (control point for splines, vertex for Beziers).
    pub fn control_screen(&self, view: &View, i: usize) -> Option<Pos2> {
        if self.is_spline() {
            self.spline
                .as_ref()?
                .points
                .get(i)
                .map(|pt| to_screen(view, &self.to_comp, pt.pos))
        } else {
            self.path
                .vertices
                .get(i)
                .map(|v| to_screen(view, &self.to_comp, *v))
        }
    }

    /// Bake `control` with this path's solver mode while remapping existing feather points.
    pub fn bake_spline(&self, control: &SplineControl) -> BezierPath {
        let baked = bae_motion::spline::bake_to_bezier(self.spline_mode, control);
        bae_motion::spline::remap_feathers(&self.path, &baked)
    }

    /// Comp space → path space.
    pub fn to_local(&self, p: DVec2) -> [f64; 2] {
        let v = self
            .to_comp
            .inverse()
            .project_point3(DVec3::new(p.x, p.y, 0.0));
        [v.x, v.y]
    }
}

fn spline_fields(
    stage: &Stage,
    prim: &PrimPath,
    comp_time: Time,
    evaluated: &BezierPath,
) -> (SplineMode, Option<SplineControl>, Option<Time>) {
    let mode = bae_motion::spline::spline_mode(stage, prim);
    if mode == SplineMode::Bezier {
        return (SplineMode::Bezier, None, None);
    }
    let key_time = query::to_key_time(stage, prim, comp_time);
    let control = bae_motion::spline::read_control(stage, prim, Some(key_time)).map(|c| {
        if bae_motion::spline::needs_path_sync(stage, prim, key_time) {
            bae_motion::spline::sync_control_to_path(mode, &c, evaluated)
        } else {
            c
        }
    });
    (mode, control, Some(key_time))
}

/// Editable paths of the selected layers, topmost layer first: masks, then
/// (with `shapes`, the settings their colors follow) the Bezier paths of shape
/// layers.
pub(crate) fn editable_paths(
    stage: &Stage,
    comp: &EvaluatedComp,
    selected: &[PrimPath],
    shapes: Option<super::prefs::ViewerPrefs>,
    view: Option<&View>,
) -> Vec<EditablePath> {
    editable_paths_with_preview(stage, comp, selected, shapes, view, &[])
}

/// Never infer a cage by fitting the previous stage to a local point edit.
pub(super) fn editable_paths_with_preview(
    stage: &Stage,
    comp: &EvaluatedComp,
    selected: &[PrimPath],
    shapes: Option<super::prefs::ViewerPrefs>,
    view: Option<&View>,
    previews: &[EditablePath],
) -> Vec<EditablePath> {
    let mut out = Vec::new();
    for l in crate::common::layers_in(comp, selected) {
        // A locked mask cannot be selected or edited (AE).
        for m in l.masks.iter().filter(|m| {
            crate::masks::shown(stage, &l.path, &m.path) && !crate::masks::locked(stage, &m.path)
        }) {
            if let Some(p) = previews.iter().find(|p| p.prim == m.path) {
                out.push(EditablePath {
                    to_comp: mask_matrix(comp, l, view),
                    ..p.clone()
                });
                continue;
            }
            let (spline_mode, spline, spline_time) =
                spline_fields(stage, &m.path, comp.time, &m.shape);
            out.push(EditablePath {
                prim: m.path.clone(),
                path: m.shape.clone(),
                to_comp: mask_matrix(comp, l, view),
                color: mask_color(stage, &m.path),
                spline_mode,
                spline,
                spline_time,
            });
        }
        if let Some(prefs) = shapes
            && l.kind == bae_model::LayerKind::Shape
        {
            let label = stage
                .prim(&l.path)
                .and_then(|v| query::static_value(&v, "label"))
                .and_then(|v| v.as_f64())
                .map_or(8, |v| v as usize);
            let color = prefs.handle_color(bae_ui::theme::label_color(label));
            shape_paths_with_spline(
                Some((stage, comp.time, previews)),
                &l.contents,
                &l.world_matrix,
                color,
                &mut out,
            );
        }
    }
    out
}

pub(super) fn shape_paths(
    items: &[bae_anim::EvaluatedPrim],
    m: &DMat4,
    color: Color32,
    out: &mut Vec<EditablePath>,
) {
    shape_paths_with_spline(None, items, m, color, out);
}

fn shape_paths_with_spline(
    stage_ctx: Option<(&Stage, Time, &[EditablePath])>,
    items: &[bae_anim::EvaluatedPrim],
    m: &DMat4,
    color: Color32,
    out: &mut Vec<EditablePath>,
) {
    use bae_model::PrimType;
    for item in items {
        match item.prim_type.as_ref() {
            Some(t) if *t == PrimType::PATH => {
                if let Some(Value::Bezier(b)) = item.get("path") {
                    if let Some((_, _, previews)) = stage_ctx
                        && let Some(p) = previews.iter().find(|p| p.prim == item.path)
                    {
                        out.push(EditablePath {
                            to_comp: *m,
                            ..p.clone()
                        });
                        continue;
                    }
                    let (spline_mode, spline, spline_time) = match stage_ctx {
                        Some((stage, comp_time, _)) => {
                            spline_fields(stage, &item.path, comp_time, b)
                        }
                        None => (SplineMode::Bezier, None, None),
                    };
                    out.push(EditablePath {
                        prim: item.path.clone(),
                        path: BezierPath::clone(b),
                        to_comp: *m,
                        color,
                        spline_mode,
                        spline,
                        spline_time,
                    });
                }
            }
            Some(t) if *t == PrimType::SHAPE_GROUP => {
                let gm = *m * crate::render::group_matrix(item);
                shape_paths_with_spline(stage_ctx, &item.children, &gm, color, out);
            }
            // A group's `contents` folder (or an untyped container).
            Some(t) if *t == PrimType::FOLDER => {
                shape_paths_with_spline(stage_ctx, &item.children, m, color, out)
            }
            Some(_) => {}
            None => shape_paths_with_spline(stage_ctx, &item.children, m, color, out),
        }
    }
}

pub(super) fn dashed_segment(
    painter: &Painter,
    a: Pos2,
    b: Pos2,
    stroke: Stroke,
    dash: f32,
    gap: f32,
) {
    let d = b - a;
    let len = d.length();
    if len < 1e-3 {
        return;
    }
    let dir = d / len;
    let step = dash + gap;
    let mut t = 0.0;
    while t < len {
        let end = (t + dash).min(len);
        painter.line_segment([a + dir * t, a + dir * end], stroke);
        t += step;
    }
}

/// Draw the translucent dashed control cage of a B-Spline or X-Spline.
pub(super) fn paint_spline_cage(
    painter: &Painter,
    view: &View,
    control: &SplineControl,
    to_comp: &DMat4,
    color: Color32,
) {
    let n = control.points.len();
    if n < 2 {
        return;
    }
    let stroke = Stroke::new(1.0, color.gamma_multiply(0.55));
    let segments = if control.closed { n } else { n - 1 };
    for i in 0..segments {
        let j = (i + 1) % n;
        let a = to_screen(view, to_comp, control.points[i].pos);
        let b = to_screen(view, to_comp, control.points[j].pos);
        dashed_segment(painter, a, b, stroke, 4.0, 3.0);
    }
}

/// Draw one spline control point: circle for smooth weights, diamond for hard corners (`|w| < 1e-4`).
pub(super) fn paint_spline_point(
    painter: &Painter,
    view: &View,
    to_comp: &DMat4,
    pt: SplinePoint,
    selected: bool,
    is_first: bool,
    color: Color32,
) {
    let c = to_screen(view, to_comp, pt.pos);
    let r = (view.point / 2.0 + 1.0).max(3.5);
    let stroke = Stroke::new(1.25, color);
    if pt.weight.abs() < CORNER_EPS {
        let pts = vec![
            pos2(c.x, c.y - r),
            pos2(c.x + r, c.y),
            pos2(c.x, c.y + r),
            pos2(c.x - r, c.y),
        ];
        let fill = if selected {
            color
        } else {
            Color32::from_black_alpha(160)
        };
        let outline = if selected { Stroke::NONE } else { stroke };
        painter.add(Shape::convex_polygon(pts, fill, outline));
    } else if selected {
        painter.circle_filled(c, r, color);
    } else {
        painter.circle_filled(c, r, Color32::from_black_alpha(160));
        painter.circle_stroke(c, r, stroke);
    }
    if is_first {
        painter.circle_stroke(c, r + 2.5, Stroke::new(1.0, color));
    }
}

/// Draw all control points of a spline control polygon.
pub(super) fn paint_spline_points(
    painter: &Painter,
    view: &View,
    control: &SplineControl,
    to_comp: &DMat4,
    color: Color32,
    selected: Option<usize>,
) {
    for (i, pt) in control.points.iter().enumerate() {
        paint_spline_point(
            painter,
            view,
            to_comp,
            *pt,
            selected == Some(i),
            i == 0,
            color,
        );
    }
}

/// Unit screen-space direction of control point `index`'s weight handle.
pub(super) fn weight_handle_screen_dir(
    view: &View,
    to_comp: &DMat4,
    control: &SplineControl,
    index: usize,
) -> Vec2 {
    let Some(pt) = control.points.get(index) else {
        return vec2(0.0, -1.0);
    };
    let dir = bae_motion::spline::weight_handle_dir(control, index);
    let vs = to_screen(view, to_comp, pt.pos);
    let ahead = to_screen(
        view,
        to_comp,
        [pt.pos[0] + dir[0] * 10.0, pt.pos[1] + dir[1] * 10.0],
    );
    let delta = ahead - vs;
    if delta.length() > 1e-4 {
        delta / delta.length()
    } else {
        vec2(0.0, -1.0)
    }
}

/// Screen anchor and handle tip `(vertex, tip)` of a spline control point's weight handle.
/// Returns `None` for open spline endpoints whose effective weight is pinned to zero.
pub(super) fn weight_handle_screen(
    view: &View,
    to_comp: &DMat4,
    control: &SplineControl,
    index: usize,
) -> Option<(Pos2, Pos2)> {
    let n = control.points.len();
    if index >= n || (!control.closed && (index == 0 || index + 1 == n)) {
        return None;
    }
    let pt = control.points[index];
    let vs = to_screen(view, to_comp, pt.pos);
    let sdir = weight_handle_screen_dir(view, to_comp, control, index);
    let length = pt.weight as f32 * WEIGHT_HANDLE_LEN;
    // Compress the inner half of the range so the tip still moves at zero
    // weight, while keeping the usual reach at medium and full weights.
    let offset = length.abs().max(WEIGHT_HANDLE_MIN_PX + length.abs() * 0.5);
    let tip = vs + sdir * if length < 0.0 { -offset } else { offset };
    Some((vs, tip))
}

/// Draw the weight handle (line + end dot in `theme::color::ACCENT`) for a selected control point.
pub(super) fn paint_weight_handle(
    painter: &Painter,
    view: &View,
    to_comp: &DMat4,
    control: &SplineControl,
    index: usize,
) {
    let Some((vs, tip)) = weight_handle_screen(view, to_comp, control, index) else {
        return;
    };
    let accent = bae_ui::theme::color::ACCENT;
    painter.line_segment([vs, tip], Stroke::new(1.25, accent));
    painter.circle_filled(tip, (view.point / 2.0 + 0.5).max(3.0), accent);
}

/// Draw a temporary weight indicator for an open spline endpoint while the Pen is dragging its stored weight.
pub(super) fn paint_open_weight_indicator(
    painter: &Painter,
    view: &View,
    to_comp: &DMat4,
    control: &SplineControl,
    index: usize,
) {
    let Some(pt) = control.points.get(index) else {
        return;
    };
    if control.closed || pt.weight.abs() < CORNER_EPS {
        return;
    }
    let vs = to_screen(view, to_comp, pt.pos);
    let sdir = weight_handle_screen_dir(view, to_comp, control, index);
    let tip = vs + sdir * (pt.weight as f32 * WEIGHT_HANDLE_LEN);
    let accent = bae_ui::theme::color::ACCENT.gamma_multiply(0.8);
    dashed_segment(painter, vs, tip, Stroke::new(1.25, accent), 3.0, 2.0);
    painter.circle_stroke(
        tip,
        (view.point / 2.0 + 0.5).max(3.0),
        Stroke::new(1.25, accent),
    );
}

/// Map a hit `(segment, t)` on a baked spline path back to its owning control span index `k`.
pub(super) fn spline_span_of_baked(p: &EditablePath, segment: usize, t: f64) -> Option<usize> {
    let ctrl = p.spline.as_ref()?;
    let n = ctrl.points.len();
    if n == 0 || !p.path.is_consistent() {
        return None;
    }
    let span_count = if ctrl.closed { n } else { n.saturating_sub(1) };
    if span_count == 0 {
        return Some(0);
    }
    let pos = bae_motion::path::point_at(&p.path, segment, t);
    let span = match p.spline_mode {
        SplineMode::BSpline | SplineMode::Bezier => segment.min(span_count - 1),
        SplineMode::XSpline => {
            let idx = |i: isize| -> usize {
                if ctrl.closed {
                    i.rem_euclid(n as isize) as usize
                } else {
                    i.clamp(0, (n - 1) as isize) as usize
                }
            };
            let mut best = (0usize, f64::INFINITY);
            for k in 0..span_count {
                let ki = k as isize;
                let (i0, i1, i2, i3) = (idx(ki - 1), idx(ki), idx(ki + 1), idx(ki + 2));
                let s0 = if !ctrl.closed && i1 == 0 {
                    0.0
                } else {
                    ctrl.points[i1].weight
                };
                let s1 = if !ctrl.closed && i2 == n - 1 {
                    0.0
                } else {
                    ctrl.points[i2].weight
                };
                for sample in 0..=16 {
                    let u = sample as f64 / 16.0;
                    let q = bae_motion::spline::eval_xspline_span(
                        ctrl.points[i0].pos,
                        ctrl.points[i1].pos,
                        ctrl.points[i2].pos,
                        ctrl.points[i3].pos,
                        s0,
                        s1,
                        u,
                    );
                    let dist = (q[0] - pos[0]).hypot(q[1] - pos[1]);
                    if dist < best.1 {
                        best = (k, dist);
                    }
                }
            }
            best.0
        }
    };
    Some(span)
}

/// Determine `(after_index, local_pos)` when inserting a control point onto baked segment `segment` at `t`.
pub(super) fn spline_insert_after(
    p: &EditablePath,
    segment: usize,
    t: f64,
) -> Option<(usize, [f64; 2])> {
    let span = spline_span_of_baked(p, segment, t)?;
    let pos = bae_motion::path::point_at(&p.path, segment, t);
    Some((span, pos))
}

/// Vertex squares (AE: hollow; `filled` ones are selected), or spline control cage and points.
pub(super) fn vertices(painter: &Painter, view: &View, p: &EditablePath, filled: Option<usize>) {
    if p.is_spline()
        && let Some(ctrl) = &p.spline
    {
        paint_spline_cage(painter, view, ctrl, &p.to_comp, p.color);
        paint_spline_points(painter, view, ctrl, &p.to_comp, p.color, filled);
        return;
    }
    for i in 0..p.path.vertices.len() {
        let r = egui::Rect::from_center_size(p.screen(view, i), egui::vec2(view.point, view.point));
        if filled == Some(i) {
            painter.rect_filled(r, 0.0, p.color);
        } else {
            painter.rect_filled(r, 0.0, Color32::from_black_alpha(160));
            painter.rect_stroke(r, 0.0, Stroke::new(1.0, p.color), egui::StrokeKind::Middle);
        }
    }
}

/// What the pointer is over on an editable path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PathHit {
    Vertex { path: usize, index: usize },
    Segment { path: usize, segment: usize, t: f64 },
}

/// Pick radius of vertices and segments, points.
pub(super) const VERTEX_PICK: f32 = 5.0;
const SEGMENT_PICK: f32 = 4.0;

/// Nearest editable vertex within reach, preserving path order on a tie.
pub(super) fn nearest_vertex(
    paths: &[EditablePath],
    view: &View,
    pos: Pos2,
) -> Option<(f32, usize, usize)> {
    let mut best = None;
    for (pi, p) in paths.iter().enumerate() {
        for i in 0..p.point_count() {
            let Some(pt) = p.control_screen(view, i) else {
                continue;
            };
            let distance = pt.distance(pos);
            if distance <= VERTEX_PICK && best.is_none_or(|(d, _, _)| distance < d) {
                best = Some((distance, pi, i));
            }
        }
    }
    best
}

/// The vertex (first) or segment of `paths` under `pos`.
pub(crate) fn hit(paths: &[EditablePath], view: &View, pos: Pos2) -> Option<PathHit> {
    if let Some((_, path, index)) = nearest_vertex(paths, view, pos) {
        return Some(PathHit::Vertex { path, index });
    }
    let mut best: Option<(f32, PathHit)> = None;
    for (pi, p) in paths.iter().enumerate() {
        if !p.path.is_consistent() {
            continue;
        }
        for seg in 0..bae_motion::path::segment_count(&p.path) {
            let at = |t: f64| {
                to_screen(
                    view,
                    &p.to_comp,
                    bae_motion::path::point_at(&p.path, seg, t),
                )
            };
            const N: usize = 32;
            let (mut bt, mut bd) = (0.0, f32::MAX);
            for k in 0..=N {
                let t = k as f64 / N as f64;
                let d = at(t).distance(pos);
                if d < bd {
                    (bt, bd) = (t, d);
                }
            }
            // Refine around the best sample.
            let (mut lo, mut hi) = (
                (bt - 1.0 / N as f64).max(0.0),
                (bt + 1.0 / N as f64).min(1.0),
            );
            for _ in 0..20 {
                let a = lo + (hi - lo) / 3.0;
                let b = hi - (hi - lo) / 3.0;
                if at(a).distance(pos) < at(b).distance(pos) {
                    hi = b;
                } else {
                    lo = a;
                }
            }
            let t = (lo + hi) / 2.0;
            let d = at(t).distance(pos);
            if d <= SEGMENT_PICK && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((
                    d,
                    PathHit::Segment {
                        path: pi,
                        segment: seg,
                        t,
                    },
                ));
            }
        }
    }
    best.map(|(_, h)| h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_curve_is_followed_closely() {
        // A quarter of a circle, to within 0.03 %.
        let (r, k) = (500.0, 500.0 * 0.552_284_7);
        let ends = [Pos2::new(r, 0.0), Pos2::new(0.0, r)];
        let curve = [ends[0], Pos2::new(r, k), Pos2::new(k, r), ends[1]];
        let mut points = vec![ends[0]];
        flatten(curve, &mut points);
        points.push(ends[1]);
        assert!(points.len() < 60, "{}", points.len());
        for pair in points.windows(2) {
            let middle = pair[0] + (pair[1] - pair[0]) / 2.0;
            assert!((middle.to_vec2().length() - r).abs() < 0.25, "{middle:?}");
        }
        let mut straight = Vec::new();
        let [a, d] = ends;
        flatten([a, a + (d - a) / 3.0, a + (d - a) / 1.5, d], &mut straight);
        assert!(straight.is_empty());
    }
}
