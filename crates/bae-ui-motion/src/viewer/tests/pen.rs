//! Pen tools: open and closed paths, masks, vertex tools, RotoBezier.

use super::*;

#[test]
fn pen_clicks_draw_an_open_path_in_a_new_shape_layer() {
    let mut h = H::new();
    h.tools().lock().set(Tool::Pen);
    // First click: a new shape layer with Shape 1 > Path 1 (one vertex).
    let r = h.click(100.0, 100.0, Modifiers::NONE);
    let p = one(&r, "shape.add");
    assert_eq!(p["kind"], "path");
    h.apply(&r);
    let layer = query::comp_layers(&h.stage, &h.comp)[0].clone();
    assert_eq!(h.name(&layer), "Shape Layer 1");
    assert_eq!(
        h.session().lock().selected_layers,
        std::slice::from_ref(&layer)
    );
    let group = h.contents(&layer)[0].clone();
    assert_eq!(h.name(&group), "Shape 1");
    let path = h.contents(&group)[0].clone();
    assert_eq!(h.name(&path), "Path 1");
    // Layer space: the comp center is the origin.
    assert!(near(h.bezier(&path).vertices[0], [-220.0, -80.0]));
    // Each further click is one path.set_vertices.
    let r = h.click(300.0, 100.0, Modifiers::NONE);
    assert_eq!(one(&r, "path.set_vertices")["path"], json!(path));
    h.apply(&r);
    // Click-drag: a smooth vertex, handles along the drag (in = mirror).
    let r = h.click_drag((300.0, 250.0), (40.0, 0.0), Modifiers::NONE);
    one(&r, "path.set_vertices");
    h.apply(&r);
    let b = h.bezier(&path);
    assert_eq!(b.vertices.len(), 3);
    assert!(!b.closed);
    assert!(near(b.out_tangents[2], [40.0, 0.0]) && near(b.in_tangents[2], [-40.0, 0.0]));
    assert!(near(b.out_tangents[1], [0.0, 0.0]), "a click is a corner");
    // Undo takes back the last vertex; the Pen follows.
    h.stage.undo(&h.author).unwrap();
    h.frame(Vec::new(), Modifiers::NONE);
    assert_eq!(h.bezier(&path).vertices.len(), 2);
    let r = h.click(200.0, 300.0, Modifiers::NONE);
    h.apply(&r);
    assert_eq!(h.bezier(&path).vertices.len(), 3);
    // Switching to the Selection tool (V) leaves the path open; the next Pen
    // click starts a new path (Shape 2 in the selected layer).
    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    assert!(h.viewer.pen.drawing.is_none());
    h.tools().lock().set(Tool::Pen);
    let r = h.click(500.0, 300.0, Modifiers::NONE);
    assert_eq!(one(&r, "shape.add")["layer"], json!(layer));
    h.apply(&r);
    assert_eq!(h.name(&h.contents(&layer)[0]), "Shape 2");
    assert!(!h.bezier(&path).closed);
}

#[test]
fn pen_closes_a_mask_on_its_first_vertex() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    let r = h.click(100.0, 100.0, Modifiers::NONE);
    let p = one(&r, "mask.create");
    assert_eq!(p["kind"], "path");
    h.apply(&r);
    for (x, y) in [(300.0, 100.0), (300.0, 250.0)] {
        let r = h.click(x, y, Modifiers::NONE);
        h.apply(&r);
    }
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    assert_eq!(h.name(&mask), "Mask 1");
    assert!(!h.bezier(&mask).closed);
    // An open mask is mode None until it is closed (AE 26).
    assert_eq!(h.value(&mask, "mode"), Some(Value::Enum("none".into())));
    // Back on the first vertex: closed, and the Pen starts over.
    let r = h.click(101.0, 101.0, Modifiers::NONE);
    one(&r, "path.set_vertices");
    h.apply(&r);
    let b = h.bezier(&mask);
    assert!(b.closed);
    assert_eq!(b.vertices, [[100.0, 100.0], [300.0, 100.0], [300.0, 250.0]]);
    assert_eq!(h.value(&mask, "mode"), Some(Value::Enum("add".into())));
    assert!(h.viewer.pen.drawing.is_none());
    // Shift: the segment from the last vertex snaps to 45°.
    let r = h.click(400.0, 50.0, Modifiers::NONE);
    h.apply(&r);
    let r = h.click(500.0, 140.0, Modifiers::SHIFT);
    h.apply(&r);
    let masks = h.children(&solid.child("masks").unwrap());
    assert_eq!(masks.len(), 2);
    let b = h.bezier(&masks[1]);
    let d = [
        b.vertices[1][0] - b.vertices[0][0],
        b.vertices[1][1] - b.vertices[0][1],
    ];
    assert!((d[0] - d[1]).abs() < 0.01, "45°: {d:?}");
}

#[test]
fn vertex_tools_and_the_pen_over_paths() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [200.0, 150.0], "size": [200.0, 100.0]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    h.select(&[&solid]);
    // Add Vertex: click the top edge (AE order: top right first, clockwise; the
    // top edge is the closing segment 3 → 0).
    h.tools().lock().set(Tool::AddVertex);
    let r = h.click(200.0, 100.0, Modifiers::NONE);
    assert_eq!(one(&r, "path.insert_vertex")["segment"], 3);
    h.apply(&r);
    let b = h.bezier(&mask);
    assert_eq!(b.vertices.len(), 5);
    assert!(near(b.vertices[4], [200.0, 100.0]));
    // Delete Vertex: click it again.
    h.tools().lock().set(Tool::DeleteVertex);
    let r = h.click(200.0, 100.0, Modifiers::NONE);
    assert_eq!(one(&r, "path.delete_vertex")["index"], 4);
    h.apply(&r);
    assert_eq!(h.bezier(&mask).vertices.len(), 4);
    // Convert Vertex: a click on a corner does nothing; a drag pulls out
    // symmetric handles; a click on a smooth vertex makes it a corner (AE 26).
    h.tools().lock().set(Tool::ConvertVertex);
    let r = h.click(300.0, 100.0, Modifiers::NONE);
    assert!(r.invocations.is_empty(), "{:?}", r.invocations);
    let r = h.click_drag((300.0, 100.0), (30.0, 0.0), Modifiers::NONE);
    one(&r, "path.set_vertices");
    h.apply(&r);
    assert!(!bae_motion::path::is_corner(&h.bezier(&mask), 0));
    let r = h.click(300.0, 100.0, Modifiers::NONE);
    h.apply(&r);
    assert!(bae_motion::path::is_corner(&h.bezier(&mask), 0));
    let r = h.click_drag((300.0, 200.0), (0.0, 30.0), Modifiers::NONE);
    h.apply(&r);
    let b = h.bezier(&mask);
    assert!(near(b.out_tangents[1], [0.0, 30.0]) && near(b.in_tangents[1], [0.0, -30.0]));
    // The Pen over a segment adds, over a vertex deletes, Alt over a vertex
    // converts.
    h.tools().lock().set(Tool::Pen);
    // (The bottom edge is curved now; the left edge is straight.)
    let r = h.click(100.0, 150.0, Modifiers::NONE);
    assert_eq!(one(&r, "path.insert_vertex")["segment"], 2);
    h.apply(&r);
    assert_eq!(h.bezier(&mask).vertices.len(), 5);
    // Alt over the smooth vertex (300, 200): Convert Vertex makes it a corner.
    let r = h.click(300.0, 200.0, Modifiers::ALT);
    one(&r, "path.set_vertices");
    h.apply(&r);
    assert!(bae_motion::path::is_corner(&h.bezier(&mask), 1));
    let r = h.click(100.0, 100.0, Modifiers::NONE);
    one(&r, "path.delete_vertex");
    h.apply(&r);
    assert_eq!(h.bezier(&mask).vertices.len(), 4);
    assert!(h.viewer.pen.drawing.is_none(), "no new path was started");
}

#[test]
fn rotobezier_pen_paths_get_automatic_tangents() {
    let mut h = H::new();
    h.tools().lock().options.roto_bezier = true;
    h.tools().lock().set(Tool::Pen);
    for (x, y) in [(100.0, 100.0), (200.0, 50.0), (300.0, 100.0)] {
        let r = h.click(x, y, Modifiers::NONE);
        h.apply(&r);
    }
    let layer = query::comp_layers(&h.stage, &h.comp)[0].clone();
    let group = h.contents(&layer)[0].clone();
    let path = h.contents(&group)[0].clone();
    let b = h.bezier(&path);
    assert_eq!(b.vertices.len(), 3);
    assert!(bae_motion::path::is_corner(&b, 0) && bae_motion::path::is_corner(&b, 2));
    // The middle vertex is smooth, along the line through its neighbours, each
    // handle a third of its own segment (AE 26).
    let third = 100f64.hypot(50.0) / 3.0;
    assert!(
        near(b.out_tangents[1], [third, 0.0]),
        "{:?}",
        b.out_tangents[1]
    );
    assert!(
        near(b.in_tangents[1], [-third, 0.0]),
        "{:?}",
        b.in_tangents[1]
    );
}

#[test]
fn command_makes_the_pen_the_selection_tool() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.tools().lock().set(Tool::Pen);
    // Cmd/Ctrl-click selects the layer instead of starting a path.
    let r = h.click(320.0, 180.0, Modifiers::COMMAND);
    assert!(r.invocations.is_empty(), "{:?}", r.invocations);
    assert_eq!(
        h.session().lock().selected_layers,
        std::slice::from_ref(&solid)
    );
    assert!(h.viewer.pen.drawing.is_none());
    // An open mask path ends when Cmd-clicking away deselects the layer.
    let r = h.click(100.0, 100.0, Modifiers::NONE);
    h.apply(&r);
    let r = h.click(200.0, 100.0, Modifiers::NONE);
    h.apply(&r);
    assert!(h.viewer.pen.drawing.is_some());
    h.session().lock().selected_layers.clear();
    h.frame(Vec::new(), Modifiers::NONE);
    assert!(h.viewer.pen.drawing.is_none());
    assert_eq!(
        h.tools().lock().current(),
        Tool::Pen,
        "the tool stays the Pen"
    );
}

#[test]
fn vertex_tool_can_add_a_vertex_to_only_the_current_mask_key() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer": solid, "kind":"rect","position":[200.0,150.0],"size":[200.0,100.0]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    h.run(
        "attr.set_animated",
        json!({"path":mask, "attr":"path","animated":true,"time":0}),
    );
    let mut prefs = bae_prefs::Preferences::default();
    prefs.set("composition.preserve_constant_vertex_feather_count", false);
    h.resources
        .insert(std::sync::Arc::new(bae_prefs::PrefsStore::new(prefs)));
    h.select(&[&solid]);
    h.tools().lock().set(Tool::AddVertex);
    let actions = h.click(200.0, 100.0, Modifiers::NONE);
    let args = one(&actions, "path.set_vertices");
    assert_eq!(args["vertices"].as_array().unwrap().len(), 5);
    assert!(args.get("topology").is_none());
    h.apply(&actions);
}

/// AE: Cmd/Ctrl+Alt/Option with the Selection tool over a path is the Pen:
/// on a segment it adds a vertex, on a vertex it converts it (a drag pulls
/// out handles, a click makes a smooth vertex a corner); off the paths it
/// stays the Selection tool.
#[test]
fn command_alt_makes_the_selection_tool_the_vertex_tools() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [200.0, 150.0], "size": [200.0, 100.0]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Selection);
    let both = Modifiers::COMMAND | Modifiers::ALT;
    let r = h.click(200.0, 100.0, both);
    assert_eq!(one(&r, "path.insert_vertex")["segment"], 3);
    h.apply(&r);
    assert_eq!(h.bezier(&mask).vertices.len(), 5);
    let r = h.click_drag((300.0, 200.0), (0.0, 30.0), both);
    one(&r, "path.set_vertices");
    h.apply(&r);
    let b = h.bezier(&mask);
    assert!(near(b.out_tangents[1], [0.0, 30.0]) && near(b.in_tangents[1], [0.0, -30.0]));
    let r = h.click(300.0, 200.0, both);
    h.apply(&r);
    assert!(bae_motion::path::is_corner(&h.bezier(&mask), 1));
    // Off the paths: no path is started.
    let r = h.click(250.0, 150.0, both);
    assert!(r.invocations.is_empty(), "{:?}", r.invocations);
    assert!(h.viewer.pen.drawing.is_none());
    assert_eq!(h.tools().lock().current(), Tool::Selection);
}

use bae_motion::tool_path::Pen;
use std::sync::Arc;
fn bspline(h: &mut H) -> (Arc<Pen>, bae_app::Registry<dyn bae_model::DynCommand>) {
    use crate::tools::extensions::Replacement;
    let tool = Arc::new(Pen::new("org.bae.bspline", "bspline", true));
    let reg = bae_app::Registry::default();
    let replacement = Replacement {
        name: "B-Spline Pen".into(),
        command: tool.clone(),
        code: Arc::new(
            bae_script::tool::prepare(include_str!(
                "../../../../../plugins/examples/bspline/tool.js"
            ))
            .unwrap(),
        ),
    };
    h.tools().lock().install_extensions(
        "org.bae.bspline",
        std::iter::once(replacement),
        std::iter::empty(),
        &reg,
    );
    h.reg.register_dyn(reg.get(tool.id()).unwrap()).unwrap();
    h.tools().lock().choose_pen(Some(tool.id()));
    h.tools().lock().set(Tool::Pen);

    (tool, reg)
}
fn request_point(h: &mut H, x: f64) -> PanelRequests {
    let mut r = h.click(x, 80., Modifiers::NONE);
    for _ in 0..50 {
        if !r.invocations.is_empty() {
            break;
        }
        std::thread::yield_now();
        r = h.frame(Vec::new(), Modifiers::NONE);
    }
    one(&r, h.tools().lock().selected_pen().unwrap());
    r
}

fn place(h: &mut H, x: f64) {
    let r = request_point(h, x);
    h.apply(&r);
}

#[test]
fn viewer_tool_adds_an_ordinary_path_and_one_undo_step_per_point() {
    for mask in [true, false] {
        let mut h = H::new();
        if mask {
            let layer = h.layer("solid");
            h.select(&[&layer]);
        }
        let (tool, reg) = bspline(&mut h);
        place(&mut h, 100.);
        let layer = query::comp_layers(&h.stage, &h.comp)[0].clone();
        let path = if mask {
            h.stage.children(&layer.child("masks").unwrap())[0].clone()
        } else {
            h.contents(&h.contents(&layer)[0])[0].clone()
        };
        let read = |h: &H| {
            tool.controls(&h.stage, &path, bae_model::Time::ZERO)
                .unwrap()
                .as_array()
                .unwrap()
                .len()
        };
        assert_eq!(read(&h), 1);
        let point = h.bezier(&path);
        place(&mut h, 320.);
        assert_eq!(read(&h), 2);
        h.stage.undo(&h.author).unwrap();
        assert_eq!(read(&h), 1);
        assert_eq!(h.bezier(&path), point);
        h.tools().lock().install_extensions(
            "org.bae.bspline",
            std::iter::empty(),
            std::iter::empty(),
            &reg,
        );
        assert!(h.tools().lock().selected_pen().is_none());
        assert!(reg.get(tool.id()).is_none());
    }
}

#[test]
fn viewer_tool_changing_time_cancels_the_drag_and_keeps_the_committed_vertex() {
    let mut h = H::new();
    bspline(&mut h);
    place(&mut h, 110.);
    let layer = query::comp_layers(&h.stage, &h.comp)[0].clone();
    let path = h.contents(&h.contents(&layer)[0])[0].clone();
    let before = h.bezier(&path);
    let start = h.screen(300., 120.);
    h.move_to(start, Modifiers::NONE, Vec::new());
    h.pointer_button(start, true, Modifiers::NONE);
    assert!(h.viewer.pen.busy());
    let info = query::comp_info(&h.stage, &h.comp).unwrap();
    h.session()
        .lock()
        .set_time(&info, bae_model::Time::from_seconds(1.));
    let p = h.screen(350., 175.);
    h.move_to(p, Modifiers::NONE, Vec::new());
    assert!(!h.viewer.pen.busy());
    assert!(
        h.pointer_button(p, false, Modifiers::NONE)
            .invocations
            .is_empty()
    );
    assert!(h.frame(Vec::new(), Modifiers::NONE).invocations.is_empty());
    assert_eq!(h.bezier(&path), before);
    assert!(
        h.session()
            .lock()
            .selected_groups
            .iter()
            .all(|id| crate::session::group_prim(id).as_ref() != Some(&path))
    );
}

#[test]
fn viewer_tool_queued_selection_never_steals_a_different_layer() {
    let mut h = H::new();
    let first = h.layer("solid");
    let other = h.layer("solid");
    h.select(&[&first]);
    bspline(&mut h);
    let request = request_point(&mut h, 100.);
    let invocation = &request.invocations[0];
    h.run(&invocation.id, invocation.params.clone());
    // Resolve the command receipt after another panel has changed selection.
    h.select(&[&other]);
    h.frame(Vec::new(), Modifiers::NONE);
    assert_eq!(
        h.session().lock().selected_layers.as_slice(),
        std::slice::from_ref(&other)
    );
    assert_eq!(h.stage.children(&first.child("masks").unwrap()).len(), 1);
    place(&mut h, 300.);
    assert_eq!(h.stage.children(&other.child("masks").unwrap()).len(), 1);
}

#[test]
fn viewer_tool_exit_discards_only_the_in_flight_gesture() {
    for escape in [true, false] {
        let mut h = H::new();
        bspline(&mut h);
        place(&mut h, 100.);
        let layer = query::comp_layers(&h.stage, &h.comp)[0].clone();
        let path = h.contents(&h.contents(&layer)[0])[0].clone();
        let before = h.bezier(&path);
        let at = h.screen(230., 100.);
        h.move_to(at, Modifiers::NONE, Vec::new());
        h.pointer_button(at, true, Modifiers::NONE);
        assert!(h.viewer.pen.busy());
        if escape {
            h.key(Key::Escape);
        } else {
            h.tools().lock().set(Tool::Selection);
            h.frame(Vec::new(), Modifiers::NONE);
        }
        assert!(!h.viewer.pen.busy());
        assert!(
            h.pointer_button(at, false, Modifiers::NONE)
                .invocations
                .is_empty()
        );
        assert_eq!(h.bezier(&path), before);
        assert!(h.session().lock().selected_groups.is_empty());
    }
}

#[test]
fn viewer_tool_primary_release_returns_without_reentering_the_input_lock() {
    let mut h = H::new();
    bspline(&mut h);
    let at = h.screen(180., 110.);
    h.move_to(at, Modifiers::NONE, Vec::new());
    h.pointer_button(at, true, Modifiers::NONE);
    assert!(h.viewer.pen.busy());
    // A real click sets Response::CLICKED on release. Checking its count
    // inside Ui::input would take the same context lock a second time.
    h.pointer_button(at, false, Modifiers::NONE);
    assert!(!h.viewer.pen.busy());
}

// Move in screen points, independent of the test composition's zoom.
fn jitter(h: &mut H, at: (f64, f64), far: bool, m: Modifiers) -> PanelRequests {
    let a = h.screen(at.0, at.1);
    let b = a + egui::vec2(0., 1.);
    h.move_to(a, m, vec![]);
    h.pointer_button(a, true, m);
    if far {
        h.move_to(a + egui::vec2(0., 27.), m, vec![]);
    }
    h.move_to(b, m, vec![]);
    h.pointer_button(b, false, m)
}

#[test]
fn light_press_keeps_a_shape_corner_even_after_excursion_or_snapping() {
    let mut h = H::new();
    h.tools().lock().set(Tool::Pen);
    for (at, far, m) in [
        ((100., 100.), false, Modifiers::NONE),
        ((250., 100.), true, Modifiers::NONE),
        ((350., 175.), false, Modifiers::SHIFT),
    ] {
        let r = jitter(&mut h, at, far, m);
        h.apply(&r);
    }
    let layer = &query::comp_layers(&h.stage, &h.comp)[0];
    let path = &h.contents(&h.contents(layer)[0])[0];
    let shape = h.bezier(path);
    assert_eq!(shape.vertices.len(), 3);
    assert_eq!(shape.in_tangents, [[0.; 2]; 3]);
    assert_eq!(shape.out_tangents, [[0.; 2]; 3]);
    let r = h.click_drag((405., 250.), (32., 26.), Modifiers::SHIFT);
    h.apply(&r);
    let [x, y] = h.bezier(path).out_tangents[3];
    assert!(x > 0. && (x - y).abs() < 0.001);
}

#[test]
fn light_press_closing_a_mask_preserves_curves_and_converting_makes_a_corner() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    let r = h.click_drag((100., 100.), (20., 0.), Modifiers::NONE);
    h.apply(&r);
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let first = h.bezier(&mask);
    for at in [(300., 100.), (300., 250.), (101., 100.)] {
        let r = jitter(&mut h, at, true, Modifiers::NONE);
        h.apply(&r);
    }
    let p = h.bezier(&mask);
    assert!(p.closed);
    assert_eq!(p.in_tangents[0], first.in_tangents[0]);
    assert_eq!(p.out_tangents[0], first.out_tangents[0]);
    assert!(bae_motion::path::is_corner(&p, 1));
    h.tools().lock().set(Tool::ConvertVertex);
    let r = jitter(&mut h, (100., 100.), true, Modifiers::NONE);
    h.apply(&r);
    assert!(bae_motion::path::is_corner(&h.bezier(&mask), 0));
}

#[test]
fn pen_handle_length_in_physical_pixels_at_full_and_half_zoom() {
    // AE 26.2.1: at two physical pixels the whole displacement counts.
    // The viewer already accounts for display scaling in its comp transform.
    for (zoom, dpi) in [(1.0, 1.0), (0.5, 1.0), (1.0, 1.5), (0.5, 1.5)] {
        let mut h = H::new();
        h.ctx.set_pixels_per_point(dpi);
        let solid = h.layer("solid");
        h.select(&[&solid]);
        h.tools().lock().set(Tool::Pen);
        h.viewer.zoom = Some(zoom);
        h.frame(vec![], Modifiers::NONE);
        assert_eq!(h.ctx.pixels_per_point(), dpi);
        for (i, (dx, dy)) in [(1., 0.), (2., 0.), (0., 1.), (0., 2.), (8., 0.), (0., 0.)]
            .into_iter()
            .enumerate()
        {
            let press = (h.screen(80. + 85. * i as f64, 175.) * dpi).round() / dpi;
            let end = press + egui::vec2(dx, dy) / dpi;
            h.move_to(press, Modifiers::NONE, vec![]);
            h.pointer_button(press, true, Modifiers::NONE);
            if dx == 0. && dy == 0. {
                h.move_to(press + egui::vec2(8. / dpi, 0.), Modifiers::NONE, vec![]);
            }
            h.move_to(end, Modifiers::NONE, vec![]);
            let r = h.pointer_button(end, false, Modifiers::NONE);
            h.apply(&r);
            let mask = h.children(&solid.child("masks").unwrap())[0].clone();
            let path = h.bezier(&mask);
            let length = |d: f32| if d >= 2. { f64::from(d / zoom) } else { 0. };
            let (x, y) = (length(dx), length(dy));
            assert!(
                near(path.out_tangents[i], [x, y]),
                "{zoom}x at {dpi} dpi, vertex {i}: {:?}",
                path.out_tangents[i]
            );
            assert!(near(path.in_tangents[i], [-x, -y]));
        }
    }
}

#[test]
fn spline_pen_draws_syncs_switches_and_closes_mask() {
    use bae_motion::spline::{self, SplineMode};
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    h.tools().lock().options.spline_mode = SplineMode::BSpline;

    // Click 1 creates the mask; `sync_open_path` must keep the open spline alive
    // while `bae:spline_data` has not been written yet.
    let r = h.click(100.0, 100.0, Modifiers::NONE);
    one(&r, "mask.create");
    h.apply(&r);
    assert!(h.viewer.pen.drawing.is_some());
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    assert_eq!(spline::read_control(&h.stage, &mask, None), None);

    // Click 2 commits `spline.set_points` with point 0 (weight 1.0) and point 1 (Alt corner 0.0).
    let r = h.click(300.0, 100.0, Modifiers::ALT);
    let p = one(&r, "spline.set_points");
    assert_eq!(p["mode"], "b_spline");
    h.apply(&r);
    let ctrl = spline::read_control(&h.stage, &mask, None).expect("spline data saved");
    assert_eq!(ctrl.points.len(), 2);
    assert!((ctrl.points[0].weight - 1.0).abs() < 1e-6);
    assert!(ctrl.points[1].weight.abs() < 1e-6);

    // Click 3 adds another smooth control point.
    let r = h.click(300.0, 260.0, Modifiers::NONE);
    one(&r, "spline.set_points");
    h.apply(&r);
    assert_eq!(
        spline::read_control(&h.stage, &mask, None)
            .unwrap()
            .points
            .len(),
        3
    );

    // Undo reverts click 3; Pen syncs back from `bae:spline_data`.
    h.stage.undo(&h.author).unwrap();
    h.frame(Vec::new(), Modifiers::NONE);
    assert_eq!(
        spline::read_control(&h.stage, &mask, None)
            .unwrap()
            .points
            .len(),
        2
    );

    // Switching mode mid-draw converts the open cage and publishes a preview.
    h.tools().lock().options.spline_mode = SplineMode::XSpline;
    h.frame(Vec::new(), Modifiers::NONE);
    let preview = h.viewer.pen.path_preview();
    assert!(preview.is_some(), "mode switch updates GPU preview");
    assert_eq!(preview.unwrap().0, mask);

    // Add point 3 and close on point 0.
    let r = h.click(220.0, 260.0, Modifiers::NONE);
    let p = one(&r, "spline.set_points");
    assert_eq!(p["mode"], "x_spline");
    h.apply(&r);

    let r = h.click(101.0, 101.0, Modifiers::NONE);
    let p = one(&r, "spline.set_points");
    assert_eq!(p["control"]["closed"], true);
    h.apply(&r);
    assert_eq!(spline::spline_mode(&h.stage, &mask), SplineMode::XSpline);
    assert_eq!(h.value(&mask, "mode"), Some(Value::Enum("add".into())));
    assert!(h.viewer.pen.drawing.is_none());
}

#[test]
fn spline_pen_hover_insert_delete_toggle_and_weight_drag() {
    use bae_motion::spline::{self, SplineControl, SplinePoint};
    let mut h = H::new();
    let solid = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [200.0, 180.0], "size": [200.0, 120.0]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let init = SplineControl {
        closed: true,
        points: vec![
            SplinePoint::new([100.0, 100.0], 1.0),
            SplinePoint::new([300.0, 100.0], 1.0),
            SplinePoint::new([300.0, 260.0], 1.0),
            SplinePoint::new([100.0, 260.0], 1.0),
        ],
        snapshot: None,
    };
    h.run(
        "spline.set_points",
        json!({"path": mask, "mode": "b_spline", "control": init}),
    );
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);

    // Hover baked top edge (midpoint near (200, 113.3)) and click to insert a control point.
    let baked = h.bezier(&mask);
    let mid = bae_motion::path::point_at(&baked, 0, 0.5);
    let r = h.click(mid[0], mid[1], Modifiers::NONE);
    let p = one(&r, "spline.set_points");
    assert_eq!(p["control"]["points"].as_array().unwrap().len(), 5);
    h.apply(&r);

    // Hover a control point and click to delete it.
    let pt = spline::read_control(&h.stage, &mask, None).unwrap().points[1].pos;
    let r = h.click(pt[0], pt[1], Modifiers::NONE);
    let p = one(&r, "spline.set_points");
    assert_eq!(p["control"]["points"].as_array().unwrap().len(), 4);
    h.apply(&r);

    // Alt+click toggles smooth (1.0) -> hard corner (0.0) -> smooth (1.0).
    let r = h.click(100.0, 100.0, Modifiers::ALT);
    one(&r, "spline.set_points");
    h.apply(&r);
    let w_corner = spline::read_control(&h.stage, &mask, None).unwrap().points[0].weight;
    assert!(w_corner.abs() < 1e-6, "got {w_corner}");

    let r = h.click(100.0, 100.0, Modifiers::ALT);
    one(&r, "spline.set_points");
    h.apply(&r);
    let w_smooth = spline::read_control(&h.stage, &mask, None).unwrap().points[0].weight;
    assert!((w_smooth - 1.0).abs() < 1e-6, "got {w_smooth}");

    // Alt+drag adjusts weight and clamps to [0, 1] for Nuke B-Spline.
    let ctrl = spline::read_control(&h.stage, &mask, None).unwrap();
    let dir = spline::weight_handle_dir(&ctrl, 0);
    let r = h.click_drag(
        (ctrl.points[0].pos[0], ctrl.points[0].pos[1]),
        (-dir[0] * 120.0, -dir[1] * 120.0),
        Modifiers::ALT,
    );
    one(&r, "spline.set_points");
    h.apply(&r);
    let w_drag = spline::read_control(&h.stage, &mask, None).unwrap().points[0].weight;
    assert!((0.0..1.0).contains(&w_drag), "clamped weight: {w_drag}");
}

#[test]
fn spline_select_tool_drag_cage_weight_handle_delete_and_esc() {
    use bae_motion::spline::{self, SplineMode};
    let mut h = H::new();
    let solid = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [200.0, 180.0], "size": [200.0, 120.0]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Selection);
    let v0 = h.bezier(&mask).vertices[0];
    h.click(v0[0], v0[1], Modifiers::NONE);
    assert_eq!(h.viewer.select.vertices.prim.as_ref(), Some(&mask));
    assert_eq!(h.viewer.select.vertices.indices, [0]);

    // Switch via `path_menu` to Nuke B-Spline and Mocha X-Spline.
    let r = tool_action(&h, crate::path_menu::SPLINE_BSPLINE, json!({}));
    one(&r, "path.edit_whole");
    h.apply(&r);
    assert_eq!(spline::spline_mode(&h.stage, &mask), SplineMode::BSpline);
    let mcx = bae_ui::menu::MenuContext::new(&h.stage, &h.resources, crate::menus::WORKSPACE);
    assert!(crate::path_menu::all_spline_mode(&mcx, SplineMode::BSpline));

    let r = tool_action(&h, crate::path_menu::SPLINE_XSPLINE, json!({}));
    h.apply(&r);
    assert_eq!(spline::spline_mode(&h.stage, &mask), SplineMode::XSpline);
    assert!(
        spline::read_control(&h.stage, &mask, None)
            .unwrap()
            .snapshot
            .is_some()
    );

    // Drag a control point with Selection tool: commits `spline.set_points` and clears snapshot.
    h.tools().lock().set(Tool::Selection);
    let before = spline::read_control(&h.stage, &mask, None).unwrap();
    let p0 = before.points[0].pos;
    let r = h.click_drag((p0[0], p0[1]), (20.0, 10.0), Modifiers::NONE);
    one(&r, "spline.set_points");
    h.apply(&r);
    let after = spline::read_control(&h.stage, &mask, None).unwrap();
    assert!(after.snapshot.is_none(), "edit clears snapshot");
    assert!(near(after.points[0].pos, [p0[0] + 20.0, p0[1] + 10.0]));

    // Drag the selected control point's weight handle outward far beyond -1.0 -> clamped to -1.0.
    let view = h.viewer.last_view.unwrap();
    let (_, tip) = super::super::overlay::weight_handle_screen(
        &view,
        &bae_anim::glam::DMat4::IDENTITY,
        &after,
        0,
    )
    .unwrap();
    let sdir = super::super::overlay::weight_handle_screen_dir(
        &view,
        &bae_anim::glam::DMat4::IDENTITY,
        &after,
        0,
    );
    h.move_to(tip, Modifiers::NONE, Vec::new());
    h.pointer_button(tip, true, Modifiers::NONE);
    let far = tip - sdir * 200.0;
    h.move_to(far, Modifiers::NONE, Vec::new());
    assert!(h.viewer.select.busy(), "weight drag marks viewer busy");
    assert!(!h.viewer.select.path_previews().is_empty());
    let r = h.pointer_button(far, false, Modifiers::NONE);
    one(&r, "spline.set_points");
    h.apply(&r);
    let w_neg = spline::read_control(&h.stage, &mask, None).unwrap().points[0].weight;
    assert!((w_neg - (-1.0)).abs() < 1e-6, "got {w_neg}");

    // Escape cancels a weight drag without committing.
    let after_neg = spline::read_control(&h.stage, &mask, None).unwrap();
    let (_, tip2) = super::super::overlay::weight_handle_screen(
        &view,
        &bae_anim::glam::DMat4::IDENTITY,
        &after_neg,
        0,
    )
    .unwrap();
    h.move_to(tip2, Modifiers::NONE, Vec::new());
    h.pointer_button(tip2, true, Modifiers::NONE);
    let pulled = tip2 + sdir * 80.0;
    h.move_to(pulled, Modifiers::NONE, Vec::new());
    assert!(h.viewer.select.busy());
    h.key(Key::Escape);
    let r = h.pointer_button(pulled, false, Modifiers::NONE);
    assert!(r.invocations.is_empty(), "Esc canceled weight drag");

    // Delete removes the selected control point via `spline.set_points`.
    let pid = bae_ui::PanelId::new("composition");
    let mut requests = PanelRequests::default();
    let mut cx = PanelContext::new(
        &pid,
        "Composition",
        &h.stage,
        &h.author,
        &h.resources,
        &mut requests,
    );
    let comp = h
        .viewer
        .evaluate(
            &cx,
            &h.session(),
            &query::comp_info(&h.stage, &h.comp).unwrap(),
        )
        .unwrap();
    let prefs = super::super::prefs::ViewerPrefs::current(&h.resources);
    let paths = super::super::overlay::editable_paths(
        &h.stage,
        &comp,
        std::slice::from_ref(&solid),
        Some(prefs),
        h.viewer.last_view.as_ref(),
    );
    let deleted = super::super::path_edit::delete(
        &mut cx,
        &h.session(),
        &query::comp_info(&h.stage, &h.comp).unwrap(),
        &paths,
        &h.viewer.select.vertices,
    );
    assert!(deleted);
    one(&requests, "spline.set_points");
    h.apply(&requests);
    assert_eq!(
        spline::read_control(&h.stage, &mask, None)
            .unwrap()
            .points
            .len(),
        3
    );
}

#[test]
fn spline_center_new_anchor_commits_all_attrs_in_one_step() {
    use bae_motion::spline::{self, SplineMode};
    let mut h = H::new();
    let mut prefs = bae_prefs::Preferences::default();
    prefs.set(bae_prefs::keys::CENTER_SHAPE_ANCHOR, true);
    h.resources
        .insert(std::sync::Arc::new(bae_prefs::PrefsStore::new(prefs)));
    h.tools().lock().set(Tool::Pen);
    h.tools().lock().options.spline_mode = SplineMode::BSpline;

    let r = h.click(120.0, 100.0, Modifiers::NONE);
    one(&r, "shape.add");
    h.apply(&r);
    let r = h.click(280.0, 100.0, Modifiers::NONE);
    let p = one(&r, "attr.set_many");
    let attrs: Vec<&str> = p["edits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["attr"].as_str().unwrap())
        .collect();
    assert!(attrs.contains(&spline::SPLINE_MODE_ATTR), "{attrs:?}");
    assert!(attrs.contains(&spline::SPLINE_DATA_ATTR), "{attrs:?}");
    assert!(attrs.contains(&bae_motion::path::PATH_ATTR), "{attrs:?}");
    assert!(attrs.contains(&"transform:anchor_point"), "{attrs:?}");
    assert!(attrs.contains(&"transform:position"), "{attrs:?}");
    h.apply(&r);

    let layer = query::comp_layers(&h.stage, &h.comp)[0].clone();
    let group = h.contents(&layer)[0].clone();
    let path = h.contents(&group)[0].clone();
    assert_eq!(spline::spline_mode(&h.stage, &path), SplineMode::BSpline);
    assert_eq!(
        spline::read_control(&h.stage, &path, None)
            .unwrap()
            .points
            .len(),
        2
    );
}

#[test]
fn mask_feather_tool_preserves_spline_attributes() {
    use bae_motion::spline::{self, SplineControl, SplineMode, SplinePoint};
    let mut h = H::new();
    let solid = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [200.0, 150.0], "size": [200.0, 100.0]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let init = SplineControl {
        closed: true,
        points: vec![
            SplinePoint::new([100.0, 100.0], 1.0),
            SplinePoint::new([300.0, 100.0], 1.0),
            SplinePoint::new([300.0, 200.0], 1.0),
            SplinePoint::new([100.0, 200.0], 1.0),
        ],
        snapshot: None,
    };
    h.run(
        "spline.set_points",
        json!({"path": mask, "mode": "b_spline", "control": init}),
    );
    let before_ctrl = spline::read_control(&h.stage, &mask, None).unwrap();
    h.select(&[&solid]);
    h.tools().lock().set(Tool::MaskFeather);
    let mid = bae_motion::path::point_at(&h.bezier(&mask), 0, 0.5);
    let r = h.click_drag((mid[0], mid[1]), (0.0, -20.0), Modifiers::NONE);
    one(&r, "path.set_vertices");
    h.apply(&r);
    assert_eq!(h.bezier(&mask).feather.len(), 1);
    assert_eq!(spline::spline_mode(&h.stage, &mask), SplineMode::BSpline);
    assert_eq!(
        spline::read_control(&h.stage, &mask, None).unwrap(),
        before_ctrl
    );
}

#[test]
fn spline_pen_switch_back_to_bezier_clears_spline_attrs() {
    use bae_motion::spline::{self, SplineMode};
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    h.tools().lock().options.spline_mode = SplineMode::BSpline;

    let r = h.click(100.0, 100.0, Modifiers::NONE);
    h.apply(&r);
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let r = h.click(260.0, 100.0, Modifiers::NONE);
    h.apply(&r);
    assert_eq!(spline::spline_mode(&h.stage, &mask), SplineMode::BSpline);
    assert!(spline::read_control(&h.stage, &mask, None).is_some());

    // Switch back to Bezier mid-draw and add a third vertex.
    h.tools().lock().options.spline_mode = SplineMode::Bezier;
    h.frame(Vec::new(), Modifiers::NONE);
    let r = h.click(260.0, 240.0, Modifiers::NONE);
    assert_eq!(r.invocations.len(), 2, "{:?}", r.invocations);
    assert_eq!(r.invocations[0].id, "spline.set_points");
    assert_eq!(r.invocations[0].params["mode"], "bezier");
    assert_eq!(r.invocations[1].id, "path.set_vertices");
    h.apply(&r);

    assert_eq!(spline::spline_mode(&h.stage, &mask), SplineMode::Bezier);
    assert_eq!(spline::read_control(&h.stage, &mask, None), None);
    assert_eq!(h.bezier(&mask).vertices.len(), 3);
}

#[test]
fn pen_delayed_convert_returns_to_origin_then_keeps_the_released_handle() {
    use bae_motion::spline::{self, SplineMode};
    for mode in [SplineMode::BSpline, SplineMode::XSpline, SplineMode::Bezier] {
        let mut h = H::new();
        let solid = h.layer("solid");
        h.select(&[&solid]);
        h.tools().lock().set(Tool::Pen);
        h.tools().lock().options.spline_mode = mode;
        for (x, y) in [(100., 100.), (300., 100.), (300., 260.), (100., 100.)] {
            let r = h.click(x, y, Modifiers::NONE);
            h.apply(&r);
        }
        let mask = h.children(&solid.child("masks").unwrap())[0].clone();
        let before = h.bezier(&mask);
        let origin = h.screen(100., 100.);
        let dir = spline::read_control(&h.stage, &mask, None)
            .map(|ctrl| {
                let [x, y] = spline::weight_handle_dir(&ctrl, 0);
                vec2(x as f32, y as f32)
            })
            .unwrap_or(vec2(1., 0.));
        let end = origin + dir * 9.;
        h.move_to(origin, Modifiers::ALT, Vec::new());
        h.pointer_button(origin, true, Modifiers::ALT);
        h.move_to(end, Modifiers::ALT, Vec::new());
        let live = h.viewer.pen.path_preview().unwrap();
        assert_ne!(
            live.1, before,
            "{mode:?}: positive drag must change the curve"
        );
        h.move_to(origin, Modifiers::ALT, Vec::new());
        let reset = h.viewer.pen.path_preview().unwrap().1;
        assert_eq!(
            reset, before,
            "{mode:?}: returning to the press restores the curve"
        );
        h.move_to(end, Modifiers::ALT, Vec::new());
        let tip = if mode == SplineMode::Bezier {
            end
        } else {
            // A 9 pt drag reduces the default B weight to .75 and raises X to .75.
            origin + dir * 27.
        };
        let revision = h.stage.revision();
        let r = h.pointer_button(end, false, Modifiers::ALT);
        for delayed in [false, true] {
            if delayed {
                h.frame(Vec::new(), Modifiers::ALT);
            }
            assert_eq!(h.stage.revision(), revision);
            assert!(!h.viewer.pen.busy());
            assert_eq!(h.viewer.pen.path_preview().as_ref(), Some(&live));
            assert!(
                flat_shapes(&h.shapes)
                    .iter()
                    .any(|s| matches!(s, egui::Shape::Circle(c) if c.center.distance(tip) < 0.01)),
                "{mode:?}: released handle should stay at {tip:?}"
            );
        }
        h.apply(&r);
        assert!(h.viewer.pen.path_preview().is_none());
        assert_eq!(h.bezier(&mask), live.1);
    }
}

#[test]
fn pen_delayed_open_commit_and_close_keep_the_working_geometry() {
    use bae_motion::spline::SplineMode;
    for mode in [SplineMode::BSpline, SplineMode::XSpline, SplineMode::Bezier] {
        let mut h = H::new();
        let solid = h.layer("solid");
        h.select(&[&solid]);
        h.tools().lock().set(Tool::Pen);
        h.tools().lock().options.spline_mode = mode;
        for (x, y) in [(100., 100.), (300., 100.)] {
            let r = h.click(x, y, Modifiers::NONE);
            h.apply(&r);
        }
        let mask = h.children(&solid.child("masks").unwrap())[0].clone();
        let r = h.click(300., 260., Modifiers::NONE);
        let open = h.viewer.pen.drawing.as_ref().unwrap().path.clone();
        h.frame(Vec::new(), Modifiers::NONE);
        assert_eq!(
            h.viewer.pen.drawing.as_ref().unwrap().path,
            open,
            "{mode:?}"
        );
        h.apply(&r);
        assert_eq!(h.bezier(&mask), open);

        let origin = h.screen(100., 100.);
        let end = origin + vec2(12., 10.);
        h.move_to(origin, Modifiers::NONE, Vec::new());
        h.pointer_button(origin, true, Modifiers::NONE);
        h.move_to(end, Modifiers::NONE, Vec::new());
        let closed = h.viewer.pen.drawing.as_ref().unwrap().path.clone();
        assert!(closed.closed);
        let r = h.pointer_button(end, false, Modifiers::NONE);
        assert!(h.viewer.pen.drawing.is_none());
        assert_eq!(h.viewer.pen.path_preview().unwrap().1, closed);
        h.frame(Vec::new(), Modifiers::NONE);
        assert_eq!(h.viewer.pen.path_preview().unwrap().1, closed);
        h.apply(&r);
        assert!(h.viewer.pen.path_preview().is_none());
        assert_eq!(h.bezier(&mask), closed);
    }
}

#[test]
fn spline_pen_closing_drag_previews_closed_and_esc_restores() {
    use bae_motion::spline::{self, SplineMode};
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    h.tools().lock().options.spline_mode = SplineMode::BSpline;

    for (x, y) in [(100.0, 100.0), (300.0, 100.0), (300.0, 260.0)] {
        let r = h.click(x, y, Modifiers::NONE);
        h.apply(&r);
    }
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let before = spline::read_control(&h.stage, &mask, None).unwrap();
    let p0 = h.screen(100.0, 100.0);
    h.move_to(p0, Modifiers::NONE, Vec::new());
    h.pointer_button(p0, true, Modifiers::NONE);
    let dragged = h.screen(160.0, 130.0);
    h.move_to(dragged, Modifiers::NONE, Vec::new());

    // During closing drag, preview must already be closed and reflect tuned weight.
    let d = h.viewer.pen.drawing.as_ref().expect("drawing stays open");
    assert!(d.spline.closed, "closing drag marks spline closed live");
    assert!(d.path.closed, "baked preview is closed live");
    assert!(
        h.viewer.pen.path_preview().is_some_and(|(_, p)| p.closed),
        "GPU path preview is closed during drag"
    );

    // Esc restores open state and original point 0 weight without committing.
    h.key(Key::Escape);
    let r = h.pointer_button(dragged, false, Modifiers::NONE);
    assert!(r.invocations.is_empty(), "Esc canceled closing drag");
    let d = h.viewer.pen.drawing.as_ref().expect("drawing remains open");
    assert!(!d.spline.closed, "Esc restored open spline");
    assert!((d.spline.points[0].weight - before.points[0].weight).abs() < 1e-6);
}

#[test]
fn spline_select_segment_maps_xspline_baked_segment_to_control_span() {
    use bae_motion::spline::{self, SplineControl, SplinePoint};
    let mut h = H::new();
    let solid = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [200.0, 180.0], "size": [200.0, 120.0]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let ctrl = SplineControl {
        closed: true,
        points: vec![
            SplinePoint::new([100.0, 100.0], 0.9),
            SplinePoint::new([320.0, 100.0], -0.6),
            SplinePoint::new([320.0, 260.0], 0.9),
            SplinePoint::new([100.0, 260.0], -0.6),
        ],
        snapshot: None,
    };
    h.run(
        "spline.set_points",
        json!({"path": mask, "mode": "x_spline", "control": ctrl}),
    );
    let baked = h.bezier(&mask);
    assert!(
        baked.vertices.len() > 4,
        "adaptive X-Spline bake should subdivide: {}",
        baked.vertices.len()
    );
    // Pick a point on the last baked segment (belongs to closing span 3 -> 0).
    let last_seg = baked.vertices.len() - 1;
    let mid = bae_motion::path::point_at(&baked, last_seg, 0.5);
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Selection);
    h.click(mid[0], mid[1], Modifiers::NONE);
    let mut idx = h.viewer.select.vertices.indices.clone();
    idx.sort_unstable();
    assert_eq!(
        idx,
        [0, 3],
        "last baked segment maps to control span 3 -> 0"
    );
    assert!(spline::read_control(&h.stage, &mask, None).is_some());
}

#[test]
fn spline_free_transform_partial_xspline_moves_control_points() {
    use bae_motion::spline::{self, SplineControl, SplinePoint, SplineSnapshot};
    let mut h = H::new();
    let solid = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [200.0, 180.0], "size": [200.0, 120.0]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let init = SplineControl {
        closed: true,
        points: vec![
            SplinePoint::new([100.0, 100.0], 0.9),
            SplinePoint::new([320.0, 100.0], -0.6),
            SplinePoint::new([320.0, 260.0], 0.9),
            SplinePoint::new([100.0, 260.0], -0.6),
        ],
        snapshot: Some(SplineSnapshot {
            mode: bae_motion::spline::SplineMode::BSpline,
            points: vec![
                SplinePoint::new([100.0, 100.0], 1.0),
                SplinePoint::new([320.0, 100.0], 1.0),
                SplinePoint::new([320.0, 260.0], 1.0),
                SplinePoint::new([100.0, 260.0], 1.0),
            ],
        }),
    };
    h.run(
        "spline.set_points",
        json!({"path": mask, "mode": "x_spline", "control": init}),
    );
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Selection);
    let view = h.viewer.last_view.unwrap();
    let pid = bae_ui::PanelId::new("composition");
    let mut requests = PanelRequests::default();
    let info = query::comp_info(&h.stage, &h.comp).unwrap();
    let comp = h
        .viewer
        .evaluate(
            &PanelContext::new(
                &pid,
                "Composition",
                &h.stage,
                &h.author,
                &h.resources,
                &mut requests,
            ),
            &h.session(),
            &info,
        )
        .unwrap();
    let paths = super::super::overlay::editable_paths(
        &h.stage,
        &comp,
        std::slice::from_ref(&solid),
        None,
        Some(&view),
    );
    let mut ft = super::super::free_transform::FreeTransform::new(&paths[0], &[0, 2]).unwrap();
    let start = view.to_screen(DVec2::new(150.0, 150.0));
    let end = view.to_screen(DVec2::new(180.0, 175.0));
    assert!(ft.press(&view, start));
    ft.update(&view, end, false, false);
    assert!(ft.preview_spline().is_some());
    {
        let mut cx = PanelContext::new(
            &pid,
            "Composition",
            &h.stage,
            &h.author,
            &h.resources,
            &mut requests,
        );
        let _ = h.ctx.run_ui(egui::RawInput::default(), |ui| {
            ft.release(&mut cx, &h.session(), &info, ui);
        });
    }
    let p = one(&requests, "spline.set_points");
    assert_eq!(p["mode"], "x_spline");
    h.apply(&requests);

    let after = spline::read_control(&h.stage, &mask, None).unwrap();
    assert!(after.snapshot.is_none(), "FreeTransform clears snapshot");
    assert!(near(after.points[0].pos, [130.0, 125.0]));
    assert!(
        near(after.points[1].pos, [320.0, 100.0]),
        "unselected point stays put"
    );
    assert!(near(after.points[2].pos, [350.0, 285.0]));
    assert!(
        near(after.points[3].pos, [100.0, 260.0]),
        "unselected point stays put"
    );
}

#[test]
fn spline_pen_sync_reads_animated_key_time() {
    use bae_motion::spline::{self, SplineControl, SplineMode, SplinePoint};
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    h.tools().lock().options.spline_mode = SplineMode::BSpline;

    let r = h.click(100.0, 100.0, Modifiers::NONE);
    h.apply(&r);
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let r = h.click(260.0, 100.0, Modifiers::NONE);
    h.apply(&r);

    // Animate `path`, write a distinct spline control at t = 1s, move CTI there, and sync.
    let t1 = bae_model::Time::from_seconds(1.0);
    h.run(
        "attr.set_animated",
        json!({"path": mask, "attr": "path", "animated": true, "time": 0}),
    );
    let at_t1 = SplineControl {
        closed: false,
        points: vec![
            SplinePoint::new([120.0, 140.0], 1.0),
            SplinePoint::new([300.0, 140.0], 1.0),
            SplinePoint::new([300.0, 280.0], 0.5),
        ],
        snapshot: None,
    };
    h.run(
        "spline.set_points",
        json!({"path": mask, "time": t1, "mode": "b_spline", "control": at_t1}),
    );
    let info = query::comp_info(&h.stage, &h.comp).unwrap();
    h.session().lock().set_time(&info, t1);
    h.frame(Vec::new(), Modifiers::NONE);

    let d = h.viewer.pen.drawing.as_ref().expect("drawing stays open");
    assert_eq!(d.spline.points.len(), 3);
    assert!(near(d.spline.points[2].pos, [300.0, 280.0]));
    assert!(spline::read_control(&h.stage, &mask, Some(t1)).is_some());
}

#[test]
fn spline_tracked_mask_moves_control_points_and_interpolates_midframes() {
    use bae_motion::spline::{self, SplineControl, SplineMode, SplinePoint};
    use bae_track::worker::mask::{self, TrackedMask};

    let mut h = H::new();
    let solid = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [200.0, 160.0], "size": [120.0, 80.0]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let ctrl0 = SplineControl {
        closed: true,
        points: vec![
            SplinePoint::new([140.0, 120.0], 1.0),
            SplinePoint::new([260.0, 120.0], 1.0),
            SplinePoint::new([260.0, 200.0], 1.0),
            SplinePoint::new([140.0, 200.0], 1.0),
        ],
        snapshot: None,
    };
    h.run(
        "spline.set_points",
        json!({"path": mask, "mode": "b_spline", "control": ctrl0}),
    );
    let ctrl1 = spline::warp_control(&ctrl0, |[x, y]| [x + 40.0, y + 20.0]);
    let path0 = spline::bake_to_bezier(SplineMode::BSpline, &ctrl0);
    let path1 = spline::bake_to_bezier(SplineMode::BSpline, &ctrl1);
    let t0 = bae_model::Time::ZERO;
    let t1 = bae_model::Time::from_seconds(1.0);
    let t_mid = bae_model::Time::from_seconds(0.5);
    let edits = mask::keys(
        &h.stage,
        &[
            (
                t0,
                vec![TrackedMask {
                    mask: mask.clone(),
                    path: path0,
                    spline: Some(ctrl0.clone()),
                }],
            ),
            (
                t1,
                vec![TrackedMask {
                    mask: mask.clone(),
                    path: path1,
                    spline: Some(ctrl1.clone()),
                }],
            ),
        ],
    );
    h.run("attr.set_many", json!({"auto_key": true, "edits": edits}));
    h.select(&[&solid]);

    let info = query::comp_info(&h.stage, &h.comp).unwrap();
    let pid = bae_ui::PanelId::new("composition");
    let check_at = |h: &mut H, t: bae_model::Time, shift: [f64; 2]| {
        h.session().lock().set_time(&info, t);
        let mut requests = PanelRequests::default();
        let comp = h
            .viewer
            .evaluate(
                &PanelContext::new(
                    &pid,
                    "Composition",
                    &h.stage,
                    &h.author,
                    &h.resources,
                    &mut requests,
                ),
                &h.session(),
                &info,
            )
            .unwrap();
        let paths = super::super::overlay::editable_paths(
            &h.stage,
            &comp,
            std::slice::from_ref(&solid),
            None,
            h.viewer.last_view.as_ref(),
        );
        let got = paths[0].spline.as_ref().expect("spline present");
        for (pt, base) in got.points.iter().zip(&ctrl0.points) {
            assert!(
                near(pt.pos, [base.pos[0] + shift[0], base.pos[1] + shift[1]]),
                "at {t:?}: got {:?}, base {:?}",
                pt.pos,
                base.pos
            );
        }
    };
    check_at(&mut h, t0, [0.0, 0.0]);
    check_at(&mut h, t_mid, [20.0, 10.0]);
    check_at(&mut h, t1, [40.0, 20.0]);
}

#[test]
fn spline_legacy_tracked_mask_syncs_control_points_to_moved_path() {
    use bae_motion::spline::{self, SplineControl, SplineMode, SplinePoint};

    let mut h = H::new();
    let solid = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [200.0, 160.0], "size": [120.0, 80.0]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let ctrl0 = SplineControl {
        closed: true,
        points: vec![
            SplinePoint::new([140.0, 120.0], 1.0),
            SplinePoint::new([260.0, 120.0], 1.0),
            SplinePoint::new([260.0, 200.0], 1.0),
            SplinePoint::new([140.0, 200.0], 1.0),
        ],
        snapshot: None,
    };
    h.run(
        "spline.set_points",
        json!({"path": mask, "mode": "b_spline", "control": ctrl0}),
    );
    // Simulate a pre-fix tracked mask where only `path` moved while `bae:spline_data` stayed put.
    let shifted = spline::bake_to_bezier(
        SplineMode::BSpline,
        &spline::warp_control(&ctrl0, |[x, y]| [x + 80.0, y + 40.0]),
    );
    let mut params = serde_json::to_value(&shifted).unwrap();
    params["path"] = json!(mask);
    h.run("path.set_vertices", params);
    h.select(&[&solid]);

    let info = query::comp_info(&h.stage, &h.comp).unwrap();
    let pid = bae_ui::PanelId::new("composition");
    let mut requests = PanelRequests::default();
    let comp = h
        .viewer
        .evaluate(
            &PanelContext::new(
                &pid,
                "Composition",
                &h.stage,
                &h.author,
                &h.resources,
                &mut requests,
            ),
            &h.session(),
            &info,
        )
        .unwrap();
    let paths = super::super::overlay::editable_paths(
        &h.stage,
        &comp,
        std::slice::from_ref(&solid),
        None,
        h.viewer.last_view.as_ref(),
    );
    let got = paths[0].spline.as_ref().expect("spline present");
    for (pt, base) in got.points.iter().zip(&ctrl0.points) {
        assert!(
            near(pt.pos, [base.pos[0] + 80.0, base.pos[1] + 40.0]),
            "got {:?}, base {:?}",
            pt.pos,
            base.pos
        );
    }
}

fn flat_shapes(shapes: &[egui::epaint::ClippedShape]) -> Vec<&egui::Shape> {
    fn push<'a>(s: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
        match s {
            egui::Shape::Vec(v) => v.iter().for_each(|c| push(c, out)),
            other => out.push(other),
        }
    }
    let mut out = Vec::new();
    for cs in shapes {
        push(&cs.shape, &mut out);
    }
    out
}

fn matches_stroke_color(s: &egui::Shape, color: egui::Color32) -> bool {
    match s {
        egui::Shape::Path(p) => p.stroke.color == egui::epaint::ColorMode::Solid(color),
        egui::Shape::LineSegment { stroke, .. } => stroke.color == color,
        egui::Shape::Circle(c) => c.stroke.color == color,
        egui::Shape::Rect(r) => r.stroke.color == color,
        _ => false,
    }
}

fn has_stroke_color(shapes: &[egui::epaint::ClippedShape], color: egui::Color32) -> bool {
    flat_shapes(shapes)
        .into_iter()
        .any(|s| matches_stroke_color(s, color))
}

#[test]
fn pen_hover_preview_renders_lighter_curve_in_all_modes_without_mutating_stage() {
    use super::super::pen_tool;
    use bae_motion::spline::SplineMode;

    let cases = [
        (SplineMode::Bezier, false),
        (SplineMode::Bezier, true),
        (SplineMode::BSpline, false),
        (SplineMode::XSpline, false),
    ];
    for (mode, roto) in cases {
        let mut h = H::new();
        h.tools().lock().set(Tool::Pen);
        h.tools().lock().options.spline_mode = mode;
        h.tools().lock().options.roto_bezier = roto;

        let r = h.click(100.0, 120.0, Modifiers::NONE);
        h.apply(&r);
        let base_color = h.viewer.pen.drawing.as_ref().unwrap().color;
        let preview_col = pen_tool::preview_color(base_color);
        assert!(
            preview_col.a() < base_color.a(),
            "preview should be translucent"
        );
        let [br, bg, bb, _] = base_color.to_srgba_unmultiplied();
        let [pr, pg, pb, _] = preview_col.to_srgba_unmultiplied();
        assert!(
            pr >= br && pg >= bg && pb >= bb,
            "preview should lift RGB toward white: {base_color:?} -> {preview_col:?}"
        );
        assert_ne!(preview_col, base_color);

        // Hover after point 1: preview appears without emitting commands or mutating stage.
        let stage_before = h.stage.revision();
        let r = h.move_to(h.screen(260.0, 120.0), Modifiers::NONE, Vec::new());
        assert!(r.invocations.is_empty(), "mode={mode:?} roto={roto}");
        assert_eq!(h.stage.revision(), stage_before);
        assert!(
            has_stroke_color(&h.shapes, preview_col),
            "point-1 preview missing for mode={mode:?} roto={roto}"
        );

        // Add point 2 and hover candidate point 3: preview renders BEFORE committed open path.
        let r = h.click(260.0, 120.0, Modifiers::NONE);
        h.apply(&r);
        let stage_before = h.stage.revision();
        let r = h.move_to(h.screen(260.0, 260.0), Modifiers::NONE, Vec::new());
        assert!(r.invocations.is_empty());
        assert_eq!(h.stage.revision(), stage_before);
        let shapes = flat_shapes(&h.shapes);
        let last_preview_idx = shapes
            .iter()
            .rposition(|s| matches_stroke_color(s, preview_col))
            .expect("point-2 preview stroke present");
        let committed_path_after = shapes[last_preview_idx + 1..].iter().any(|s| {
            matches!(
                s,
                egui::Shape::Path(p) if p.stroke.color == egui::epaint::ColorMode::Solid(base_color)
            )
        });
        assert!(
            committed_path_after,
            "preview must draw before committed open path (mode={mode:?} roto={roto})"
        );

        // Spline modes also draw a softer dashed candidate cage leg.
        if mode != SplineMode::Bezier {
            let cage_col = preview_col.gamma_multiply(0.65);
            assert!(
                has_stroke_color(&h.shapes, cage_col),
                "candidate dashed cage leg missing for {mode:?}"
            );
        }
    }
}

#[test]
fn pen_hover_preview_curves_for_bezier_handle_roto_and_splines() {
    use super::super::pen_tool;
    use bae_motion::spline::SplineMode;

    // Plain Bezier: dragged outgoing handle produces a curved preview segment.
    let mut h = H::new();
    h.tools().lock().set(Tool::Pen);
    let r = h.click_drag((120.0, 140.0), (0.0, -80.0), Modifiers::NONE);
    h.apply(&r);
    let view = h.viewer.last_view.unwrap();
    let d = h.viewer.pen.drawing.as_ref().unwrap();
    let preview = pen_tool::hover_preview(d, &view, h.screen(320.0, 140.0), false, false, false)
        .expect("bezier preview");
    assert!(!preview.closing);
    assert_eq!(preview.path.vertices.len(), 2);
    assert!(preview.path.out_tangents[0][1] < -50.0);
    assert!(near(preview.path.in_tangents[1], [0.0, 0.0]));
    let preview_col = pen_tool::preview_color(d.color);
    h.move_to(h.screen(320.0, 140.0), Modifiers::NONE, Vec::new());
    let curved = flat_shapes(&h.shapes).into_iter().any(|s| match s {
        egui::Shape::Path(p) => {
            p.stroke.color == egui::epaint::ColorMode::Solid(preview_col) && p.points.len() > 2
        }
        _ => false,
    });
    assert!(
        curved,
        "curved Bezier preview should flatten into >2 points"
    );

    // RotoBezier: hovering point 3 bends the preceding span 0 -> 1.
    let mut h = H::new();
    h.tools().lock().set(Tool::Pen);
    h.tools().lock().options.roto_bezier = true;
    for (x, y) in [(100.0, 140.0), (200.0, 80.0)] {
        let r = h.click(x, y, Modifiers::NONE);
        h.apply(&r);
    }
    let view = h.viewer.last_view.unwrap();
    let d = h.viewer.pen.drawing.as_ref().unwrap();
    let committed_mid = bae_motion::path::point_at(&d.path, 0, 0.5);
    let preview = pen_tool::hover_preview(d, &view, h.screen(300.0, 140.0), false, false, true)
        .expect("roto preview");
    let preview_mid = bae_motion::path::point_at(&preview.path, 0, 0.5);
    let roto_dist = (preview_mid[0] - committed_mid[0]).hypot(preview_mid[1] - committed_mid[1]);
    assert!(
        roto_dist > 1.0,
        "RotoBezier preview should bend previous span: {committed_mid:?} -> {preview_mid:?}"
    );

    // B-Spline & X-Spline: hovering point 3 bends the preceding span toward the cursor.
    for mode in [SplineMode::BSpline, SplineMode::XSpline] {
        let mut h = H::new();
        h.tools().lock().set(Tool::Pen);
        h.tools().lock().options.spline_mode = mode;
        for (x, y) in [(100.0, 140.0), (220.0, 80.0)] {
            let r = h.click(x, y, Modifiers::NONE);
            h.apply(&r);
        }
        let view = h.viewer.last_view.unwrap();
        let d = h.viewer.pen.drawing.as_ref().unwrap();
        let committed_mid = bae_motion::path::point_at(&d.path, 0, 0.5);
        let preview =
            pen_tool::hover_preview(d, &view, h.screen(260.0, 260.0), false, false, false)
                .expect("spline preview");
        let preview_mid = bae_motion::path::point_at(&preview.path, 0, 0.5);
        let dist = (preview_mid[0] - committed_mid[0]).hypot(preview_mid[1] - committed_mid[1]);
        assert!(
            dist > 1.0,
            "{mode:?} preview should bend preceding span toward cursor: {committed_mid:?} -> {preview_mid:?}"
        );
    }
}

#[test]
fn pen_hover_preview_shift_constrains_45_and_alt_makes_spline_corner_diamond() {
    use super::super::pen_tool;
    use bae_motion::spline::SplineMode;

    // Shift constrains candidate point to 45° relative to the last placed point.
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    let r = h.click(100.0, 100.0, Modifiers::NONE);
    h.apply(&r);
    let view = h.viewer.last_view.unwrap();
    let d = h.viewer.pen.drawing.as_ref().unwrap();
    let preview = pen_tool::hover_preview(d, &view, h.screen(210.0, 190.0), true, false, false)
        .expect("shift preview");
    let delta = preview.at - DVec2::new(100.0, 100.0);
    assert!(
        (delta.x - delta.y).abs() < 1e-3,
        "expected 45° constraint: {delta:?}"
    );
    let preview_col = pen_tool::preview_color(d.color);
    let expected_screen = view.to_screen(preview.at);
    h.move_to(h.screen(210.0, 190.0), Modifiers::SHIFT, Vec::new());
    let square_at_45 = flat_shapes(&h.shapes).into_iter().any(|s| match s {
        egui::Shape::Rect(r) => {
            r.stroke.color == preview_col && r.rect.center().distance(expected_screen) < 1.0
        }
        _ => false,
    });
    assert!(square_at_45, "Bezier ghost square must sit at 45° position");

    // Alt in B-Spline / X-Spline sets candidate weight to 0.0 and draws a hollow diamond.
    for mode in [SplineMode::BSpline, SplineMode::XSpline] {
        let mut h = H::new();
        let solid = h.layer("solid");
        h.select(&[&solid]);
        h.tools().lock().set(Tool::Pen);
        h.tools().lock().options.spline_mode = mode;
        for (x, y) in [(100.0, 120.0), (240.0, 120.0)] {
            let r = h.click(x, y, Modifiers::NONE);
            h.apply(&r);
        }
        let view = h.viewer.last_view.unwrap();
        let d = h.viewer.pen.drawing.as_ref().unwrap();
        let preview_col = pen_tool::preview_color(d.color);
        let smooth_preview =
            pen_tool::hover_preview(d, &view, h.screen(320.0, 220.0), false, false, false).unwrap();
        let corner_preview =
            pen_tool::hover_preview(d, &view, h.screen(320.0, 220.0), false, true, false).unwrap();
        // Compare against explicit bake with weight = 0.0.
        let mut expected_ctrl = d.spline.clone();
        expected_ctrl
            .points
            .push(bae_motion::spline::SplinePoint::new([320.0, 220.0], 0.0));
        let expected_baked = bae_motion::spline::bake_to_bezier(mode, &expected_ctrl);
        assert_eq!(corner_preview.path, expected_baked);
        assert_eq!(smooth_preview.path, expected_baked);

        // Smooth hover draws a hollow circle ghost point.
        h.move_to(h.screen(320.0, 220.0), Modifiers::NONE, Vec::new());
        let has_circle = flat_shapes(&h.shapes).into_iter().any(|s| match s {
            egui::Shape::Circle(c) => {
                c.stroke.color == preview_col
                    && c.fill == egui::Color32::TRANSPARENT
                    && c.center.distance(h.screen(320.0, 220.0)) < 1.0
            }
            _ => false,
        });
        assert!(has_circle, "{mode:?} smooth hover draws hollow circle");

        // Alt hover draws a hollow 4-point diamond ghost point.
        h.move_to(h.screen(320.0, 220.0), Modifiers::ALT, Vec::new());
        let has_diamond = flat_shapes(&h.shapes).into_iter().any(|s| match s {
            egui::Shape::Path(p) => {
                p.closed
                    && p.fill == egui::Color32::TRANSPARENT
                    && p.stroke.color == egui::epaint::ColorMode::Solid(preview_col)
                    && p.points.len() == 4
            }
            _ => false,
        });
        assert!(has_diamond, "{mode:?} Alt hover draws hollow diamond");
    }
}

#[test]
fn pen_hover_preview_closes_on_first_vertex_and_hides_ghost_marker() {
    use super::super::pen_tool;
    use bae_motion::spline::SplineMode;

    for (mode, roto) in [
        (SplineMode::Bezier, false),
        (SplineMode::Bezier, true),
        (SplineMode::BSpline, false),
        (SplineMode::XSpline, false),
    ] {
        let mut h = H::new();
        let solid = h.layer("solid");
        h.select(&[&solid]);
        h.tools().lock().set(Tool::Pen);
        h.tools().lock().options.spline_mode = mode;
        h.tools().lock().options.roto_bezier = roto;

        for (x, y) in [(100.0, 100.0), (260.0, 100.0), (260.0, 220.0)] {
            let r = h.click(x, y, Modifiers::NONE);
            h.apply(&r);
        }
        let view = h.viewer.last_view.unwrap();
        let d = h.viewer.pen.drawing.as_ref().unwrap();
        let preview_col = pen_tool::preview_color(d.color);
        let p0_near = h.screen(101.0, 101.0);
        let preview = pen_tool::hover_preview(d, &view, p0_near, false, false, roto)
            .expect("closing preview");
        assert!(preview.closing, "mode={mode:?} roto={roto}");
        if mode != SplineMode::Bezier || roto {
            assert!(preview.path.closed, "mode={mode:?} roto={roto}");
        } else {
            assert!(!preview.path.closed);
            assert!(near(preview.path.vertices[0], [260.0, 220.0]));
            assert!(near(preview.path.vertices[1], [100.0, 100.0]));
        }

        h.move_to(p0_near, Modifiers::NONE, Vec::new());
        assert!(has_stroke_color(&h.shapes, preview_col));
        let has_ghost_marker = flat_shapes(&h.shapes).into_iter().any(|s| match s {
            egui::Shape::Rect(r) => r.stroke.color == preview_col,
            egui::Shape::Circle(c) => c.stroke.color == preview_col,
            egui::Shape::Path(p) => {
                p.closed
                    && p.points.len() == 4
                    && p.stroke.color == egui::epaint::ColorMode::Solid(preview_col)
            }
            _ => false,
        });
        assert!(
            !has_ghost_marker,
            "closing preview must omit ghost marker for mode={mode:?} roto={roto}"
        );
        if mode != SplineMode::Bezier {
            assert!(has_stroke_color(
                &h.shapes,
                preview_col.gamma_multiply(0.65)
            ));
        }
    }
}

#[test]
fn pen_hover_preview_hidden_when_placing_outside_inactive_cmd_or_convert_hover() {
    use super::super::pen_tool;

    let mut h = H::new();
    let solid = h.layer("solid");
    // Add an existing mask so we can test Alt-hover ConvertVertex over an existing vertex.
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [480.0, 200.0], "size": [100.0, 80.0]}),
    );
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    let r = h.click(100.0, 120.0, Modifiers::NONE);
    h.apply(&r);
    let r = h.click(220.0, 120.0, Modifiers::NONE);
    h.apply(&r);
    let base_color = h.viewer.pen.drawing.as_ref().unwrap().color;
    let preview_col = pen_tool::preview_color(base_color);

    // Baseline: normal hover shows preview.
    let target = h.screen(280.0, 240.0);
    h.move_to(target, Modifiers::NONE, Vec::new());
    assert!(has_stroke_color(&h.shapes, preview_col));

    // Hidden when hovering within 1 px of the last placed point.
    h.move_to(h.screen(220.0, 120.0), Modifiers::NONE, Vec::new());
    assert!(!has_stroke_color(&h.shapes, preview_col));

    // Hidden while placing/dragging a new vertex.
    h.pointer_button(target, true, Modifiers::NONE);
    assert!(h.viewer.pen.places_point());
    h.move_to(h.screen(320.0, 240.0), Modifiers::NONE, Vec::new());
    assert!(!has_stroke_color(&h.shapes, preview_col));
    let r = h.pointer_button(h.screen(320.0, 240.0), false, Modifiers::NONE);
    h.apply(&r);

    // Hidden when pointer leaves viewer.
    h.move_to(h.screen(380.0, 260.0), Modifiers::NONE, Vec::new());
    assert!(has_stroke_color(&h.shapes, preview_col));
    h.frame(vec![Event::PointerGone], Modifiers::NONE);
    assert!(!has_stroke_color(&h.shapes, preview_col));

    // Hidden when holding Cmd/Ctrl (temporary Selection tool).
    h.move_to(h.screen(380.0, 260.0), Modifiers::COMMAND, Vec::new());
    assert!(!has_stroke_color(&h.shapes, preview_col));

    // Hidden when Alt-hovering an existing mask vertex (acting == ConvertVertex).
    // Existing rect mask top-right vertex is at (530, 160).
    h.move_to(h.screen(530.0, 160.0), Modifiers::ALT, Vec::new());
    assert!(!has_stroke_color(&h.shapes, preview_col));

    // Hidden when switching away from Pen tool.
    h.tools().lock().set(Tool::Selection);
    h.move_to(h.screen(380.0, 260.0), Modifiers::NONE, Vec::new());
    assert!(!has_stroke_color(&h.shapes, preview_col));
}

#[test]
fn pen_resumes_open_bezier_mask_and_shape_from_tail_after_selection_and_syncs_mode() {
    use super::super::pen_tool;
    use bae_motion::spline::SplineMode;

    // Open Bezier mask: V -> select last vertex -> change toolbar mode -> G.
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    for (x, y) in [(100.0, 100.0), (260.0, 100.0), (260.0, 220.0)] {
        let r = h.click(x, y, Modifiers::NONE);
        h.apply(&r);
    }
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    assert!(h.viewer.pen.drawing.is_none());

    // Advance past the double-click window after placing the tail vertex.
    h.time += 1.0;
    h.click(260.0, 220.0, Modifiers::NONE);
    assert_eq!(h.viewer.select.vertices.prim.as_ref(), Some(&mask));
    assert_eq!(h.viewer.select.vertices.indices, [2]);

    // Toolbar switched to a different mode while in Selection.
    h.tools().lock().options.spline_mode = SplineMode::BSpline;
    h.tools().lock().set(Tool::Pen);
    h.move_to(h.screen(180.0, 260.0), Modifiers::NONE, Vec::new());

    assert_eq!(h.tools().lock().options.spline_mode, SplineMode::Bezier);
    assert!(h.viewer.select.vertices.is_empty());
    let base_color = h.viewer.pen.drawing.as_ref().expect("resumed").color;
    assert!(
        has_stroke_color(&h.shapes, pen_tool::preview_color(base_color)),
        "hover preview activates on first frame after G"
    );

    // Next click appends to the same mask (no Mask 2).
    let r = h.click(140.0, 220.0, Modifiers::NONE);
    assert_eq!(one(&r, "path.set_vertices")["path"], json!(mask));
    h.apply(&r);
    assert_eq!(h.children(&solid.child("masks").unwrap()).len(), 1);
    assert_eq!(h.bezier(&mask).vertices.len(), 4);

    // Clicking vertex 0 closes the resumed mask.
    let r = h.click(100.0, 100.0, Modifiers::NONE);
    one(&r, "path.set_vertices");
    h.apply(&r);
    assert!(h.bezier(&mask).closed);
    assert!(h.viewer.pen.drawing.is_none());

    // Open Bezier shape path: same workflow with toolbar switched to X-Spline.
    let mut h = H::new();
    h.tools().lock().set(Tool::Pen);
    for (x, y) in [(120.0, 100.0), (280.0, 100.0), (280.0, 220.0)] {
        let r = h.click(x, y, Modifiers::NONE);
        h.apply(&r);
    }
    let layer = query::comp_layers(&h.stage, &h.comp)[0].clone();
    let group = h.contents(&layer)[0].clone();
    let shape_path = h.contents(&group)[0].clone();

    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    h.time += 1.0;
    h.click(280.0, 220.0, Modifiers::NONE);
    assert_eq!(h.viewer.select.vertices.prim.as_ref(), Some(&shape_path));
    assert_eq!(h.viewer.select.vertices.indices, [2]);

    h.tools().lock().options.spline_mode = SplineMode::XSpline;
    h.tools().lock().set(Tool::Pen);
    h.move_to(h.screen(180.0, 260.0), Modifiers::NONE, Vec::new());

    assert_eq!(h.tools().lock().options.spline_mode, SplineMode::Bezier);
    let base_color = h.viewer.pen.drawing.as_ref().expect("resumed shape").color;
    assert!(has_stroke_color(
        &h.shapes,
        pen_tool::preview_color(base_color)
    ));

    let r = h.click(140.0, 220.0, Modifiers::NONE);
    assert_eq!(one(&r, "path.set_vertices")["path"], json!(shape_path));
    h.apply(&r);
    assert_eq!(h.contents(&layer).len(), 1, "no Shape 2 created");
    assert_eq!(h.bezier(&shape_path).vertices.len(), 4);

    let r = h.click(120.0, 100.0, Modifiers::NONE);
    one(&r, "path.set_vertices");
    h.apply(&r);
    assert!(h.bezier(&shape_path).closed);
    assert!(h.viewer.pen.drawing.is_none());
}

#[test]
fn pen_resumes_open_spline_masks_without_converting_mode() {
    use super::super::pen_tool;
    use bae_motion::spline::{self, SplineMode};

    for (mode, stale_mode) in [
        (SplineMode::BSpline, SplineMode::XSpline),
        (SplineMode::XSpline, SplineMode::Bezier),
    ] {
        let mut h = H::new();
        let solid = h.layer("solid");
        h.select(&[&solid]);
        h.tools().lock().set(Tool::Pen);
        h.tools().lock().options.spline_mode = mode;
        for (x, y) in [(100.0, 100.0), (260.0, 100.0), (260.0, 220.0)] {
            let r = h.click(x, y, Modifiers::NONE);
            h.apply(&r);
        }
        let mask = h.children(&solid.child("masks").unwrap())[0].clone();

        h.tools().lock().set(Tool::Selection);
        h.frame(Vec::new(), Modifiers::NONE);
        h.time += 1.0;
        h.click(260.0, 220.0, Modifiers::NONE);
        assert_eq!(h.viewer.select.vertices.prim.as_ref(), Some(&mask));
        assert_eq!(h.viewer.select.vertices.indices, [2]);

        h.tools().lock().options.spline_mode = stale_mode;
        h.tools().lock().set(Tool::Pen);
        h.move_to(h.screen(180.0, 260.0), Modifiers::NONE, Vec::new());

        assert_eq!(h.tools().lock().options.spline_mode, mode);
        assert!(
            h.viewer.pen.path_preview().is_none(),
            "no spurious conversion preview"
        );
        let base_color = h.viewer.pen.drawing.as_ref().expect("resumed spline").color;
        assert!(has_stroke_color(
            &h.shapes,
            pen_tool::preview_color(base_color)
        ));

        let r = h.click(140.0, 240.0, Modifiers::NONE);
        let p = one(&r, "spline.set_points");
        assert_eq!(p["mode"], mode.as_str());
        assert_eq!(p["control"]["points"].as_array().unwrap().len(), 4);
        h.apply(&r);
        assert_eq!(h.children(&solid.child("masks").unwrap()).len(), 1);
        assert_eq!(spline::spline_mode(&h.stage, &mask), mode);

        // Close on vertex 0.
        let r = h.click(100.0, 100.0, Modifiers::NONE);
        let p = one(&r, "spline.set_points");
        assert_eq!(p["mode"], mode.as_str());
        assert_eq!(p["control"]["closed"], true);
        h.apply(&r);
        assert_eq!(spline::spline_mode(&h.stage, &mask), mode);
        assert!(h.viewer.pen.drawing.is_none());
    }
}

#[test]
fn pen_resumes_open_paths_from_start_vertex_preserving_geometry() {
    use bae_motion::spline::{self, SplineMode};

    // Bezier mask with handles and a feather point resumed from vertex 0.
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    let r = h.click_drag((100.0, 120.0), (0.0, -40.0), Modifiers::NONE);
    h.apply(&r);
    let r = h.click_drag((240.0, 120.0), (30.0, 20.0), Modifiers::NONE);
    h.apply(&r);
    let r = h.click_drag((300.0, 240.0), (-20.0, 35.0), Modifiers::NONE);
    h.apply(&r);
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let mut orig = h.bezier(&mask);
    orig.feather.push(bae_model::FeatherPoint {
        segment: 0,
        t: 0.25,
        radius: 12.0,
        tension: 0.0,
        hold: false,
        inner: false,
        corner_angle: 0.0,
    });
    let mut params = serde_json::to_value(&orig).unwrap();
    params["path"] = json!(mask);
    h.run("path.set_vertices", params);

    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    h.click(100.0, 120.0, Modifiers::NONE);
    assert_eq!(h.viewer.select.vertices.indices, [0]);

    h.tools().lock().set(Tool::Pen);
    h.frame(Vec::new(), Modifiers::NONE);
    // Run a second idle frame to ensure `sync_open_path` keeps the reversed working copy.
    h.frame(Vec::new(), Modifiers::NONE);

    let d = h.viewer.pen.drawing.as_ref().expect("resumed from start");
    assert!(near(d.path.vertices[0], orig.vertices[2]));
    assert!(near(d.path.vertices[1], orig.vertices[1]));
    assert!(near(d.path.vertices[2], orig.vertices[0]));
    assert!(near(d.path.in_tangents[0], orig.out_tangents[2]));
    assert!(near(d.path.out_tangents[0], orig.in_tangents[2]));
    assert!(near(d.path.in_tangents[1], orig.out_tangents[1]));
    assert!(near(d.path.out_tangents[1], orig.in_tangents[1]));
    assert!(near(d.path.in_tangents[2], orig.out_tangents[0]));
    assert!(near(d.path.out_tangents[2], orig.in_tangents[0]));
    assert_eq!(d.path.feather.len(), 1);
    assert_eq!(d.path.feather[0].segment, 1);
    assert!((d.path.feather[0].t - 0.75).abs() < 1e-6);
    assert!(
        !d.path.feather[0].inner,
        "outer feather stays outer when reversing open path"
    );

    // Extending appends past the resumed start vertex (now index 2).
    let r = h.click(100.0, 260.0, Modifiers::NONE);
    one(&r, "path.set_vertices");
    h.apply(&r);
    let extended = h.bezier(&mask);
    assert_eq!(extended.vertices.len(), 4);
    assert!(near(extended.vertices[2], orig.vertices[0]));
    assert!(near(extended.vertices[3], [100.0, 260.0]));
    // Closing on the opposite endpoint (old tail, now index 0).
    let r = h.click(300.0, 240.0, Modifiers::NONE);
    one(&r, "path.set_vertices");
    h.apply(&r);
    assert!(h.bezier(&mask).closed);

    // B-Spline resumed from vertex 0 stays reversed across idle frames and extends properly.
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    h.tools().lock().options.spline_mode = SplineMode::BSpline;
    for (x, y) in [(100.0, 120.0), (240.0, 100.0), (320.0, 220.0)] {
        let r = h.click(x, y, Modifiers::NONE);
        h.apply(&r);
    }
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let orig_ctrl = spline::read_control(&h.stage, &mask, None).unwrap();

    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    h.click(100.0, 120.0, Modifiers::NONE);
    h.tools().lock().set(Tool::Pen);
    h.frame(Vec::new(), Modifiers::NONE);
    h.frame(Vec::new(), Modifiers::NONE);

    let d = h.viewer.pen.drawing.as_ref().expect("resumed spline");
    assert!(near(d.spline.points[0].pos, orig_ctrl.points[2].pos));
    assert!(near(d.spline.points[2].pos, orig_ctrl.points[0].pos));
    let r = h.click(120.0, 260.0, Modifiers::NONE);
    let p = one(&r, "spline.set_points");
    assert_eq!(p["mode"], "b_spline");
    h.apply(&r);
    let after = spline::read_control(&h.stage, &mask, None).unwrap();
    assert_eq!(after.points.len(), 4);
    assert!(near(after.points[2].pos, orig_ctrl.points[0].pos));
    assert!(near(after.points[3].pos, [120.0, 260.0]));

    let r = h.click(320.0, 220.0, Modifiers::NONE);
    one(&r, "spline.set_points");
    h.apply(&r);
    assert!(spline::read_control(&h.stage, &mask, None).unwrap().closed);
}

#[test]
fn pen_resumes_animated_open_bezier_mask_via_evaluated_fallback() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    for (x, y) in [(100.0, 100.0), (260.0, 100.0), (260.0, 220.0)] {
        let r = h.click(x, y, Modifiers::NONE);
        h.apply(&r);
    }
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    h.run(
        "attr.set_animated",
        json!({"path": mask, "attr": "path", "animated": true, "time": 0}),
    );
    let t1 = bae_model::Time::from_seconds(1.0);
    let mut at_t1 = h.bezier(&mask);
    at_t1.vertices[2] = [300.0, 240.0];
    h.run(
        "attr.set_at",
        json!({
            "path": mask,
            "attr": "path",
            "time": t1,
            "value": Value::Bezier(at_t1.clone().into()),
        }),
    );
    let info = query::comp_info(&h.stage, &h.comp).unwrap();
    h.session().lock().set_time(&info, t1);

    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    h.time += 1.0;
    h.click(300.0, 240.0, Modifiers::NONE);
    assert_eq!(h.viewer.select.vertices.indices, [2]);

    h.tools().lock().set(Tool::Pen);
    h.frame(Vec::new(), Modifiers::NONE);
    h.frame(Vec::new(), Modifiers::NONE);
    let d = h
        .viewer
        .pen
        .drawing
        .as_ref()
        .expect("animated open Bezier mask must stay open during sync_open_path");
    assert!(
        near(d.path.vertices[2], [300.0, 240.0]),
        "sync_open_path must read evaluated keyframe value, got {:?}",
        d.path.vertices[2]
    );

    let r = h.click(140.0, 220.0, Modifiers::NONE);
    assert_eq!(one(&r, "path.set_vertices")["path"], json!(mask));
    h.apply(&r);
    assert_eq!(
        h.viewer.pen.drawing.as_ref().unwrap().path.vertices.len(),
        4
    );
}

#[test]
fn pen_direct_click_on_open_endpoint_resumes_without_deleting_or_undo_step() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    for (x, y) in [(100.0, 100.0), (260.0, 100.0), (260.0, 220.0)] {
        let r = h.click(x, y, Modifiers::NONE);
        h.apply(&r);
    }
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();

    // Exit drawing via Selection (without selecting any vertex) and switch back to Pen.
    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    h.tools().lock().set(Tool::Pen);
    h.frame(Vec::new(), Modifiers::NONE);
    assert!(h.viewer.pen.drawing.is_none());

    // Direct click on the tail endpoint resumes with zero commands (no delete, no no-op undo).
    let r = h.click(260.0, 220.0, Modifiers::NONE);
    assert!(r.invocations.is_empty(), "{:?}", r.invocations);
    assert!(h.viewer.pen.drawing.is_some());
    assert_eq!(h.bezier(&mask).vertices.len(), 3);

    // Next click extends the same mask.
    let r = h.click(180.0, 260.0, Modifiers::NONE);
    assert_eq!(one(&r, "path.set_vertices")["path"], json!(mask));
    h.apply(&r);
    assert_eq!(h.bezier(&mask).vertices.len(), 4);

    // Exit again and click vertex 0 directly in Pen: resumes reversed without deleting.
    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    h.tools().lock().set(Tool::Pen);
    h.frame(Vec::new(), Modifiers::NONE);
    let r = h.click(100.0, 100.0, Modifiers::NONE);
    assert!(r.invocations.is_empty(), "{:?}", r.invocations);
    assert!(h.viewer.pen.drawing.is_some());
    assert!(near(
        h.viewer.pen.drawing.as_ref().unwrap().path.vertices[3],
        [100.0, 100.0]
    ));
    let r = h.click(80.0, 220.0, Modifiers::NONE);
    assert_eq!(one(&r, "path.set_vertices")["path"], json!(mask));
    h.apply(&r);
    assert_eq!(h.bezier(&mask).vertices.len(), 5);

    // Direct click-drag on an open endpoint adjusts handles; Esc cancels without deleting.
    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    h.tools().lock().set(Tool::Pen);
    h.frame(Vec::new(), Modifiers::NONE);
    let before = h.bezier(&mask);
    let tail = before.vertices[4];
    let p_tail = h.screen(tail[0], tail[1]);
    h.move_to(p_tail, Modifiers::NONE, Vec::new());
    h.pointer_button(p_tail, true, Modifiers::NONE);
    let dragged = h.screen(tail[0] + 40.0, tail[1] - 20.0);
    h.move_to(dragged, Modifiers::NONE, Vec::new());
    h.key(Key::Escape);
    let r = h.pointer_button(dragged, false, Modifiers::NONE);
    assert!(r.invocations.is_empty(), "Esc canceled endpoint drag");
    let d = h.viewer.pen.drawing.as_ref().expect("drawing stays open");
    assert_eq!(d.path.vertices.len(), 5);
    assert!(near(d.path.in_tangents[4], before.in_tangents[4]));
    assert!(near(d.path.out_tangents[4], before.out_tangents[4]));
}

#[test]
fn pen_keeps_delete_and_new_path_behavior_for_non_endpoints_and_closed_paths() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    for (x, y) in [(100.0, 100.0), (260.0, 100.0), (260.0, 220.0)] {
        let r = h.click(x, y, Modifiers::NONE);
        h.apply(&r);
    }
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();

    // Selecting an interior vertex in V and pressing G does NOT auto-resume.
    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    h.click(260.0, 100.0, Modifiers::NONE);
    h.tools().lock().set(Tool::Pen);
    h.frame(Vec::new(), Modifiers::NONE);
    assert!(h.viewer.pen.drawing.is_none());

    // Clicking an interior vertex of an open path in Pen still deletes it.
    let r = h.click(260.0, 100.0, Modifiers::NONE);
    assert_eq!(one(&r, "path.delete_vertex")["index"], 1);
    h.apply(&r);
    assert_eq!(h.bezier(&mask).vertices.len(), 2);

    // Explicit DeleteVertex still deletes an open path endpoint.
    h.tools().lock().set(Tool::DeleteVertex);
    let r = h.click(260.0, 220.0, Modifiers::NONE);
    assert_eq!(one(&r, "path.delete_vertex")["index"], 1);
    h.apply(&r);
    assert_eq!(h.bezier(&mask).vertices.len(), 1);

    // Closed path: clicking any vertex in Pen still deletes it.
    let mut h = H::new();
    let solid = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [200.0, 150.0], "size": [200.0, 100.0]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    let v0 = h.bezier(&mask).vertices[0];
    let r = h.click(v0[0], v0[1], Modifiers::NONE);
    assert_eq!(one(&r, "path.delete_vertex")["index"], 0);
    h.apply(&r);
    assert_eq!(h.bezier(&mask).vertices.len(), 3);
}

#[test]
fn pen_off_center_close_click_preserves_handles_and_matches_hover_preview() {
    use super::super::pen_tool;
    use bae_motion::spline::{self, SplineMode};

    // Bezier: vertex 0 has large smooth handles; closing 4 px off-center with 2.5 px jitter
    // must keep in/out tangents untouched and match hover_preview_path.
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    let r = h.click_drag((120.0, 140.0), (55.0, -45.0), Modifiers::NONE);
    h.apply(&r);
    let r = h.click(300.0, 120.0, Modifiers::NONE);
    h.apply(&r);
    let r = h.click_drag((280.0, 260.0), (-30.0, 20.0), Modifiers::NONE);
    h.apply(&r);
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let before = h.bezier(&mask);
    let view = h.viewer.last_view.unwrap();
    let p0 = h.screen(120.0, 140.0);
    let off = p0 + egui::vec2(-4.0, 0.0);
    let jitter = p0 + egui::vec2(-1.5, 0.0);
    let preview = pen_tool::hover_preview(
        h.viewer.pen.drawing.as_ref().unwrap(),
        &view,
        off,
        false,
        false,
        false,
    )
    .expect("closing preview");
    assert!(preview.closing);

    h.move_to(off, Modifiers::NONE, Vec::new());
    h.pointer_button(off, true, Modifiers::NONE);
    h.move_to(jitter, Modifiers::NONE, Vec::new());
    let r = h.pointer_button(jitter, false, Modifiers::NONE);
    one(&r, "path.set_vertices");
    h.apply(&r);

    let after = h.bezier(&mask);
    assert!(after.closed);
    assert_eq!(after.in_tangents[0], before.in_tangents[0]);
    assert_eq!(after.out_tangents[0], before.out_tangents[0]);
    assert!(near(preview.path.vertices[0], after.vertices[2]));
    assert!(near(preview.path.vertices[1], after.vertices[0]));
    assert!(near(preview.path.out_tangents[0], after.out_tangents[2]));
    assert!(near(preview.path.in_tangents[1], after.in_tangents[0]));

    // B-Spline and X-Spline: off-center close click + 2.5 px jitter keeps point 0 weight
    // identical and matches hover_preview_path.
    for mode in [SplineMode::BSpline, SplineMode::XSpline] {
        let mut h = H::new();
        let solid = h.layer("solid");
        h.select(&[&solid]);
        h.tools().lock().set(Tool::Pen);
        h.tools().lock().options.spline_mode = mode;
        for (x, y) in [(120.0, 140.0), (300.0, 120.0), (280.0, 260.0)] {
            let r = h.click(x, y, Modifiers::NONE);
            h.apply(&r);
        }
        let mask = h.children(&solid.child("masks").unwrap())[0].clone();
        let before_ctrl = spline::read_control(&h.stage, &mask, None).unwrap();
        let view = h.viewer.last_view.unwrap();
        let p0 = h.screen(120.0, 140.0);
        let off = p0 + egui::vec2(-4.0, 0.0);
        let jitter = p0 + egui::vec2(-1.5, 0.0);
        let preview = pen_tool::hover_preview(
            h.viewer.pen.drawing.as_ref().unwrap(),
            &view,
            off,
            false,
            false,
            false,
        )
        .expect("closing spline preview");
        assert!(preview.closing);

        h.move_to(off, Modifiers::NONE, Vec::new());
        h.pointer_button(off, true, Modifiers::NONE);
        h.move_to(jitter, Modifiers::NONE, Vec::new());
        let r = h.pointer_button(jitter, false, Modifiers::NONE);
        one(&r, "spline.set_points");
        h.apply(&r);

        let after_ctrl = spline::read_control(&h.stage, &mask, None).unwrap();
        assert!(after_ctrl.closed);
        assert_eq!(after_ctrl.points[0].weight, before_ctrl.points[0].weight);
        assert_eq!(h.bezier(&mask), preview.path);
    }
}

#[test]
fn pen_deliberate_bezier_close_drag_previews_closed_alt_keeps_out_and_esc_restores() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    let r = h.click_drag((120.0, 140.0), (50.0, -40.0), Modifiers::NONE);
    h.apply(&r);
    let r = h.click(300.0, 120.0, Modifiers::NONE);
    h.apply(&r);
    let r = h.click(280.0, 260.0, Modifiers::NONE);
    h.apply(&r);
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let before = h.bezier(&mask);

    // Deliberate closing drag > 4 px bends closed curve live; Esc restores open + handles.
    let p0 = h.screen(120.0, 140.0);
    h.move_to(p0, Modifiers::NONE, Vec::new());
    h.pointer_button(p0, true, Modifiers::NONE);
    let dragged = p0 + egui::vec2(30.0, 20.0);
    h.move_to(dragged, Modifiers::NONE, Vec::new());
    let d = h.viewer.pen.drawing.as_ref().expect("drawing open");
    assert!(d.path.closed, "closing drag marks Bezier path closed live");
    assert_ne!(d.path.out_tangents[0], before.out_tangents[0]);

    h.key(Key::Escape);
    let r = h.pointer_button(dragged, false, Modifiers::NONE);
    assert!(r.invocations.is_empty(), "Esc canceled closing drag");
    let d = h.viewer.pen.drawing.as_ref().expect("drawing stays open");
    assert!(!d.path.closed);
    assert_eq!(d.path.in_tangents[0], before.in_tangents[0]);
    assert_eq!(d.path.out_tangents[0], before.out_tangents[0]);

    // Alt-closing drag adjusts only in_tangents[0] while preserving out_tangents[0].
    h.move_to(p0, Modifiers::ALT, Vec::new());
    h.pointer_button(p0, true, Modifiers::ALT);
    h.move_to(dragged, Modifiers::ALT, Vec::new());
    let r = h.pointer_button(dragged, false, Modifiers::ALT);
    one(&r, "path.set_vertices");
    h.apply(&r);
    let after = h.bezier(&mask);
    assert!(after.closed);
    assert_eq!(after.out_tangents[0], before.out_tangents[0]);
    assert_ne!(after.in_tangents[0], before.in_tangents[0]);
}

#[test]
fn selection_cmd_alt_does_not_auto_resume_selected_open_endpoint() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    for (x, y) in [(100.0, 100.0), (260.0, 100.0), (260.0, 220.0)] {
        let r = h.click(x, y, Modifiers::NONE);
        h.apply(&r);
    }
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();

    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    h.time += 1.0;
    h.click(260.0, 220.0, Modifiers::NONE);
    assert_eq!(h.viewer.select.vertices.prim.as_ref(), Some(&mask));
    assert_eq!(h.viewer.select.vertices.indices, [2]);

    // Cmd+Alt on a segment still runs AddVertex without resuming or clearing selection.
    let both = Modifiers::COMMAND | Modifiers::ALT;
    let r = h.click(180.0, 100.0, both);
    assert_eq!(one(&r, "path.insert_vertex")["segment"], 0);
    assert!(h.viewer.pen.drawing.is_none());
    assert_eq!(h.viewer.select.vertices.prim.as_ref(), Some(&mask));
    assert_eq!(h.viewer.select.vertices.indices, [2]);

    // Cmd+Alt-drag on vertex 0 still runs ConvertVertex without resuming or clearing selection.
    let r = h.click_drag((100.0, 100.0), (20.0, -25.0), both);
    one(&r, "path.set_vertices");
    assert!(h.viewer.pen.drawing.is_none());
    assert_eq!(h.viewer.select.vertices.prim.as_ref(), Some(&mask));
    assert_eq!(h.viewer.select.vertices.indices, [2]);

    // Whole-mask selection with stale single endpoint index does not auto-resume on G.
    h.viewer.select.vertices.masks = vec![mask.clone()];
    h.tools().lock().set(Tool::Pen);
    h.frame(Vec::new(), Modifiers::NONE);
    assert!(h.viewer.pen.drawing.is_none());
}

#[test]
fn pen_start_resume_spline_switch_to_bezier_keeps_reversed_path() {
    use bae_motion::spline::SplineMode;

    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    h.tools().lock().options.spline_mode = SplineMode::BSpline;
    for (x, y) in [(100.0, 120.0), (240.0, 100.0), (320.0, 220.0)] {
        let r = h.click(x, y, Modifiers::NONE);
        h.apply(&r);
    }
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();

    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    h.click(100.0, 120.0, Modifiers::NONE);
    h.tools().lock().set(Tool::Pen);
    h.frame(Vec::new(), Modifiers::NONE);

    // Switch toolbar mode to Bezier before committing, then run idle frames.
    h.tools().lock().options.spline_mode = SplineMode::Bezier;
    h.frame(Vec::new(), Modifiers::NONE);
    h.frame(Vec::new(), Modifiers::NONE);

    let d = h.viewer.pen.drawing.as_ref().expect("stays resumed");
    assert!(
        near(d.path.vertices[0], [320.0, 220.0]),
        "reversed start vertex must stay tail after mode switch"
    );
    assert!(near(*d.path.vertices.last().unwrap(), [100.0, 120.0]));

    // Next click extends from old vertex 0 and clears spline mode.
    let r = h.click(100.0, 260.0, Modifiers::NONE);
    assert_eq!(r.invocations.len(), 2, "{:?}", r.invocations);
    assert_eq!(r.invocations[0].id, "spline.set_points");
    assert_eq!(r.invocations[0].params["mode"], "bezier");
    assert_eq!(r.invocations[1].id, "path.set_vertices");
    h.apply(&r);
    let after = h.bezier(&mask);
    assert!(near(
        after.vertices[after.vertices.len() - 2],
        [100.0, 120.0]
    ));
    assert!(near(*after.vertices.last().unwrap(), [100.0, 260.0]));
}

#[test]
fn pen_alt_close_after_start_resume_and_alt_convert_other_path() {
    let mut h = H::new();
    let solid = h.layer("solid");
    // Second mask to verify Alt-hovering vertex 0 of a DIFFERENT path still converts.
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [520.0, 200.0], "size": [100.0, 80.0]}),
    );
    let other_mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let other_v0 = h.bezier(&other_mask).vertices[0];

    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    let r = h.click_drag((100.0, 120.0), (20.0, -30.0), Modifiers::NONE);
    h.apply(&r);
    let r = h.click(240.0, 100.0, Modifiers::NONE);
    h.apply(&r);
    let r = h.click_drag((300.0, 240.0), (40.0, -20.0), Modifiers::NONE);
    h.apply(&r);
    let mask = h.children(&solid.child("masks").unwrap())[1].clone();
    let orig = h.bezier(&mask);

    // Resume from vertex 0 so old tail (300, 240) becomes closing vertex (index 0 in `d`).
    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    h.click(100.0, 120.0, Modifiers::NONE);
    h.tools().lock().set(Tool::Pen);
    h.frame(Vec::new(), Modifiers::NONE);

    // Alt-hovering vertex 0 of the OTHER mask still runs ConvertVertex (drag pulls out handles).
    let r = h.click_drag((other_v0[0], other_v0[1]), (25.0, 0.0), Modifiers::ALT);
    assert_eq!(one(&r, "path.set_vertices")["path"], json!(other_mask));
    h.apply(&r);
    assert!(!bae_motion::path::is_corner(&h.bezier(&other_mask), 0));
    assert!(h.viewer.pen.drawing.is_some());

    // Alt-close drag on the opposite endpoint (old tail, now index 0 in `d`) closes it
    // while keeping its reversed `out_tangents[0]` (= `orig.in_tangents[2]`).
    let close_pt = h.screen(300.0, 240.0);
    h.move_to(close_pt, Modifiers::ALT, Vec::new());
    h.pointer_button(close_pt, true, Modifiers::ALT);
    let dragged = close_pt + egui::vec2(25.0, 35.0);
    h.move_to(dragged, Modifiers::ALT, Vec::new());
    let r = h.pointer_button(dragged, false, Modifiers::ALT);
    assert_eq!(one(&r, "path.set_vertices")["path"], json!(mask));
    h.apply(&r);

    let closed = h.bezier(&mask);
    assert!(closed.closed);
    assert!(near(closed.out_tangents[0], orig.in_tangents[2]));
    assert!(!near(closed.in_tangents[0], orig.out_tangents[2]));
}

#[test]
fn pen_space_does_not_move_closing_or_resuming_vertices() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    for (x, y) in [(100.0, 100.0), (260.0, 100.0), (260.0, 220.0)] {
        let r = h.click(x, y, Modifiers::NONE);
        h.apply(&r);
    }
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();

    let key_ev = |pressed| Event::Key {
        key: Key::Space,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };

    // Space during closing drag + Esc leaves vertex 0 at its original position.
    let p0 = h.screen(100.0, 100.0);
    h.move_to(p0, Modifiers::NONE, Vec::new());
    h.pointer_button(p0, true, Modifiers::NONE);
    h.move_to(
        p0 + egui::vec2(30.0, 20.0),
        Modifiers::NONE,
        vec![key_ev(true)],
    );
    h.move_to(p0 + egui::vec2(45.0, 35.0), Modifiers::NONE, Vec::new());
    h.key(Key::Escape);
    let r = h.pointer_button(p0 + egui::vec2(45.0, 35.0), false, Modifiers::NONE);
    assert!(r.invocations.is_empty());
    assert!(near(
        h.viewer.pen.drawing.as_ref().unwrap().path.vertices[0],
        [100.0, 100.0]
    ));
    h.move_to(p0, Modifiers::NONE, vec![key_ev(false)]);

    // Space during direct resume press on vertex 0 (with resumed_from) + release skips commit
    // and leaves vertex 0 unmoved.
    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    h.tools().lock().set(Tool::Pen);
    h.frame(Vec::new(), Modifiers::NONE);
    h.move_to(p0, Modifiers::NONE, Vec::new());
    h.pointer_button(p0, true, Modifiers::NONE);
    h.move_to(
        p0 + egui::vec2(25.0, 25.0),
        Modifiers::NONE,
        vec![key_ev(true)],
    );
    let r = h.pointer_button(p0 + egui::vec2(25.0, 25.0), false, Modifiers::NONE);
    assert!(r.invocations.is_empty());
    let d = h.viewer.pen.drawing.as_ref().expect("resumed stays open");
    assert!(near(*d.path.vertices.last().unwrap(), [100.0, 100.0]));
    assert!(near(h.bezier(&mask).vertices[0], [100.0, 100.0]));
    h.move_to(p0, Modifiers::NONE, vec![key_ev(false)]);
}

#[test]
fn pen_rotobezier_attr_resume_and_off_center_close_match_hover_preview() {
    use super::super::pen_tool;

    let mut h = H::new();
    let solid = h.layer("solid");
    h.select(&[&solid]);
    h.tools().lock().set(Tool::Pen);
    h.tools().lock().options.roto_bezier = true;
    for (x, y) in [(100.0, 140.0), (220.0, 80.0), (320.0, 160.0)] {
        let r = h.click(x, y, Modifiers::NONE);
        h.apply(&r);
    }
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    // Mark `roto_bezier = true` on the prim (as Layer > Mask and Shape Path > RotoBezier does)
    // while keeping the toolbar checkbox OFF.
    h.run(
        "attr.set",
        json!({"path": mask, "attr": bae_motion::path::ROTO_BEZIER_ATTR, "value": Value::Bool(true)}),
    );
    assert!(bae_motion::path::is_roto_bezier(&h.stage, &mask));

    h.tools().lock().options.roto_bezier = false;
    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    h.time += 1.0;
    h.click(320.0, 160.0, Modifiers::NONE);
    h.tools().lock().set(Tool::Pen);
    h.move_to(h.screen(360.0, 260.0), Modifiers::NONE, Vec::new());
    let d = h.viewer.pen.drawing.as_ref().expect("resumed roto tail");
    let preview_col = pen_tool::preview_color(d.color);
    let tail_curved = flat_shapes(&h.shapes).into_iter().any(|s| match s {
        egui::Shape::Path(p) => {
            p.stroke.color == egui::epaint::ColorMode::Solid(preview_col) && p.points.len() > 2
        }
        _ => false,
    });
    assert!(
        tail_curved,
        "prim roto_bezier=true tail resume must preview curved segments when toolbar checkbox is off"
    );

    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    h.time += 1.0;
    h.click(100.0, 140.0, Modifiers::NONE);
    h.tools().lock().set(Tool::Pen);
    h.move_to(h.screen(180.0, 280.0), Modifiers::NONE, Vec::new());

    // Start-endpoint resume previews curved RotoBezier segments (not straight lines).
    let d = h.viewer.pen.drawing.as_ref().expect("resumed roto");
    let preview_col = pen_tool::preview_color(d.color);
    let curved = flat_shapes(&h.shapes).into_iter().any(|s| match s {
        egui::Shape::Path(p) => {
            p.stroke.color == egui::epaint::ColorMode::Solid(preview_col) && p.points.len() > 2
        }
        _ => false,
    });
    assert!(
        curved,
        "prim roto_bezier=true must preview curved segments even when toolbar checkbox is off"
    );

    // Extend from resumed start vertex, then off-center close matches hover_preview_path.
    let r = h.click(180.0, 280.0, Modifiers::NONE);
    h.apply(&r);
    let view = h.viewer.last_view.unwrap();
    let close_pos = h.screen(320.0, 160.0) + egui::vec2(-4.0, 0.0);
    let jitter = h.screen(320.0, 160.0) + egui::vec2(-1.5, 0.0);
    let preview = pen_tool::hover_preview(
        h.viewer.pen.drawing.as_ref().unwrap(),
        &view,
        close_pos,
        false,
        false,
        true,
    )
    .expect("closing roto preview");
    assert!(preview.closing);
    h.move_to(close_pos, Modifiers::NONE, Vec::new());
    h.pointer_button(close_pos, true, Modifiers::NONE);
    h.move_to(jitter, Modifiers::NONE, Vec::new());
    let r = h.pointer_button(jitter, false, Modifiers::NONE);
    one(&r, "path.set_vertices");
    h.apply(&r);
    let closed = h.bezier(&mask);
    assert!(closed.closed);
    assert_eq!(closed.vertices, preview.path.vertices);
    for (a, b) in closed.in_tangents.iter().zip(&preview.path.in_tangents) {
        assert!(near(*a, *b), "in tangent mismatch: {a:?} vs {b:?}");
    }
    for (a, b) in closed.out_tangents.iter().zip(&preview.path.out_tangents) {
        assert!(near(*a, *b), "out tangent mismatch: {a:?} vs {b:?}");
    }
}
