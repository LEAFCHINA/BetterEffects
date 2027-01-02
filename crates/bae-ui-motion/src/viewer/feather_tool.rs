//! The Mask Feather tool (AE-CMP-043): a press on a mask path of a selected
//! layer adds a variable-width feather point there and the drag sets its radius
//! (outward, or inward past the path); dragging a point changes its radius;
//! Alt+drag adjusts tension and Alt+click deletes it. Feather points are part of the mask path (they animate
//! with its keyframes), so each gesture is one `path.set_vertices`.

use bae_anim::EvaluatedComp;
use bae_anim::glam::{DMat4, DVec2, DVec3};
use bae_model::{BezierPath, FeatherPoint, PrimPath, PrimType};
use bae_motion::query::CompInfo;
use bae_ui::{PanelContext, dialog, tr};
use egui::{Painter, Pos2, Response, Stroke, Ui};

use super::overlay::{self, EditablePath, PathHit};
use crate::render::View;
use crate::session::SharedSession;
use crate::tools::Tool;

/// Pick radius of a feather point (screen points).
const PICK: f32 = 6.0;

#[derive(Default)]
pub(super) struct FeatherState {
    drag: Option<Drag>,
    menu: Option<(PrimPath, usize)>,
    edit: Option<(Field, f64)>,
}

#[derive(Clone, Copy)]
enum Field {
    Tension,
    Radius,
    Angle,
}

impl Field {
    fn value(self, p: &FeatherPoint) -> f64 {
        match self {
            Self::Tension => 100. * p.tension,
            Self::Radius => p.radius.abs(),
            Self::Angle => 100. * p.corner_angle,
        }
    }

    fn set(self, p: &mut FeatherPoint, value: f64) {
        match self {
            Self::Tension => p.tension = (value / 100.).clamp(0., 1.),
            Self::Radius => p.radius = value.max(0.).copysign(p.radius),
            Self::Angle => p.corner_angle = (value / 100.).clamp(0., 1.),
        }
    }

    fn dialog(self, ui: &Ui, value: &mut f64) -> dialog::Outcome {
        let id = ui.id().with("feather-value");
        let (label, max, unit) = match self {
            Self::Tension => (tr("Feather Tension"), 100., "%"),
            Self::Radius => (tr("Feather Radius"), 32000., " px"),
            Self::Angle => (tr("Feather Corner Angle"), 100., "%"),
        };
        dialog::window(ui.ctx(), id, tr("Edit Value"), |ui| {
            ui.set_min_width(245.);
            dialog::line(ui, dialog::CONTROL_H, |ui| {
                ui.label(label);
                crate::dialogs::fields::number(ui, value, 0.0..=max, 2, unit, label);
            });
            dialog::buttons(ui, true)
        })
        .unwrap_or(dialog::Outcome::Cancel)
    }
}

struct Drag {
    mask: PrimPath,
    path: BezierPath,
    to_comp: DMat4,
    index: usize,
    adding: bool,
    tension: Option<(Pos2, f64)>,
    moved: bool,
}

impl FeatherState {
    pub(super) fn point_menu(&self) -> bool {
        self.menu.is_some()
    }

    fn show_menu(&mut self, resp: &Response, p: &EditablePath, index: usize) -> bool {
        let mut toggle = false;
        crate::common::context_menu(resp, &mut |ui| {
            let mut hold = p.path.feather[index].hold;
            if ui.checkbox(&mut hold, tr("Hold")).clicked() {
                toggle = true;
                ui.close();
            }
            for (title, field) in [
                ("Edit Tension...", Field::Tension),
                ("Edit Radius...", Field::Radius),
                ("Edit Corner Angle...", Field::Angle),
            ] {
                if ui.button(tr(title)).clicked() {
                    self.edit = Some((field, field.value(&p.path.feather[index])));
                    ui.close();
                }
            }
        });
        toggle
    }

    /// The mask and its path while a feather point is dragged: the picture
    /// shows the new feather live (#593).
    pub(super) fn path_preview(&self) -> Option<(PrimPath, BezierPath)> {
        self.drag.as_ref().map(|d| (d.mask.clone(), d.path.clone()))
    }
}

/// The relative angle sweeps between the incoming and outgoing normals.
/// It positions a handle only, not a second control point of the outline.
fn frame_at(path: &BezierPath, f: &FeatherPoint) -> Option<(DVec2, DVec2, f64)> {
    let (at, a, b) = bae_render::mask::feather_frame(path, f)?;
    let (a, b) = (DVec2::from(a), DVec2::from(b));
    let turn = a.perp_dot(b).atan2(a.dot(b));
    Some((DVec2::from(at), a, turn))
}

/// Where a feather point's handle is on screen.
fn handle(path: &BezierPath, to_comp: &DMat4, f: &FeatherPoint, view: &View) -> Option<Pos2> {
    let (at, first, turn) = frame_at(path, f)?;
    let n = DVec2::from_angle(turn * f.corner_angle).rotate(first);
    let r = if f.inner || f.radius < 0.0 {
        -f.radius.abs()
    } else {
        f.radius.abs()
    };
    Some(overlay::to_screen(
        view,
        to_comp,
        [at[0] + n[0] * r, at[1] + n[1] * r],
    ))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn frame(
    state: &mut FeatherState,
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
) {
    if tool != Tool::MaskFeather {
        *state = FeatherState::default();
        return;
    }
    let stage = cx.stage;
    let selected = match on {
        Some(layer) => vec![layer.clone()],
        None => session.lock().selected_layers.clone(),
    };
    let paths: Vec<EditablePath> =
        overlay::editable_paths(stage, comp, &selected, None, Some(view))
            .into_iter()
            .filter(|p| stage.prim(&p.prim).is_some_and(|v| v.is_a(&PrimType::MASK)))
            .collect();
    let (pressed, released, alt) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_released(),
            i.modifiers.alt,
        )
    });
    let hover = resp.hover_pos();
    let hit = |pos: Pos2| {
        paths.iter().find_map(|p| {
            p.path
                .feather
                .iter()
                .position(|f| {
                    handle(&p.path, &p.to_comp, f, view).is_some_and(|h| h.distance(pos) <= PICK)
                })
                .map(|i| (p, i))
        })
    };
    if resp.secondary_clicked() {
        state.menu = resp
            .interact_pointer_pos()
            .and_then(hit)
            .map(|(p, i)| (p.prim.clone(), i));
        state.edit = None;
    }
    // Keep painting contours and handles while the point menu or value dialog is open.
    let mut menu_active = false;
    if let Some((mask, i)) = &state.menu {
        menu_active = true;
        if let Some(p) = paths
            .iter()
            .find(|p| &p.prim == mask && *i < p.path.feather.len())
        {
            let index = *i;
            if state.show_menu(resp, p, index) {
                let mut path = p.path.clone();
                path.feather[index].hold ^= true;
                super::path_edit::set_vertices(cx, session, info, &p.prim, &path);
            }
            let mut dialog_open = false;
            if let Some((field, value)) = &mut state.edit {
                match field.dialog(ui, value) {
                    dialog::Outcome::None => dialog_open = true,
                    dialog::Outcome::Ok => {
                        let mut path = p.path.clone();
                        field.set(&mut path.feather[index], *value);
                        if path != p.path {
                            super::path_edit::set_vertices(cx, session, info, &p.prim, &path);
                        }
                        state.edit = None;
                    }
                    dialog::Outcome::Cancel => {
                        state.edit = None;
                    }
                }
            }
            if !dialog_open && !resp.context_menu_opened() {
                state.menu = None;
            }
        } else {
            state.menu = None;
            state.edit = None;
        }
    }
    if !menu_active
        && pressed
        && resp.hovered()
        && let Some(pos) = hover
    {
        if let Some((p, index)) = hit(pos) {
            state.drag = Some(Drag {
                mask: p.prim.clone(),
                path: p.path.clone(),
                to_comp: p.to_comp,
                index,
                adding: false,
                tension: alt.then_some((pos, p.path.feather[index].tension)),
                moved: false,
            });
        } else if let Some(hit) = overlay::hit(&paths, view, pos) {
            let (path, segment, t) = match hit {
                PathHit::Segment { path, segment, t } => (path, segment, t),
                PathHit::Vertex { path, index } => {
                    let n = paths[path].path.vertices.len();
                    (path, (index + n - 1) % n, 1.)
                }
            };
            let p = &paths[path];
            let mut shape = p.path.clone();
            shape.feather.push(FeatherPoint {
                segment: segment as u32,
                t,
                ..Default::default()
            });
            state.drag = Some(Drag {
                mask: p.prim.clone(),
                to_comp: p.to_comp,
                index: shape.feather.len() - 1,
                adding: true,
                tension: None,
                moved: false,
                path: shape,
            });
        }
    }
    if !menu_active && let Some(d) = state.drag.as_mut() {
        // The radius follows the pointer along the path's normal at the point;
        // past the path it becomes an inner feather.
        let f = d.path.feather[d.index];
        let pointer = resp.interact_pointer_pos().or(hover);
        if let Some((start, initial)) = d.tension {
            if let Some(pos) = pointer {
                d.moved |= start.distance(pos) > 3.;
                if d.moved {
                    let delta = view.to_comp(pos) - view.to_comp(start);
                    let amount = delta.length().copysign(delta.y - delta.x) / 100.;
                    d.path.feather[d.index].tension = (initial + amount).clamp(0., 1.);
                }
            }
        } else if let Some(pos) = pointer
            && let Some((at, first, turn)) = frame_at(&d.path, &f)
        {
            let c = view.to_comp(pos);
            let q = d
                .to_comp
                .inverse()
                .project_point3(DVec3::new(c.x, c.y, 0.0));
            let delta = q.truncate() - at;
            let fp = &mut d.path.feather[d.index];
            if turn.abs() > 1e-6 && delta.length_squared() > 1e-9 {
                let bisector = DVec2::from_angle(turn * 0.5).rotate(first);
                let out = if delta.dot(bisector) < 0. {
                    -delta
                } else {
                    delta
                };
                fp.corner_angle = (first.perp_dot(out).atan2(first.dot(out)) / turn).clamp(0., 1.);
            }
            let n = DVec2::from_angle(turn * fp.corner_angle).rotate(first);
            let r = delta.dot(n);
            fp.radius = r.abs();
            fp.inner = r < 0.0;
        }
    }
    // Feather boundaries and points of the selected layers' masks; draw the
    // updated drag path immediately so press frame contours match the handle.
    for p in &paths {
        let drag = state.drag.as_ref().filter(|d| d.mask == p.prim);
        let (path, to_comp) = drag.map_or((&p.path, &p.to_comp), |d| (&d.path, &d.to_comp));
        let stroke = Stroke::new(1.0, p.color.gamma_multiply(0.6));
        for line in bae_render::mask::feather_offsets(path, &[0.0, 1.0]) {
            let screen: Vec<Pos2> = line
                .iter()
                .map(|q| overlay::to_screen(view, to_comp, [q.x, q.y]))
                .collect();
            painter.extend(overlay::stroke_polyline(screen, true, stroke));
        }
        for f in &path.feather {
            if let Some(h) = handle(path, to_comp, f, view) {
                painter.circle_stroke(h, 3.5, Stroke::new(1.0, p.color));
            }
        }
    }
    if let Some(d) = state.drag.as_ref()
        && let Some(h) = handle(&d.path, &d.to_comp, &d.path.feather[d.index], view)
    {
        painter.circle_filled(h, 3.5, bae_ui::theme::color::ACCENT);
    }
    if !menu_active
        && released
        && let Some(mut d) = state.drag.take()
    {
        use bae_motion::path::MaskTopologyEdit;
        let edit = if d.adding {
            Some(MaskTopologyEdit::AddFeather(d.path.feather[d.index]))
        } else if d.tension.is_some() && !d.moved {
            d.path.feather.remove(d.index);
            Some(MaskTopologyEdit::RemoveFeather(d.index))
        } else {
            None
        };
        super::path_edit::set_vertices_with_edit(cx, session, info, &d.mask, &d.path, edit);
    }
}

#[test]
fn inward_feather_radius_keeps_its_sign_when_confirmed_or_edited() {
    for radius in [-20.0, 20.0] {
        let mut point = FeatherPoint {
            inner: true,
            radius,
            ..Default::default()
        };
        let shown = Field::Radius.value(&point);
        assert_eq!(shown, 20.);
        Field::Radius.set(&mut point, shown);
        assert_eq!(point.radius, radius);
        Field::Radius.set(&mut point, 0.);
        Field::Radius.set(&mut point, 12.);
        assert_eq!(point.radius, 12_f64.copysign(radius));
        assert!(point.inner);
    }
}
