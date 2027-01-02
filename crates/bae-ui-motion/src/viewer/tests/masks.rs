//! Masks: the Mask Feather tool.

use super::*;

#[test]
fn mask_feather_tool_adds_drags_and_deletes_feather_points() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [200.0, 150.0], "size": [200.0, 100.0]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    h.select(&[&solid]);
    h.tools().lock().set(Tool::MaskFeather);
    let points = |h: &H| h.bezier(&mask).feather;
    // Press on the top edge (segment 3 → 0) and drag 20 px out.
    let r = h.click_drag((200.0, 100.0), (0.0, -20.0), Modifiers::NONE);
    h.apply(&r);
    let p = points(&h);
    assert_eq!(p.len(), 1, "{p:?}");
    assert_eq!(p[0].segment, 3);
    assert!(
        (p[0].t - 0.5).abs() < 0.05 && (p[0].radius - 20.0).abs() < 1.0 && !p[0].inner,
        "{p:?}"
    );
    // Drag the point 10 px further.
    let r = h.click_drag((200.0, 80.0), (0.0, -10.0), Modifiers::NONE);
    h.apply(&r);
    assert!(
        (points(&h)[0].radius - 30.0).abs() < 1.0,
        "{:?}",
        points(&h)
    );
    // Alt+click deletes it; undo brings it back.
    let r = h.click(200.0, 70.0, Modifiers::ALT);
    h.apply(&r);
    assert!(points(&h).is_empty());
    h.stage.undo(&h.author).unwrap();
    assert_eq!(points(&h).len(), 1);
}

/// Layer ▸ Mask and Shape Path on the selected mask: Set First Vertex on the
/// selected vertex, RotoBezier on and off, Closed (greyed while closed).
#[test]
fn mask_and_shape_path_menu_edits_the_selected_mask() {
    let mut h = H::new();
    let a = h.solid([200.0, 100.0], [320.0, 180.0]);
    h.run(
        "mask.create",
        json!({"layer": a, "kind": "rect", "position": [100.0, 50.0], "size": [100.0, 50.0]}),
    );
    let mask = h.children(&a.child("masks").unwrap())[0].clone();
    h.select(&[&a]);
    h.tools().lock().set(Tool::Selection);
    let before = h.bezier(&mask);
    // The layer's top-left corner is at comp (220, 130).
    let v = before.vertices[2];
    h.click(v[0] + 220.0, v[1] + 130.0, Modifiers::NONE);
    assert_eq!(h.viewer.select.vertices.indices, [2]);
    let r = tool_action(&h, crate::path_menu::SET_FIRST_VERTEX, json!({}));
    h.apply(&r);
    let after = h.bezier(&mask);
    assert_eq!(after.vertices[0], before.vertices[2]);
    assert_eq!(after.vertices[2], before.vertices[0]);
    h.frame(Vec::new(), Modifiers::NONE);
    assert_eq!(h.viewer.select.vertices.indices, [0], "still that vertex");
    // RotoBezier: the tangents follow the vertices; off again, they stay.
    let r = tool_action(&h, crate::path_menu::ROTOBEZIER, json!({}));
    h.apply(&r);
    assert!(bae_motion::path::is_roto_bezier(&h.stage, &mask));
    let smooth = h.bezier(&mask);
    assert!(smooth.out_tangents.iter().all(|t| *t != [0.0, 0.0]));
    let r = tool_action(&h, crate::path_menu::ROTOBEZIER, json!({}));
    h.apply(&r);
    assert!(!bae_motion::path::is_roto_bezier(&h.stage, &mask));
    assert_eq!(h.bezier(&mask), smooth);
    // Closed does nothing to a closed mask; an open one closes.
    let r = tool_action(&h, crate::path_menu::CLOSED, json!({}));
    assert!(r.invocations.is_empty());
    let mut open = h.bezier(&mask);
    open.closed = false;
    let mut params = serde_json::to_value(&open).unwrap();
    params["path"] = json!(mask);
    h.run("path.set_vertices", params);
    let r = tool_action(&h, crate::path_menu::CLOSED, json!({}));
    h.apply(&r);
    assert!(h.bezier(&mask).closed);
}

#[test]
fn gaps_alt_delete_targets_mask_points_then_whole_masks_only() {
    let mut h = H::new();
    let layer = h.solid([200.0, 100.0], [320.0, 180.0]);
    h.run(
        "mask.create",
        json!({"layer":layer, "kind":"rect", "position":[100.0,50.0], "size":[100.0,50.0]}),
    );
    let mask = h.children(&layer.child("masks").unwrap())[0].clone();
    h.select(&[&layer]);
    h.tools().lock().set(Tool::Selection);
    let v = h.bezier(&mask).vertices[2];
    h.click(v[0] + 220.0, v[1] + 130.0, Modifiers::NONE);
    assert_eq!(h.viewer.select.vertices.indices, [2]);
    let clear = "motion.layer.delete_mask_or_vertices";
    let keys = crate::actions::bindings();
    for panel in ["composition", "layer"] {
        for chord in ["Alt+Backspace", "Alt+Delete"] {
            let chord = bae_ui::Chord::parse(chord).unwrap();
            assert!(keys.bindings.iter().any(|b| b.action == clear
                && b.when.as_deref() == Some(panel)
                && b.chord == chord));
        }
    }
    let r = h.action_with(clear, json!({}));
    h.apply(&r);
    assert_eq!(h.bezier(&mask).vertices.len(), 3);
    h.stage.undo(&h.author).unwrap();
    assert_eq!(h.bezier(&mask).vertices.len(), 4);
    h.session().lock().selected_groups = vec![crate::session::group_id(&mask).unwrap()];
    let r = h.action_with(clear, json!({}));
    h.apply(&r);
    assert!(!h.stage.has_prim(&mask));
    assert!(h.stage.has_prim(&layer));
    h.stage.undo(&h.author).unwrap();
    assert!(h.stage.has_prim(&mask));
    h.session().lock().deselect_all();
    h.select(&[&layer]);
    assert!(h.action_with(clear, json!({})).invocations.is_empty());
}

#[test]
fn feather_tension_drag_preserves_radius_and_opens_point_menu() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer":solid,"kind":"rect","position":[200.,150.],"size":[200.,100.]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    h.select(&[&solid]);
    h.tools().lock().set(Tool::MaskFeather);
    let r = h.click_drag((200., 100.), (0., -20.), Modifiers::NONE);
    h.apply(&r);
    let initial = h.bezier(&mask);
    let r = h.click_drag((200., 80.), (-30., 20.), Modifiers::ALT);
    assert_eq!(r.invocations.len(), 1);
    h.apply(&r);
    let point = h.bezier(&mask).feather[0];
    assert!((point.tension - 0.36447).abs() < 0.01, "{point:?}");
    assert_eq!(point.radius, initial.feather[0].radius);
    assert_eq!(point.t, initial.feather[0].t);
    h.stage.undo(&h.author).unwrap();
    assert_eq!(initial, h.bezier(&mask));
    h.right_click(200., 80.);
    assert!(h.labeled("Edit Radius...").is_some());
    h.choose("Edit Tension...");
    h.frame(Vec::new(), Modifiers::NONE);
    assert!(h.labeled("Feather Tension").is_some());
}

#[test]
fn feather_hold_and_angle_target_only_the_right_clicked_point() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer":solid,"kind":"rect","position":[200.,150.],"size":[200.,100.]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    h.select(&[&solid]);
    h.tools().lock().set(Tool::MaskFeather);
    let r = h.click_drag((200., 100.), (0., -20.), Modifiers::NONE);
    h.apply(&r);
    h.right_click(200., 80.);
    assert!(h.labeled("Edit Corner Angle...").is_some());
    let r = h.choose("Hold");
    h.apply(&r);
    assert!(h.bezier(&mask).feather[0].hold);
    h.stage.undo(&h.author).unwrap();
    assert!(!h.bezier(&mask).feather[0].hold);
    let r = h.click_drag((300., 100.), (-25., 25.), Modifiers::NONE);
    h.apply(&r);
    let p = h.bezier(&mask).feather[1];
    assert!(p.inner && (p.corner_angle - 0.5).abs() < 0.01, "{p:?}");
    assert!((p.radius - 25. * 2_f64.sqrt()).abs() < 0.5);
    h.right_click(275., 125.);
    assert!(h.labeled("Hold").is_some());
}

/// GetAsyncKeyState may report up before the window receives its button-up.
/// A genuinely lost release or a change of focus must still cancel the edit.
#[test]
fn feedback019_mask_release_can_follow_the_physical_sample() {
    use bae_ui::dock::{ScreenPointer, gesture};
    for (release, blur) in [(true, false), (false, false), (true, true)] {
        let mut h = H::new();
        let layer = h.solid([200., 100.], [320., 180.]);
        h.run(
            "mask.create",
            json!({"layer":layer, "kind":"rect", "position":[100.,50.], "size":[100.,50.]}),
        );
        let mask = h.children(&layer.child("masks").unwrap())[0].clone();
        let before = h.bezier(&mask).vertices[2];
        let (x, y) = (before[0] + 220., before[1] + 130.);
        let to = (x + 25., y + 15.);
        h.select(&[&layer]);
        h.tools().lock().set(Tool::Selection);
        let m = Modifiers::NONE;
        h.click(x, y, m);
        h.drag_to((x, y), to, m);
        assert!(h.viewer.select.path_dragging());
        let up = Some(ScreenPointer {
            pos: h.screen(to.0, to.1),
            down: false,
        });
        assert!(gesture::sample(&h.ctx, up, true));
        let events = if blur {
            vec![Event::WindowFocused(false)]
        } else {
            Vec::new()
        };
        assert!(h.frame(events, m).invocations.is_empty());
        assert!(!gesture::sample(&h.ctx, up, false));
        if !release {
            assert!(h.frame(Vec::new(), m).invocations.is_empty());
        }
        let r = h.release(to, m);
        if release && !blur {
            assert_eq!(r.invocations.len(), 1);
            h.apply(&r);
            let after = h.bezier(&mask).vertices[2];
            assert!((after[0] - before[0] - 25.).abs() < 1e-5);
            assert!((after[1] - before[1] - 15.).abs() < 1e-5);
        } else {
            assert!(r.invocations.is_empty());
            assert_eq!(h.bezier(&mask).vertices[2], before);
        }
    }
}

fn collect_paths<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::epaint::PathShape>) {
    match shape {
        egui::Shape::Path(p) => out.push(p),
        egui::Shape::Vec(v) => {
            for s in v {
                collect_paths(s, out);
            }
        }
        _ => {}
    }
}

fn assert_no_sharp_corners(ps: &egui::epaint::PathShape, label: &str) {
    let n = ps.points.len();
    if n < 3 {
        assert!(!ps.closed, "{label}: closed polyline with < 3 points");
        return;
    }
    let indices = if ps.closed { 0..n } else { 1..n - 1 };
    for k in indices {
        let [a, b, c] = [k + n - 1, k, k + 1].map(|i| ps.points[i % n]);
        let dot = (b - a).dot(c - b);
        assert!(
            dot >= 0.0,
            "{label}: sharp corner at {k} (closed={}): a={a:?} b={b:?} c={c:?} dot={dot}",
            ps.closed
        );
    }
}

#[test]
fn xspline_feather_tool_emits_no_sharp_miter_corners_or_junction_hairpins() {
    let mut h = H::new();
    let solid = h.solid([640.0, 360.0], [320.0, 180.0]);
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [320.0, 180.0], "size": [100.0, 100.0]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();

    let ctrl = bae_motion::spline::SplineControl {
        closed: true,
        points: vec![
            bae_motion::spline::SplinePoint::new([120.0, 80.0], 0.6),
            bae_motion::spline::SplinePoint::new([420.0, 80.0], 0.5),
            bae_motion::spline::SplinePoint::new([420.0, 180.0], 0.7),
            bae_motion::spline::SplinePoint::new([250.0, 180.0], 0.5),
            bae_motion::spline::SplinePoint::new([250.0, 300.0], 0.6),
            bae_motion::spline::SplinePoint::new([120.0, 300.0], 0.5),
        ],
        snapshot: None,
    };
    h.run(
        "spline.set_points",
        json!({"path": mask, "mode": "x_spline", "control": ctrl}),
    );

    let mut baked = h.bezier(&mask);
    let segs = bae_motion::path::segment_count(&baked);
    assert!(segs > ctrl.points.len());
    baked.feather = vec![
        bae_model::FeatherPoint {
            segment: 1,
            t: 0.5,
            radius: 35.0,
            inner: false,
            ..Default::default()
        },
        bae_model::FeatherPoint {
            segment: segs as u32 / 3,
            t: 0.4,
            radius: 45.0,
            inner: true,
            ..Default::default()
        },
        bae_model::FeatherPoint {
            segment: (2 * segs / 3) as u32,
            t: 0.6,
            radius: 50.0,
            inner: false,
            ..Default::default()
        },
        bae_model::FeatherPoint {
            segment: (segs - 1) as u32,
            t: 0.3,
            radius: 30.0,
            inner: true,
            ..Default::default()
        },
    ];
    let mut params = serde_json::to_value(&baked).unwrap();
    params["path"] = json!(mask);
    h.run("path.set_vertices", params);

    // Offset contours should not contain sub-pixel 180-degree hairpin Z-folds.
    let offsets = bae_render::mask::feather_offsets(&baked, &[0.0, 1.0]);
    assert_eq!(offsets.len(), 2);
    for (ci, line) in offsets.iter().enumerate() {
        let mut pts: Vec<[f64; 2]> = Vec::new();
        for q in line {
            let p = [q.x, q.y];
            if pts
                .last()
                .is_none_or(|prev| (p[0] - prev[0]).hypot(p[1] - prev[1]) > 1e-6)
            {
                pts.push(p);
            }
        }
        if pts.len() > 1 {
            let first = pts[0];
            let last = *pts.last().unwrap();
            if (last[0] - first[0]).hypot(last[1] - first[1]) <= 1e-6 {
                pts.pop();
            }
        }
        let n = pts.len();
        assert!(n >= 3, "contour {ci} too short: {n}");
        for k in 0..n {
            let a = pts[(k + n - 1) % n];
            let b = pts[k];
            let c = pts[(k + 1) % n];
            let v1 = [b[0] - a[0], b[1] - a[1]];
            let v2 = [c[0] - b[0], c[1] - b[1]];
            let l1 = v1[0].hypot(v1[1]);
            let l2 = v2[0].hypot(v2[1]);
            if l1 < 1.0 && l2 < 1.0 {
                let cos = (v1[0] * v2[0] + v1[1] * v2[1]) / (l1 * l2);
                assert!(
                    cos > -0.95,
                    "contour {ci} sub-pixel hairpin at {k}: l1={l1} l2={l2} cos={cos}"
                );
            }
        }
    }

    // Rendered Mask Feather outlines must contain zero unsplit sharp corners.
    h.select(&[&solid]);
    h.tools().lock().set(Tool::MaskFeather);
    h.frame(Vec::new(), Modifiers::NONE);
    let feather_color = crate::viewer::overlay::mask_color(&h.stage, &mask).gamma_multiply(0.6);
    let mut emitted = 0usize;
    let mut paths = Vec::new();
    for cs in &h.shapes {
        paths.clear();
        collect_paths(&cs.shape, &mut paths);
        for ps in &paths {
            if ps.stroke.color == egui::epaint::ColorMode::Solid(feather_color)
                && ps.stroke.width > 0.0
            {
                emitted += 1;
                assert_no_sharp_corners(ps, "feather_tool outline");
            }
        }
    }
    assert!(
        emitted >= 2,
        "expected feather outline shapes, got {emitted}"
    );
}

#[test]
fn stroke_polyline_splits_duplicates_hairpins_two_point_loops_and_sharp_polygons() {
    let stroke = egui::Stroke::new(1.0, egui::Color32::WHITE);
    let check = |shapes: Vec<egui::Shape>, label: &str| {
        let mut paths = Vec::new();
        for s in &shapes {
            paths.clear();
            collect_paths(s, &mut paths);
            for ps in &paths {
                assert_no_sharp_corners(ps, label);
            }
        }
    };

    // Empty and single-point polylines emit nothing.
    assert!(crate::viewer::overlay::stroke_polyline(vec![], true, stroke).is_empty());
    assert!(crate::viewer::overlay::stroke_polyline(vec![pos2(1.0, 2.0)], true, stroke).is_empty());

    // Duplicate consecutive points and trailing wrap duplicate collapse to a 2-point open line.
    let two_pt = crate::viewer::overlay::stroke_polyline(
        vec![
            pos2(10.0, 10.0),
            pos2(10.0, 10.0),
            pos2(50.0, 10.0),
            pos2(50.0, 10.0),
            pos2(10.0, 10.0),
        ],
        true,
        stroke,
    );
    assert_eq!(two_pt.len(), 1);
    check(two_pt, "2-point closed loop");

    // 180-degree hairpin reversal (open and closed).
    let open_hairpin = crate::viewer::overlay::stroke_polyline(
        vec![pos2(0.0, 0.0), pos2(100.0, 0.0), pos2(0.0, 0.0)],
        false,
        stroke,
    );
    assert_eq!(open_hairpin.len(), 2);
    check(open_hairpin, "open hairpin");

    let closed_hairpin = crate::viewer::overlay::stroke_polyline(
        vec![
            pos2(0.0, 0.0),
            pos2(100.0, 0.0),
            pos2(20.0, 0.0),
            pos2(0.0, 50.0),
        ],
        true,
        stroke,
    );
    assert!(closed_hairpin.len() >= 2);
    check(closed_hairpin, "closed hairpin");

    // All-sharp polygon (acute triangle) splits into 3 separate open segments.
    let acute_tri = crate::viewer::overlay::stroke_polyline(
        vec![pos2(0.0, 0.0), pos2(100.0, 0.0), pos2(50.0, 200.0)],
        true,
        stroke,
    );
    assert_eq!(acute_tri.len(), 3);
    check(acute_tri, "acute triangle");

    // Non-finite points (leading, interior, trailing) are always skipped.
    let with_non_finite = crate::viewer::overlay::stroke_polyline(
        vec![
            pos2(f32::NAN, 0.0),
            pos2(10.0, 10.0),
            pos2(f32::INFINITY, 20.0),
            pos2(40.0, 10.0),
            pos2(80.0, 10.0),
            pos2(10.0, f32::NEG_INFINITY),
        ],
        false,
        stroke,
    );
    assert_eq!(with_non_finite.len(), 1);
    let mut paths = Vec::new();
    for s in &with_non_finite {
        collect_paths(s, &mut paths);
    }
    assert_eq!(paths.len(), 1);
    assert!(
        paths[0]
            .points
            .iter()
            .all(|p| p.x.is_finite() && p.y.is_finite())
    );
    assert_eq!(paths[0].points.len(), 3);
    assert!(
        crate::viewer::overlay::stroke_polyline(
            vec![pos2(f32::NAN, f32::NAN), pos2(f32::INFINITY, 0.0)],
            true,
            stroke,
        )
        .is_empty()
    );
}

fn collect_feather_outlines(h: &H, mask: &PrimPath) -> Vec<egui::epaint::PathShape> {
    let feather_color = crate::viewer::overlay::mask_color(&h.stage, mask).gamma_multiply(0.6);
    let mut out = Vec::new();
    let mut paths = Vec::new();
    for cs in &h.shapes {
        paths.clear();
        collect_paths(&cs.shape, &mut paths);
        for ps in &paths {
            if ps.stroke.color == egui::epaint::ColorMode::Solid(feather_color)
                && ps.stroke.width > 0.0
            {
                out.push((*ps).clone());
            }
        }
    }
    out
}

fn find_accent_dot(shapes: &[egui::epaint::ClippedShape]) -> Option<Pos2> {
    fn search(shape: &egui::Shape) -> Option<Pos2> {
        match shape {
            egui::Shape::Circle(c)
                if c.fill == bae_ui::theme::color::ACCENT && (c.radius - 3.5).abs() < 0.01 =>
            {
                Some(c.center)
            }
            egui::Shape::Vec(v) => v.iter().find_map(search),
            _ => None,
        }
    }
    shapes.iter().find_map(|cs| search(&cs.shape))
}

fn screen_bbox(polylines: &[egui::epaint::PathShape]) -> Option<Rect> {
    let mut rect: Option<Rect> = None;
    for ps in polylines {
        for &p in &ps.points {
            rect = Some(match rect {
                Some(r) => r.union(Rect::from_min_max(p, p)),
                None => Rect::from_min_max(p, p),
            });
        }
    }
    rect
}

fn max_edge_len(ps: &egui::epaint::PathShape) -> f32 {
    let n = ps.points.len();
    if n < 2 {
        return 0.0;
    }
    let count = if ps.closed { n } else { n - 1 };
    (0..count)
        .map(|i| ps.points[i].distance(ps.points[(i + 1) % n]))
        .fold(0.0_f32, f32::max)
}

fn assert_frame_clean(h: &H, mask: &PrimPath, label: &str, max_allowed_edge: f32) -> Rect {
    let outlines = collect_feather_outlines(h, mask);
    assert!(!outlines.is_empty(), "{label}: expected feather outlines");
    for (i, ps) in outlines.iter().enumerate() {
        for &p in &ps.points {
            assert!(
                p.x.is_finite() && p.y.is_finite(),
                "{label} [{i}]: non-finite point {p:?}"
            );
        }
        assert_no_sharp_corners(ps, &format!("{label} [{i}]"));
        let edge = max_edge_len(ps);
        assert!(
            edge <= max_allowed_edge,
            "{label} [{i}]: unexpectedly long straight chord {edge:.2} > {max_allowed_edge:.2}"
        );
    }
    screen_bbox(&outlines).unwrap()
}

fn inner_contour_bbox(
    path: &bae_model::BezierPath,
    to_screen_layer: &impl Fn([f64; 2]) -> Pos2,
) -> Option<Rect> {
    let mut rect: Option<Rect> = None;
    for line in bae_render::mask::feather_offsets(path, &[0.0]) {
        for q in line {
            let p = to_screen_layer([q.x, q.y]);
            rect = Some(match rect {
                Some(r) => r.union(Rect::from_min_max(p, p)),
                None => Rect::from_min_max(p, p),
            });
        }
    }
    rect
}

fn run_spline_feather_press_drag_scenario(
    mode: bae_motion::spline::SplineMode,
    with_existing_inner: bool,
) {
    let label = format!("{mode:?} (existing_inner={with_existing_inner})");
    let mut h = H::new();
    let solid = h.solid([900.0, 700.0], [320.0, 180.0]);
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [320.0, 180.0], "size": [100.0, 100.0]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();

    let weight = mode.default_weight();
    let ctrl = bae_motion::spline::SplineControl {
        closed: true,
        points: vec![
            bae_motion::spline::SplinePoint::new([500.0, 120.0], weight),
            bae_motion::spline::SplinePoint::new([680.0, 500.0], weight),
            bae_motion::spline::SplinePoint::new([280.0, 520.0], weight),
            bae_motion::spline::SplinePoint::new([340.0, 340.0], weight),
        ],
        snapshot: None,
    };
    h.run(
        "spline.set_points",
        json!({"path": mask, "mode": mode, "control": ctrl}),
    );

    let mut baked = h.bezier(&mask);
    let seg_count = bae_motion::path::segment_count(&baked);
    // Three outer feather points around ~9:30, 12:00, and 4:00.
    let mut feather = vec![
        bae_model::FeatherPoint {
            segment: 0,
            t: 0.5,
            radius: 110.0,
            inner: false,
            ..Default::default()
        },
        bae_model::FeatherPoint {
            segment: (seg_count / 3) as u32,
            t: 0.5,
            radius: 130.0,
            inner: false,
            ..Default::default()
        },
        bae_model::FeatherPoint {
            segment: (3 * seg_count / 4) as u32,
            t: 0.2,
            radius: 120.0,
            inner: false,
            ..Default::default()
        },
    ];
    if with_existing_inner {
        let right_seg = if seg_count >= 16 { 4 } else { seg_count / 4 };
        feather.push(bae_model::FeatherPoint {
            segment: right_seg as u32,
            t: 0.7126,
            radius: 20.0,
            inner: true,
            ..Default::default()
        });
    }
    baked.feather = feather;
    let mut params = serde_json::to_value(&baked).unwrap();
    params["path"] = json!(mask);
    h.run("path.set_vertices", params);

    h.select(&[&solid]);
    h.tools().lock().set(Tool::MaskFeather);
    // Run one initial frame so `last_view` and baseline outlines are populated.
    h.frame(Vec::new(), Modifiers::NONE);
    let view = h.viewer.last_view.expect("view cached");
    let to_comp = h
        .viewer
        .last_comp
        .as_ref()
        .and_then(|c| c.layer(&solid))
        .expect("solid layer")
        .world_matrix;
    let to_screen_layer = |p: [f64; 2]| {
        let w = to_comp.project_point3(bae_anim::glam::DVec3::new(p[0], p[1], 0.0));
        view.to_screen(bae_anim::glam::DVec2::new(w.x, w.y))
    };
    let max_chord = (28.0 * view.scale).max(20.0);
    let baseline_bbox = assert_frame_clean(&h, &mask, &format!("{label} baseline"), max_chord);
    let baseline_inner_bbox =
        inner_contour_bbox(&baked, &to_screen_layer).expect("baseline inner contour");

    // Find the leftmost baked point (around 9 o'clock), away from existing feather handles.
    let mut left_u = 0.0;
    let mut left_x = f64::INFINITY;
    for seg in 0..seg_count {
        for k in 0..16 {
            let t = k as f64 / 16.0;
            let u = seg as f64 + t;
            if let Some((at, _)) = bae_render::mask::path_frame(&baked, u)
                && at[0] < left_x
            {
                let h_screen = to_screen_layer(at);
                let far_from_existing = baked.feather.iter().all(|f| {
                    let Some((fat, fn_)) =
                        bae_render::mask::path_frame(&baked, f64::from(f.segment) + f.t)
                    else {
                        return true;
                    };
                    let r = if f.inner || f.radius < 0.0 {
                        -f.radius.abs()
                    } else {
                        f.radius.abs()
                    };
                    let fh = to_screen_layer([fat[0] + fn_[0] * r, fat[1] + fn_[1] * r]);
                    fh.distance(h_screen) > 12.0
                });
                if far_from_existing {
                    left_x = at[0];
                    left_u = u;
                }
            }
        }
    }
    let (at, n) = bae_render::mask::path_frame(&baked, left_u).expect("left frame");

    // Press 2 screen px inward along `-n` (inside SEGMENT_PICK = 4.0 px).
    let press_offset = -2.0 / f64::from(view.scale.max(1e-4));
    let press_local = [at[0] + n[0] * press_offset, at[1] + n[1] * press_offset];
    let press_screen = to_screen_layer(press_local);
    h.move_to(press_screen, Modifiers::NONE, Vec::new());
    let r = h.pointer_button(press_screen, true, Modifiers::NONE);
    assert!(r.invocations.is_empty(), "{label}: no command on press");

    // Press frame T must immediately draw the previewed path contours, not pre-press `p.path`.
    let (_, press_preview) = h
        .viewer
        .feather
        .path_preview()
        .expect("drag preview active");
    assert_eq!(press_preview.feather.len(), baked.feather.len() + 1);
    let press_fp = press_preview.feather.last().unwrap();
    assert!(press_fp.inner, "{label}: press 2 px inside sets inner=true");
    let expected_polylines: Vec<Vec<Pos2>> =
        bae_render::mask::feather_offsets(&press_preview, &[0.0, 1.0])
            .into_iter()
            .flat_map(|line| {
                let screen: Vec<Pos2> = line
                    .into_iter()
                    .map(|q| to_screen_layer([q.x, q.y]))
                    .collect();
                crate::viewer::overlay::stroke_polyline(
                    screen,
                    true,
                    egui::Stroke::new(1.0, egui::Color32::WHITE),
                )
            })
            .filter_map(|shape| match shape {
                egui::Shape::Path(ps) => Some(ps.points),
                _ => None,
            })
            .collect();
    let press_outlines = collect_feather_outlines(&h, &mask);
    assert_eq!(
        press_outlines.len(),
        expected_polylines.len(),
        "{label}: press frame T contours must match updated drag path"
    );
    for (i, (got, exp)) in press_outlines.iter().zip(&expected_polylines).enumerate() {
        assert_eq!(got.points.len(), exp.len(), "{label} [{i}]: point count");
        for (a, b) in got.points.iter().zip(exp) {
            assert!(
                a.distance(*b) < 1e-3,
                "{label} [{i}]: press frame T contour point {a:?} != {b:?}"
            );
        }
    }
    let dot_t = find_accent_dot(&h.shapes).expect("filled accent dot on press frame");
    let expected_handle = {
        let (hat, hn) =
            bae_render::mask::path_frame(&press_preview, f64::from(press_fp.segment) + press_fp.t)
                .unwrap();
        let r = if press_fp.inner || press_fp.radius < 0.0 {
            -press_fp.radius.abs()
        } else {
            press_fp.radius.abs()
        };
        to_screen_layer([hat[0] + hn[0] * r, hat[1] + hn[1] * r])
    };
    assert!(
        dot_t.distance(expected_handle) < 0.5,
        "{label}: press dot {dot_t:?} != expected handle {expected_handle:?}"
    );
    let press_bbox = assert_frame_clean(&h, &mask, &format!("{label} press T"), max_chord);
    let press_inner_bbox =
        inner_contour_bbox(&press_preview, &to_screen_layer).expect("press inner contour");
    assert!(
        press_bbox.width() >= baseline_bbox.width() * 0.9
            && press_bbox.height() >= baseline_bbox.height() * 0.9
            && press_inner_bbox.width() >= baseline_inner_bbox.width() * 0.9
            && press_inner_bbox.height() >= baseline_inner_bbox.height() * 0.9,
        "{label}: press frame T collapsed {press_bbox:?} (inner {press_inner_bbox:?}) vs baseline {baseline_bbox:?} (inner {baseline_inner_bbox:?})"
    );

    // Hold frame T+1 (now `apply_path_preview` also feeds `press_preview` into comp).
    h.frame(Vec::new(), Modifiers::NONE);
    let hold_bbox = assert_frame_clean(&h, &mask, &format!("{label} hold T+1"), max_chord);
    assert!(
        hold_bbox.width() >= baseline_bbox.width() * 0.9
            && hold_bbox.height() >= baseline_bbox.height() * 0.9,
        "{label}: hold frame T+1 bbox collapsed {hold_bbox:?} vs {baseline_bbox:?}"
    );

    // Drag inward to deep radius (130 layer px).
    for step in 1..=6 {
        let dist = press_offset + (-130.0 - press_offset) * (f64::from(step) / 6.0);
        let p = to_screen_layer([at[0] + n[0] * dist, at[1] + n[1] * dist]);
        let r = h.move_to(p, Modifiers::NONE, Vec::new());
        assert!(r.invocations.is_empty());
        assert_frame_clean(&h, &mask, &format!("{label} inward step {step}"), max_chord);
    }

    // Drag outward across r = 0 to outer side (+40 layer px).
    for step in 1..=8 {
        let dist = -130.0 + 170.0 * (f64::from(step) / 8.0);
        let p = to_screen_layer([at[0] + n[0] * dist, at[1] + n[1] * dist]);
        let r = h.move_to(p, Modifiers::NONE, Vec::new());
        assert!(r.invocations.is_empty());
        assert_frame_clean(
            &h,
            &mask,
            &format!("{label} outward step {step}"),
            max_chord,
        );
    }

    let final_screen = to_screen_layer([at[0] + n[0] * 40.0, at[1] + n[1] * 40.0]);
    let rel = h.pointer_button(final_screen, false, Modifiers::NONE);
    h.apply(&rel);
    assert_eq!(h.bezier(&mask).feather.len(), baked.feather.len() + 1);
    let added = *h.bezier(&mask).feather.last().unwrap();
    assert!(
        !added.inner && (added.radius - 40.0).abs() < 2.0,
        "{label}: unexpected final feather point {added:?}"
    );
    assert_frame_clean(&h, &mask, &format!("{label} released"), max_chord);
}

#[test]
fn spline_mask_feather_press_drag_across_zero_has_no_collapse_or_lag() {
    use bae_motion::spline::SplineMode;
    for mode in [SplineMode::XSpline, SplineMode::BSpline] {
        for with_existing_inner in [true, false] {
            run_spline_feather_press_drag_scenario(mode, with_existing_inner);
        }
    }
}

#[test]
fn mask_feather_handle_treats_negative_radius_as_inner_even_if_flag_false() {
    let mut h = H::new();
    let solid = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer": solid, "kind": "rect", "position": [200.0, 150.0], "size": [200.0, 100.0]}),
    );
    let mask = h.children(&solid.child("masks").unwrap())[0].clone();
    let mut path = h.bezier(&mask);
    path.feather = vec![bae_model::FeatherPoint {
        segment: 3,
        t: 0.5,
        radius: -20.0,
        inner: false,
        ..Default::default()
    }];
    let mut params = serde_json::to_value(&path).unwrap();
    params["path"] = json!(mask);
    h.run("path.set_vertices", params);

    h.select(&[&solid]);
    h.tools().lock().set(Tool::MaskFeather);
    h.frame(Vec::new(), Modifiers::NONE);
    let view = h.viewer.last_view.unwrap();
    let to_comp = h
        .viewer
        .last_comp
        .as_ref()
        .and_then(|c| c.layer(&solid))
        .unwrap()
        .world_matrix;
    let (at, n) = bae_render::mask::path_frame(&path, 3.5).unwrap();
    let inner_world = to_comp.project_point3(bae_anim::glam::DVec3::new(
        at[0] - n[0] * 20.0,
        at[1] - n[1] * 20.0,
        0.0,
    ));
    let expected = view.to_screen(bae_anim::glam::DVec2::new(inner_world.x, inner_world.y));
    let color = crate::viewer::overlay::mask_color(&h.stage, &mask);
    let mut centers = Vec::new();
    fn find_rings(s: &egui::Shape, color: egui::Color32, out: &mut Vec<Pos2>) {
        match s {
            egui::Shape::Circle(c) if (c.radius - 3.5).abs() < 0.01 && c.stroke.color == color => {
                out.push(c.center);
            }
            egui::Shape::Vec(v) => {
                for child in v {
                    find_rings(child, color, out);
                }
            }
            _ => {}
        }
    }
    for cs in &h.shapes {
        find_rings(&cs.shape, color, &mut centers);
    }
    assert_eq!(centers.len(), 1, "expected 1 feather handle ring");
    assert!(
        centers[0].distance(expected) < 0.5,
        "handle {:?} should sit on inner side {:?}",
        centers[0],
        expected
    );
}

fn editable_mask(mode: bae_motion::spline::SplineMode, weight: f64) -> (H, PrimPath, Pos2) {
    use bae_motion::spline::{SplineControl, SplineMode, SplinePoint};
    let mut h = H::new();
    let layer = h.layer("solid");
    h.run(
        "mask.create",
        json!({"layer": layer, "kind": "rect", "position": [200, 180], "size": [200, 120]}),
    );
    let mask = h.children(&layer.child("masks").unwrap())[0].clone();
    let vertices = h.bezier(&mask).vertices;
    let first = vertices[0];
    if mode != SplineMode::Bezier {
        let control = SplineControl {
            closed: true,
            points: vertices
                .into_iter()
                .map(|p| SplinePoint::new(p, weight))
                .collect(),
            snapshot: None,
        };
        h.run(
            "spline.set_points",
            json!({"path": mask, "mode": mode, "control": control}),
        );
    }
    h.select(&[&layer]);
    h.tools().lock().set(Tool::Selection);
    h.frame(Vec::new(), Modifiers::NONE);
    let origin = h.screen(first[0], first[1]);
    h.move_to(origin, Modifiers::NONE, Vec::new());
    (h, mask, origin)
}

#[test]
fn fine_drag_keeps_one_outline_and_the_exact_cage_until_apply() {
    use super::super::overlay;
    use bae_motion::spline::{self, SplineMode};
    for mode in [SplineMode::Bezier, SplineMode::BSpline, SplineMode::XSpline] {
        let (mut h, mask, origin) = editable_mask(mode, 0.5);
        let revision = h.stage.revision();
        let view = h.viewer.last_view.unwrap();
        let end = origin + vec2(2.0, 0.0);
        h.pointer_button(origin, true, Modifiers::NONE);
        h.move_to(end, Modifiers::NONE, Vec::new());
        assert!(h.viewer.select.busy(), "{mode:?}");
        let preview = h.viewer.select.editable_previews().remove(0);
        let layer = h.session().lock().selected_layers[0].clone();
        let displayed = h.viewer.last_comp.as_ref().unwrap().layer(&layer).unwrap();
        assert_eq!(displayed.masks[0].shape, preview.path, "first motion frame");
        assert!(preview.control_screen(&view, 0).unwrap().distance(end) < 0.001);
        let check = |h: &H| {
            let mut outlines = Vec::new();
            for shape in &h.shapes {
                collect_paths(&shape.shape, &mut outlines);
            }
            let drawn = outlines
                .iter()
                .filter(|p| {
                    p.stroke.color == egui::epaint::ColorMode::Solid(preview.color)
                        && p.stroke.width > 0.0
                })
                .map(|p| &p.points)
                .collect::<Vec<_>>();
            let expected = overlay::path_shapes(
                &preview.path,
                &preview.to_comp,
                &view,
                egui::Stroke::new(1.0, preview.color),
            );
            let mut curves = Vec::new();
            for shape in &expected {
                collect_paths(shape, &mut curves);
            }
            assert!(!curves.is_empty());
            assert_eq!(
                drawn,
                curves.iter().map(|p| &p.points).collect::<Vec<_>>(),
                "{mode:?}"
            );
            if let Some(ctrl) = &preview.spline {
                for i in 0..ctrl.points.len() {
                    let at = preview.control_screen(&view, i).unwrap();
                    assert!(h.shapes.iter().any(|s|
                        matches!(&s.shape, egui::Shape::Circle(c) if c.center.distance(at) < 0.001)
                    ), "misplaced cage point {i} in {mode:?}");
                }
                let (_, tip) =
                    overlay::weight_handle_screen(&view, &preview.to_comp, ctrl, 0).unwrap();
                assert!(
                    h.shapes
                        .iter()
                        .any(|s| matches!(&s.shape, egui::Shape::Circle(c)
                    if c.fill == bae_ui::theme::color::ACCENT && c.center.distance(tip) < 0.001))
                );
            }
        };
        check(&h);
        let r = h.pointer_button(end, false, Modifiers::NONE);
        one(
            &r,
            if preview.is_spline() {
                "spline.set_points"
            } else {
                "path.set_vertices"
            },
        );
        for delayed in [false, true] {
            if delayed {
                assert!(h.frame(Vec::new(), Modifiers::NONE).invocations.is_empty());
            }
            assert_eq!(h.stage.revision(), revision);
            assert!(!h.viewer.select.busy());
            let pending = h.viewer.select.editable_previews().remove(0);
            assert_eq!(pending.path, preview.path);
            assert_eq!(pending.spline, preview.spline);
            check(&h);
        }
        h.apply(&r);
        assert!(h.viewer.select.editable_previews().is_empty());
        assert_eq!(spline::read_control(&h.stage, &mask, None), preview.spline);
        assert_eq!(h.bezier(&mask), preview.path);
        check(&h);
    }
}

#[test]
fn quick_path_drag_survives_a_single_batch_and_shell_split_passes() {
    use bae_motion::spline::{self, SplineMode};
    for mode in [SplineMode::Bezier, SplineMode::BSpline, SplineMode::XSpline] {
        for split in [false, true] {
            let (mut h, mask, origin) = editable_mask(mode, 0.5);
            if split {
                bae_ui::clicks::split_passes(&h.ctx);
            }
            let end = origin + vec2(0.0, 3.0);
            let button = |pos, pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            let mut r = h.frame(
                vec![
                    button(origin, true),
                    Event::PointerMoved(end),
                    button(end, false),
                    Event::PointerMoved(end + vec2(10.0, 10.0)),
                ],
                Modifiers::NONE,
            );
            if split {
                assert!(r.invocations.is_empty());
                r = h.frame(Vec::new(), Modifiers::NONE);
            }
            assert_eq!(r.invocations.len(), 1, "{mode:?}, split={split}");
            h.apply(&r);
            let [x, y] = spline::read_control(&h.stage, &mask, None)
                .map_or_else(|| h.bezier(&mask).vertices[0], |c| c.points[0].pos);
            assert!(
                h.screen(x, y).distance(end) < 0.001,
                "{mode:?}, split={split}"
            );
        }
    }
}

#[test]
fn subpoint_click_selects_one_vertex_but_a_fine_drag_keeps_the_whole_mask() {
    use bae_motion::spline::SplineMode;
    for mode in [SplineMode::Bezier, SplineMode::BSpline, SplineMode::XSpline] {
        for distance in [0.5, 2.0] {
            let (mut h, mask, origin) = editable_mask(mode, 0.5);
            h.pointer_button(origin, true, Modifiers::ALT);
            h.pointer_button(origin, false, Modifiers::ALT);
            assert!(h.viewer.select.vertices.masks.contains(&mask));
            if distance < 1.0 {
                h.time += 1.0;
            }
            let end = origin + vec2(distance, 0.);
            h.pointer_button(origin, true, Modifiers::NONE);
            h.move_to(end, Modifiers::NONE, Vec::new());
            let r = h.pointer_button(end, false, Modifiers::NONE);
            assert!(h.viewer.select.free.is_none());
            if distance < 1.0 {
                assert!(r.invocations.is_empty());
                assert_eq!(h.viewer.select.vertices.indices, [0]);
                assert!(h.viewer.select.vertices.masks.is_empty());
            } else {
                assert_eq!(r.invocations.len(), 1);
                assert!(h.viewer.select.vertices.masks.contains(&mask));
            }
        }
    }
}

#[test]
fn selected_low_weight_vertices_move_and_zero_handles_can_be_pulled_back() {
    use super::super::overlay;
    use bae_motion::spline::{self, SplineMode};
    for mode in [SplineMode::BSpline, SplineMode::XSpline] {
        for weight in [0.0, 0.12, 0.15, 0.25] {
            let (mut h, mask, origin) = editable_mask(mode, weight);
            h.pointer_button(origin, true, Modifiers::NONE);
            h.pointer_button(origin, false, Modifiers::NONE);
            h.pointer_button(origin, true, Modifiers::NONE);
            let end = origin + vec2(2., 0.);
            h.move_to(end, Modifiers::NONE, Vec::new());
            let r = h.pointer_button(end, false, Modifiers::NONE);
            one(&r, "spline.set_points");
            h.apply(&r);
            let ctrl = spline::read_control(&h.stage, &mask, None).unwrap();
            let [x, y] = ctrl.points[0].pos;
            assert!(h.screen(x, y).distance(end) < 0.001);
            assert_eq!(ctrl.points[0].weight, weight);
            let view = h.viewer.last_view.unwrap();
            let (v, tip) =
                overlay::weight_handle_screen(&view, &bae_anim::glam::DMat4::IDENTITY, &ctrl, 0)
                    .unwrap();
            let pulled = tip + (tip - v).normalized() * 2.0;
            h.pointer_button(tip, true, Modifiers::NONE);
            let r = h.pointer_button(pulled, false, Modifiers::NONE);
            one(&r, "spline.set_points");
            h.apply(&r);
            let moved = spline::read_control(&h.stage, &mask, None).unwrap().points[0];
            assert_eq!(moved.pos, [x, y]);
            assert!(moved.weight > weight);
            let new_ctrl = spline::read_control(&h.stage, &mask, None).unwrap();
            let (_, new_tip) = overlay::weight_handle_screen(
                &view,
                &bae_anim::glam::DMat4::IDENTITY,
                &new_ctrl,
                0,
            )
            .unwrap();
            assert!(new_tip.distance(v) > tip.distance(v));
        }
    }
}

#[test]
fn tracked_cage_after_deletion_uses_the_edited_neighbors_when_dragged_again() {
    use bae_motion::spline::{self, SplineMode};
    use bae_track::worker::mask::{self, TrackedMask};
    for mode in [SplineMode::BSpline, SplineMode::XSpline] {
        let (mut h, mask, _) = editable_mask(mode, 0.5);
        let info = query::comp_info(&h.stage, &h.comp).unwrap();
        let frame = |n| bae_model::Time(info.frame_duration().0 * n);
        let initial = spline::read_control(&h.stage, &mask, None).unwrap();
        let tracking = (0..=5)
            .map(|i| {
                let dx = if i == 0 || i == 5 {
                    i as f64 * 6.0
                } else {
                    120.0
                };
                let control = spline::warp_control(&initial, |[x, y]| [x + dx, y]);
                (
                    frame(i),
                    vec![TrackedMask {
                        mask: mask.clone(),
                        path: spline::bake_to_bezier(mode, &control),
                        spline: Some(control),
                    }],
                )
            })
            .collect::<Vec<_>>();
        let edits = mask::keys(&h.stage, &tracking);
        h.run("attr.set_many", json!({"auto_key": true, "edits": edits}));
        let deleted = (1..=4)
            .map(|i| bae_motion::KeyRef::new(mask.clone(), "path", frame(i)))
            .collect::<Vec<_>>();
        h.run("key.delete", json!({"keys": deleted}));
        let mut manual = spline::read_control(&h.stage, &mask, Some(frame(2))).unwrap();
        manual.points[0].pos[1] += 45.0;
        manual.points[0].weight = 0.2;
        h.run(
            "spline.set_points",
            json!({"path": mask, "mode": mode, "time": frame(2), "control": manual}),
        );
        h.session().lock().set_time(&info, frame(3));
        h.frame(Vec::new(), Modifiers::NONE);
        let c = spline::read_control(&h.stage, &mask, Some(frame(3))).unwrap();
        let [x, y] = initial.points[0].pos;
        assert!(near(c.points[0].pos, [x + 18.0, y + 30.0]));
        assert!((c.points[0].weight - 0.3).abs() < 1e-8);
        let [x, y] = c.points[1].pos;
        let r = h.click_drag((x, y), (2., 0.), Modifiers::NONE);
        one(&r, "spline.set_points");
        h.apply(&r);
        let after = spline::read_control(&h.stage, &mask, Some(frame(3))).unwrap();
        for (i, pt) in after.points.iter().enumerate() {
            if i == 1 {
                assert!(near(pt.pos, [x + 2., y]));
            } else {
                assert!(near(pt.pos, c.points[i].pos), "{mode:?}, point {i} jumped");
            }
            assert!((pt.weight - c.points[i].weight).abs() < 1e-8);
        }
        let data = query::attr_spec(&h.stage, &mask, spline::SPLINE_DATA_ATTR).unwrap();
        assert!(data.keyframes.keys().copied().eq([0, 2, 3, 5].map(frame)));
    }
}

#[test]
fn two_point_tangent_and_segment_drags_start_at_the_press() {
    use bae_motion::spline::SplineMode;
    let (mut h, mask, origin) = editable_mask(SplineMode::Bezier, 0.0);
    let mut path = h.bezier(&mask);
    path.out_tangents[0] = [4.0, 0.0];
    let mut params = serde_json::to_value(&path).unwrap();
    params["path"] = json!(mask);
    h.run("path.set_vertices", params);
    h.pointer_button(origin, true, Modifiers::NONE);
    h.pointer_button(origin, false, Modifiers::NONE);
    let scale = h.viewer.last_view.unwrap().scale;
    let tip = origin + vec2(4.0 * scale, 0.);
    let end = tip + vec2(0., 2.);
    h.pointer_button(tip, true, Modifiers::NONE);
    h.move_to(end, Modifiers::NONE, Vec::new());
    let r = h.pointer_button(end, false, Modifiers::NONE);
    one(&r, "path.set_vertices");
    h.apply(&r);
    let path = h.bezier(&mask);
    assert_eq!(path.out_tangents[0][0], 4.);
    assert!((path.out_tangents[0][1] * f64::from(scale) - 2.).abs() < 1e-5);
    assert_eq!(h.screen(path.vertices[0][0], path.vertices[0][1]), origin);

    let [x, y] = bae_motion::path::point_at(&path, 2, 0.5);
    let mid = h.screen(x, y);
    let end = mid + vec2(2., 0.);
    h.pointer_button(mid, true, Modifiers::NONE);
    let r = h.pointer_button(end, false, Modifiers::NONE);
    one(&r, "path.set_vertices");
    h.apply(&r);
    let moved = h.bezier(&mask);
    for (i, p) in path.vertices.iter().enumerate() {
        let dx = (moved.vertices[i][0] - p[0]) * f64::from(scale);
        let expected = if i == 2 || i == 3 { 2. } else { 0. };
        assert!((dx - expected).abs() < 1e-5);
        assert_eq!(moved.vertices[i][1], p[1]);
    }
}
