//! Free Transform Points (AE-SHP-044): double-click a mask path with the
//! Selection tool (or Layer > Mask and Shape Path > Free Transform Points,
//! `motion.layer.free_transform_points`) to put a box around its vertices
//! (the selected ones, or all). Drag inside the box to move them, drag a handle
//! to scale around the box's center (Shift keeps the proportions), drag just
//! outside to rotate (Shift: 45° steps). Each drag is one `path.set_vertices`.
//! Enter, Esc or a click away from the box ends it.

use bae_anim::glam::{DMat4, DVec2, DVec3};
use bae_model::{BezierPath, PrimPath, Stage, Time};
use bae_motion::query::CompInfo;
use bae_motion::spline::{self, SplineControl, SplineMode};
use bae_ui::PanelContext;
use bae_ui::cursor::Shape;
use bae_ui::icons::Icon;
use egui::{Color32, CursorIcon, Painter, Pos2, Rect, Stroke, vec2};

use super::PendingPreview;
use super::overlay::{self, EditablePath};
use super::path_edit;
use crate::render::View;
use crate::session::SharedSession;
use crate::tools::cursor::Cursor;

/// Screen distance outside the box within which a drag rotates.
const ROTATE_RING: f32 = 24.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Grab {
    Anchor,
    Move,
    Scale(usize),
    Rotate,
}

struct Drag {
    grab: Grab,
    start: DVec2,
    anchor_start: DVec2,
    last_angle: f64,
}

/// A free-transform box on one path.
pub(crate) struct FreeTransform {
    pub prim: PrimPath,
    /// The path when the box was made or after the last drag.
    base: BezierPath,
    now: BezierPath,
    spline_mode: SplineMode,
    spline_base: Option<SplineControl>,
    spline_now: Option<SplineControl>,
    spline_time: Option<Time>,
    /// Transformed vertices (control points for splines).
    indices: Vec<usize>,
    /// Path space → comp space.
    to_comp: DMat4,
    color: Color32,
    /// Box in path space (min, max) and its movable transform anchor.
    lo: DVec2,
    hi: DVec2,
    anchor: DVec2,
    /// It was dragged out of the middle: it stays there until this ends.
    anchor_moved: bool,
    drag: Option<Drag>,
    pending: Option<PendingPreview>,
}

fn bounds(p: &BezierPath, spline: Option<&SplineControl>, idx: &[usize]) -> (DVec2, DVec2) {
    let mut lo = DVec2::splat(f64::INFINITY);
    let mut hi = DVec2::splat(f64::NEG_INFINITY);
    for &i in idx {
        let v = match spline {
            Some(c) => c.points.get(i).map(|pt| pt.pos),
            None => p.vertices.get(i).copied(),
        };
        if let Some(v) = v {
            let v = DVec2::new(v[0], v[1]);
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    (lo, hi)
}

impl FreeTransform {
    pub fn new(path: &EditablePath, selected: &[usize]) -> Option<Self> {
        let spline_base = path.spline.clone().filter(|_| path.is_spline());
        let spline_mode = if spline_base.is_some() {
            path.spline_mode
        } else {
            SplineMode::Bezier
        };
        let n = spline_base
            .as_ref()
            .map_or(path.path.vertices.len(), |c| c.points.len());
        let indices: Vec<usize> = if selected.len() >= 2 {
            selected.iter().copied().filter(|i| *i < n).collect()
        } else {
            (0..n).collect()
        };
        if indices.len() < 2 {
            return None;
        }
        let (lo, hi) = bounds(&path.path, spline_base.as_ref(), &indices);
        let anchor = (lo + hi) / 2.0;
        Some(FreeTransform {
            prim: path.prim.clone(),
            base: path.path.clone(),
            now: path.path.clone(),
            spline_mode,
            spline_now: spline_base.clone(),
            spline_base,
            spline_time: path.spline_time,
            indices,
            to_comp: path.to_comp,
            color: path.color,
            lo,
            hi,
            anchor,
            anchor_moved: false,
            drag: None,
            pending: None,
        })
    }

    fn screen(&self, view: &View, p: DVec2) -> Pos2 {
        overlay::to_screen(view, &self.to_comp, [p.x, p.y])
    }

    fn local(&self, p: DVec2) -> DVec2 {
        let v = self
            .to_comp
            .inverse()
            .project_point3(DVec3::new(p.x, p.y, 0.0));
        DVec2::new(v.x, v.y)
    }

    fn corners(&self) -> [DVec2; 4] {
        let (a, b) = (self.lo, self.hi);
        [a, DVec2::new(b.x, a.y), b, DVec2::new(a.x, b.y)]
    }

    /// Handles clockwise from the top left (as the layer handles).
    fn handles(&self) -> [DVec2; 8] {
        let c = self.corners();
        let mut out = [DVec2::ZERO; 8];
        for i in 0..4 {
            out[2 * i] = c[i];
            out[2 * i + 1] = (c[i] + c[(i + 1) % 4]) / 2.0;
        }
        out
    }

    pub(super) fn center(&self) -> DVec2 {
        self.anchor
    }

    fn quad(&self, view: &View) -> [Pos2; 4] {
        self.corners().map(|c| self.screen(view, c))
    }

    fn grab_at(&self, view: &View, pos: Pos2) -> Option<Grab> {
        if self.screen(view, self.anchor).distance(pos) <= 5.0 {
            return Some(Grab::Anchor);
        }
        if let Some(h) = self
            .handles()
            .iter()
            .position(|h| self.screen(view, *h).distance(pos) <= 5.0)
        {
            return Some(Grab::Scale(h));
        }
        let q = self.quad(view);
        if crate::render::quad_contains(&q, pos) {
            return Some(Grab::Move);
        }
        let r = Rect::from_points(&q).expand(ROTATE_RING);
        r.contains(pos).then_some(Grab::Rotate)
    }

    /// The cursor over the box.
    pub fn cursor(&self, view: &View, pos: Pos2) -> Option<Cursor> {
        match self.grab_at(view, pos)? {
            Grab::Anchor | Grab::Move => Some(Cursor::System(CursorIcon::Move)),
            Grab::Scale(0 | 4) => Some(Cursor::System(CursorIcon::ResizeNwSe)),
            Grab::Scale(2 | 6) => Some(Cursor::System(CursorIcon::ResizeNeSw)),
            Grab::Scale(1 | 5) => Some(Cursor::System(CursorIcon::ResizeVertical)),
            Grab::Scale(_) => Some(Cursor::System(CursorIcon::ResizeHorizontal)),
            Grab::Rotate => Some(Cursor::Own(Shape::Icon {
                icon: Icon::Rotate,
                hot: vec2(8.0, 8.0),
                mark: None,
            })),
        }
    }

    /// A press at `pos`: starts a drag on the box, or `false` (away from it).
    pub fn press(&mut self, view: &View, pos: Pos2) -> bool {
        match self.grab_at(view, pos) {
            Some(grab) => {
                self.drag = Some(Drag {
                    grab,
                    start: self.local(view.to_comp(pos)),
                    anchor_start: self.anchor,
                    last_angle: 0.0,
                });
                true
            }
            None => false,
        }
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(super) fn sync_pending(&mut self, stage: &Stage) {
        self.pending = self.pending.filter(|p| p.active(stage));
    }

    pub(super) fn previewing(&self) -> bool {
        self.dragging() || self.pending.is_some()
    }

    pub(super) fn preview_path(&self) -> Option<EditablePath> {
        self.previewing().then(|| EditablePath {
            prim: self.prim.clone(),
            path: self.now.clone(),
            to_comp: self.to_comp,
            color: self.color,
            spline_mode: self.spline_mode,
            spline: self.spline_now.clone(),
            spline_time: self.spline_time,
        })
    }

    /// Follow the pointer (screen). A handle scales about the opposite one,
    /// about the box's anchor with Cmd/Ctrl (AE).
    pub fn update(&mut self, view: &View, pos: Pos2, shift: bool, command: bool) {
        let Some(d) = self.drag.as_mut() else {
            return;
        };
        let p = {
            let v = self.to_comp.inverse().project_point3(DVec3::new(
                view.to_comp(pos).x,
                view.to_comp(pos).y,
                0.0,
            ));
            DVec2::new(v.x, v.y)
        };
        let c = d.anchor_start;
        if d.grab == Grab::Anchor {
            // (Shift holds it to no axis: AE 26.2.1.)
            self.anchor = d.anchor_start + (p - d.start);
            self.anchor_moved = true;
            self.now = self.base.clone();
            self.spline_now = self.spline_base.clone();
            return;
        }
        // The 2D affine map in path space: x' = m * (x - c) + c + t.
        let (m, t) = match d.grab {
            Grab::Anchor => unreachable!(),
            Grab::Move => {
                let mut dv = p - d.start;
                if shift {
                    if dv.x.abs() > dv.y.abs() {
                        dv.y = 0.0;
                    } else {
                        dv.x = 0.0;
                    }
                }
                ([1.0, 0.0, 0.0, 1.0], dv)
            }
            Grab::Scale(h) => {
                let handle = |h: usize| {
                    let (a, b) = (self.lo, self.hi);
                    let corners = [a, DVec2::new(b.x, a.y), b, DVec2::new(a.x, b.y)];
                    let i = h / 2;
                    if h.is_multiple_of(2) {
                        corners[i]
                    } else {
                        (corners[i] + corners[(i + 1) % 4]) / 2.0
                    }
                };
                let hp = handle(h);
                let pivot = if command { c } else { handle((h + 4) % 8) };
                let (ax, ay) = match h {
                    1 | 5 => (false, true),
                    3 | 7 => (true, false),
                    _ => (true, true),
                };
                let dd = hp - pivot;
                let q = p - pivot;
                let mut sx = if ax && dd.x.abs() > 1e-9 {
                    q.x / dd.x
                } else {
                    1.0
                };
                let mut sy = if ay && dd.y.abs() > 1e-9 {
                    q.y / dd.y
                } else {
                    1.0
                };
                if shift {
                    let dm = DVec2::new(if ax { dd.x } else { 0.0 }, if ay { dd.y } else { 0.0 });
                    let qm = DVec2::new(if ax { q.x } else { 0.0 }, if ay { q.y } else { 0.0 });
                    if dm.length_squared() > 1e-12 {
                        let k = qm.dot(dm) / dm.length_squared();
                        (sx, sy) = (k, k);
                    }
                }
                // About `pivot`: x' = m (x - c) + c + (P - c) - m (P - c).
                let pc = pivot - c;
                ([sx, 0.0, 0.0, sy], pc - DVec2::new(sx * pc.x, sy * pc.y))
            }
            Grab::Rotate => {
                let a0 = (d.start - c).y.atan2((d.start - c).x).to_degrees();
                let a1 = (p - c).y.atan2((p - c).x).to_degrees();
                let mut a = a1 - a0;
                a += ((d.last_angle - a) / 360.0).round() * 360.0;
                d.last_angle = a;
                if shift {
                    a = (a / 45.0).round() * 45.0;
                }
                let (s, co) = a.to_radians().sin_cos();
                ([co, -s, s, co], DVec2::ZERO)
            }
        };
        let apply_v = |v: [f64; 2]| {
            let x = DVec2::new(v[0], v[1]) - c;
            [
                m[0] * x.x + m[1] * x.y + c.x + t.x,
                m[2] * x.x + m[3] * x.y + c.y + t.y,
            ]
        };
        let apply_t = |v: [f64; 2]| [m[0] * v[0] + m[1] * v[1], m[2] * v[0] + m[3] * v[1]];
        // One dragged out of the middle stays where it is, wherever the box goes (AE 26.2.1).
        if !self.anchor_moved {
            self.anchor = c + t;
        }
        if let Some(base_ctrl) = &self.spline_base
            && self.spline_mode != SplineMode::Bezier
        {
            let mut ctrl = base_ctrl.clone();
            for &i in &self.indices {
                if let Some(pt) = ctrl.points.get_mut(i) {
                    pt.pos = apply_v(pt.pos);
                }
            }
            ctrl.snapshot = None;
            let baked = spline::bake_to_bezier(self.spline_mode, &ctrl);
            self.now = spline::remap_feathers(&self.base, &baked);
            self.spline_now = Some(ctrl);
        } else {
            self.now = self.base.clone();
            for &i in &self.indices {
                self.now.vertices[i] = apply_v(self.base.vertices[i]);
                self.now.in_tangents[i] = apply_t(self.base.in_tangents[i]);
                self.now.out_tangents[i] = apply_t(self.base.out_tangents[i]);
            }
        }
    }

    /// The drag ended: write the path; the box follows the new vertices.
    pub fn release(
        &mut self,
        cx: &mut PanelContext<'_>,
        session: &SharedSession,
        info: &CompInfo,
        ui: &egui::Ui,
    ) {
        if self.drag.take().is_none() {
            return;
        }
        if let Some(ctrl) = &self.spline_now
            && self.spline_mode != SplineMode::Bezier
        {
            if self.spline_now == self.spline_base {
                return;
            }
            let mut clean = ctrl.sanitized(self.spline_mode);
            clean.snapshot = None;
            path_edit::set_spline(cx, session, info, &self.prim, self.spline_mode, &clean);
            self.spline_base = Some(clean.clone());
            self.spline_now = Some(clean);
        } else if self.now != self.base {
            path_edit::set_vertices(cx, session, info, &self.prim, &self.now);
        } else {
            return;
        }
        // The command is queued. Keep the curve and its exact control cage together.
        self.pending = Some(PendingPreview::new(cx.stage, ui));
        self.base = self.now.clone();
        (self.lo, self.hi) = bounds(&self.base, self.spline_base.as_ref(), &self.indices);
    }

    /// Follow the model (undo, edits elsewhere) between drags.
    pub fn sync(&mut self, path: &EditablePath) {
        if !self.previewing() {
            self.spline_time = path.spline_time;
            let incoming_spline = path.spline.clone().filter(|_| path.is_spline());
            let incoming_mode = if incoming_spline.is_some() {
                path.spline_mode
            } else {
                SplineMode::Bezier
            };
            if incoming_mode != self.spline_mode
                || incoming_spline != self.spline_base
                || path.path != self.base
            {
                let n = incoming_spline
                    .as_ref()
                    .map_or(path.path.vertices.len(), |c| c.points.len());
                let prev_n = self
                    .spline_base
                    .as_ref()
                    .map_or(self.base.vertices.len(), |c| c.points.len());
                if n != prev_n {
                    self.indices.retain(|i| *i < n);
                }
                self.spline_mode = incoming_mode;
                self.spline_base = incoming_spline.clone();
                self.spline_now = incoming_spline;
                self.base = path.path.clone();
                self.now = self.base.clone();
                let (lo, hi) = bounds(&self.base, self.spline_base.as_ref(), &self.indices);
                (self.lo, self.hi) = (lo, hi);
                self.anchor = (lo + hi) / 2.0;
                self.anchor_moved = false;
            }
        }
        self.to_comp = path.to_comp;
    }

    /// The path as previewed.
    pub fn preview(&self) -> &BezierPath {
        &self.now
    }

    /// The spline control polygon as previewed, when transforming a spline path.
    pub fn preview_spline(&self) -> Option<&SplineControl> {
        self.spline_now.as_ref()
    }

    pub fn paint(&self, painter: &Painter, view: &View) {
        let stroke = Stroke::new(1.0, self.color);
        painter.extend(overlay::path_shapes(&self.now, &self.to_comp, view, stroke));
        // The box follows the previewed points.
        let shown = FreeTransform {
            prim: self.prim.clone(),
            base: self.now.clone(),
            now: self.now.clone(),
            spline_mode: self.spline_mode,
            spline_base: self.spline_now.clone(),
            spline_now: self.spline_now.clone(),
            spline_time: self.spline_time,
            indices: self.indices.clone(),
            to_comp: self.to_comp,
            color: self.color,
            lo: DVec2::ZERO,
            hi: DVec2::ZERO,
            anchor: self.anchor,
            anchor_moved: self.anchor_moved,
            drag: None,
            pending: None,
        };
        let (lo, hi) = match self.drag.as_ref().map(|d| d.grab) {
            Some(Grab::Rotate | Grab::Anchor) | None => (self.lo, self.hi),
            _ => bounds(&self.now, self.spline_now.as_ref(), &self.indices),
        };
        let shown = FreeTransform { lo, hi, ..shown };
        let q = shown.quad(view);
        painter.add(egui::Shape::closed_line(q.to_vec(), stroke));
        for h in shown.handles() {
            painter.rect_stroke(
                Rect::from_center_size(shown.screen(view, h), vec2(view.point, view.point)),
                0.0,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
        let c = shown.screen(view, shown.center());
        painter.circle_stroke(c, 4.0, stroke);
        painter.line_segment([c - vec2(6.0, 0.0), c + vec2(6.0, 0.0)], stroke);
        painter.line_segment([c - vec2(0.0, 6.0), c + vec2(0.0, 6.0)], stroke);
    }
}
