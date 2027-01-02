//! The mask path and its control cage are one editable animation track.

use super::{Fx, SEC, key, p};
use bae_model::{AttrSpec, BezierPath, Interpolation, Keyframe, PrimPath, Time, Value};
use bae_motion::path::PATH_ATTR as PATH;
use bae_motion::query;
use bae_motion::spline::{self, SPLINE_DATA_ATTR as DATA, SplineControl, SplineMode, SplinePoint};
use serde_json::{Value as Json, json};

const MODES: [SplineMode; 2] = [SplineMode::BSpline, SplineMode::XSpline];
const FRAME: i64 = SEC / 30;

fn cage(frame: i64) -> SplineControl {
    let dx = (12 * frame) as f64;
    SplineControl {
        closed: true,
        points: [[100., 100.], [300., 100.], [300., 260.], [100., 260.]]
            .map(|[x, y]| SplinePoint::new([x + dx, y], 0.75))
            .to_vec(),
        snapshot: None,
    }
}

fn tracked(mode: SplineMode, frames: &[i64]) -> (Fx, PrimPath, PrimPath) {
    let mut fx = Fx::new();
    let main = fx.comp();
    let source = fx.comp();
    let layer = fx.layer(&main, "pre_comp", json!({"source": source}));
    let created = fx.run(
        "mask.create",
        json!({"layer": layer, "kind": "rect", "position": [200.,180.], "size": [200.,160.]}),
    );
    let mask = p(created["mask"].as_str().unwrap());
    fx.run(
        "spline.set_points",
        json!({"path": mask, "mode": mode, "control": cage(0)}),
    );
    // Match the tracker's paired attr.set_many edits, including the auto-key flag.
    let mut edits = Vec::new();
    for &frame in frames {
        let c = cage(frame);
        let path = Value::Bezier(spline::bake_to_bezier(mode, &c).into());
        let data = Value::String(spline::encode_control(&c));
        for (attr, value) in [(PATH, path), (DATA, data)] {
            edits.push(json!({"path": mask, "attr": attr, "time": frame * FRAME, "value": value}));
        }
    }
    fx.run("attr.set_many", json!({"auto_key": true, "edits": edits}));
    assert_tracks(&fx, &mask, frames);
    (fx, layer, mask)
}

fn read(fx: &Fx, mask: &PrimPath, frame: i64) -> SplineControl {
    spline::read_control(&fx.stage, mask, Some(Time(frame * FRAME))).unwrap()
}

fn path_key(mask: &PrimPath, frame: i64) -> Json {
    key(mask, PATH, frame * FRAME)
}

fn tracks(fx: &Fx, mask: &PrimPath) -> [AttrSpec; 2] {
    [PATH, DATA].map(|attr| query::attr_spec(&fx.stage, mask, attr).unwrap().clone())
}

fn assert_tracks(fx: &Fx, mask: &PrimPath, frames: &[i64]) {
    let expected: Vec<_> = frames.iter().map(|f| f * FRAME).collect();
    assert_eq!(fx.keys(mask, PATH), expected);
    assert_eq!(fx.keys(mask, DATA), expected);
    let [path, data] = tracks(fx, mask);
    for (t, k) in &path.keyframes {
        let control = &data.keyframes[t];
        assert_eq!(control.interp_in, k.interp_in);
        assert_eq!(control.interp_out, k.interp_out);
        assert_eq!(control.ease_in, k.ease_in);
        assert_eq!(control.ease_out, k.ease_out);
        assert!(spline::decode_control(control.value.as_str().unwrap()).is_some());
    }
}

fn assert_undo(fx: &mut Fx, mask: &PrimPath, before: &[AttrSpec; 2]) {
    fx.stage.undo(&fx.author).unwrap();
    assert_eq!(&tracks(fx, mask), before);
}

#[test]
fn tracked_mask_deleting_intermediate_frames_then_reshaping_keeps_only_live_controls() {
    for mode in MODES {
        let (mut fx, _, mask) = tracked(mode, &[0, 1, 2, 3, 4, 5]);
        let original = tracks(&fx, &mask);
        let keys: Vec<_> = (1..=4).map(|i| path_key(&mask, i)).collect();
        fx.run("key.delete", json!({"keys": keys}));
        assert_tracks(&fx, &mask, &[0, 5]);
        let deleted = tracks(&fx, &mask);
        let mut edited = read(&fx, &mask, 2);
        edited.points[0].pos[1] += 60.;
        edited.points[0].weight = 0.15;
        fx.run(
            "spline.set_points",
            json!({"path": mask, "mode": mode, "time": 2 * FRAME, "control": edited}),
        );
        assert_tracks(&fx, &mask, &[0, 2, 5]);
        for (i, dy) in [(1, 30.), (2, 60.), (3, 40.), (4, 20.)] {
            let c = read(&fx, &mask, i);
            let pt = c.points[0];
            assert!(
                (pt.pos[1] - (100. + dy)).abs() < 1e-8,
                "{mode:?}, frame {i}: {pt:?}"
            );
            assert!((pt.weight - (0.75 - dy / 100.)).abs() < 1e-8);
            assert_eq!(c.points[1], cage(i).points[1]);
        }
        let adjusted = tracks(&fx, &mask);
        let mut next = read(&fx, &mask, 3);
        next.points[1].pos[1] += 5.;
        fx.run(
            "spline.set_points",
            json!({"path": mask, "mode": mode, "time": 3 * FRAME, "control": next}),
        );
        assert_tracks(&fx, &mask, &[0, 2, 3, 5]);
        assert_eq!(read(&fx, &mask, 3), next);
        assert_undo(&mut fx, &mask, &adjusted);
        assert_undo(&mut fx, &mask, &deleted);
        assert_undo(&mut fx, &mask, &original);
    }
}

#[test]
fn stopwatch_samples_both_tracks_and_last_delete_keeps_matching_static_values() {
    for mode in MODES {
        let (mut fx, _, mask) = tracked(mode, &[0, 2, 5]);
        let before = tracks(&fx, &mask);
        let stopwatch = |animated: bool, frame: i64| json!({"path": mask, "attr": PATH, "animated": animated, "time": frame * FRAME});
        fx.run("attr.set_animated", stopwatch(false, 3));
        assert_tracks(&fx, &mask, &[]);
        assert_eq!(read(&fx, &mask, 0), cage(3));
        let stopped = tracks(&fx, &mask);
        fx.run("attr.set_animated", stopwatch(true, 7));
        assert_tracks(&fx, &mask, &[7]);
        assert_eq!(read(&fx, &mask, 7), cage(3));
        assert_undo(&mut fx, &mask, &stopped);
        assert_undo(&mut fx, &mask, &before);

        let keys = [0, 5, 2].map(|i| path_key(&mask, i));
        fx.run("key.delete", json!({"keys": keys}));
        assert_tracks(&fx, &mask, &[]);
        assert_eq!(read(&fx, &mask, 0), cage(2));
        assert_eq!(
            fx.value(&mask, PATH),
            Some(before[0].keyframes[&Time(2 * FRAME)].value.clone())
        );
        assert_undo(&mut fx, &mask, &before);
    }
}

#[test]
fn moves_overwrite_destinations_recover_missing_controls_and_reject_missing_paths() {
    for mode in MODES {
        let (mut fx, _, mask) = tracked(mode, &[0, 2, 5]);
        let before = tracks(&fx, &mask);
        let move_key = |frame: i64| json!({"keys": [path_key(&mask, frame)], "delta": 3 * FRAME});
        assert!(fx.try_run("key.move", move_key(1)).is_err());
        assert_eq!(tracks(&fx, &mask), before);
        fx.run("key.move", move_key(2));
        assert_tracks(&fx, &mask, &[0, 5]);
        assert_eq!(read(&fx, &mask, 5), cage(2));
        assert_undo(&mut fx, &mask, &before);

        // Older projects may have tracked the baked mask but skipped a cage key.
        fx.run("key.delete", json!({"keys": [key(&mask, DATA, 2 * FRAME)]}));
        assert_eq!(fx.keys(&mask, DATA), vec![0, 5 * FRAME]);
        let missing = tracks(&fx, &mask);
        fx.run("key.move", move_key(2));
        assert_tracks(&fx, &mask, &[0, 5]);
        assert_eq!(read(&fx, &mask, 5), cage(2));
        assert_undo(&mut fx, &mask, &missing);
    }
}

#[test]
fn hold_ease_and_reverse_match_path_timing_and_swap_sides() {
    for mode in MODES {
        let (mut fx, _, mask) = tracked(mode, &[0, 2, 5]);
        let before = tracks(&fx, &mask);
        fx.run(
            "key.set_interpolation",
            json!({"keys": [path_key(&mask, 2)], "interp_out": "hold"}),
        );
        assert_tracks(&fx, &mask, &[0, 2, 5]);
        assert_eq!(read(&fx, &mask, 4), cage(2));
        let held = tracks(&fx, &mask);
        let keys = [0, 2, 5].map(|i| path_key(&mask, i));
        fx.run("key.reverse", json!({"keys": keys}));
        assert_tracks(&fx, &mask, &[0, 3, 5]);
        assert_eq!(read(&fx, &mask, 0), cage(5));
        assert_eq!(read(&fx, &mask, 3), cage(2));
        assert_eq!(read(&fx, &mask, 5), cage(0));
        assert_eq!(
            tracks(&fx, &mask)[1].keyframes[&Time(3 * FRAME)].interp_in,
            Interpolation::Hold
        );
        assert_undo(&mut fx, &mask, &held);
        assert_undo(&mut fx, &mask, &before);

        fx.run(
            "key.ease",
            json!({"keys": [path_key(&mask, 0)], "mode": "ease_out", "influence": 70.}),
        );
        assert_tracks(&fx, &mask, &[0, 2, 5]);
        let point_x = read(&fx, &mask, 1).points[0].pos[0];
        assert!(point_x > 100. && point_x < 112., "ease-out x = {point_x}");
        let vertex = |t| match query::sample_attr(&fx.stage, &mask, PATH, Time(t)) {
            Some(Value::Bezier(b)) => b.vertices[0][0],
            other => panic!("expected a mask path, got {other:?}"),
        };
        assert!(((vertex(FRAME) - vertex(0)) - (point_x - 100.)).abs() < 1e-6);
        assert_undo(&mut fx, &mask, &before);
    }
}

fn triangle() -> BezierPath {
    BezierPath {
        vertices: vec![[440., 80.], [520., 100.], [430., 200.]],
        in_tangents: vec![[0.; 2]; 3],
        out_tangents: vec![[0.; 2]; 3],
        closed: true,
        feather: Vec::new(),
    }
}

#[test]
fn editing_multiple_keys_uses_the_original_cages_for_swaps_and_repeated_edits() {
    for mode in MODES {
        let (mut fx, _, mask) = tracked(mode, &[0, 2, 5]);
        let before = tracks(&fx, &mask);
        let first = path_key(&mask, 0);
        fx.run(
            "key.edit",
            json!({"edits": [
                {"key": first, "time": 5 * FRAME},
                {"key": path_key(&mask, 5), "time": 0},
                {"key": first, "interp_in": "hold"}
            ]}),
        );
        assert_tracks(&fx, &mask, &[0, 2, 5]);
        assert_eq!(read(&fx, &mask, 0), cage(5));
        assert_eq!(read(&fx, &mask, 2), cage(2));
        assert_eq!(read(&fx, &mask, 5), cage(0));
        assert_eq!(read(&fx, &mask, 4), cage(0));
        assert_undo(&mut fx, &mask, &before);
    }
}

#[test]
fn edits_and_pastes_rebuild_controls_for_changed_beziers_including_static_pastes() {
    for mode in MODES {
        let (mut fx, _, mask) = tracked(mode, &[0, 2, 5]);
        let before = tracks(&fx, &mask);
        let key = path_key(&mask, 2);
        fx.run(
            "key.edit",
            json!({"edits": [{"key": key, "time": 3 * FRAME, "interp_out": "hold"}]}),
        );
        assert_tracks(&fx, &mask, &[0, 3, 5]);
        assert_eq!(read(&fx, &mask, 4), cage(2));
        assert_undo(&mut fx, &mask, &before);

        let expected = spline::convert_control(SplineMode::Bezier, None, &triangle(), mode);
        let value = Value::Bezier(triangle().into());
        fx.run("key.edit", json!({"edits": [{"key": key, "value": value}]}));
        assert_tracks(&fx, &mask, &[0, 2, 5]);
        assert_eq!(read(&fx, &mask, 2), expected);
        assert_undo(&mut fx, &mask, &before);

        let item = |frame: i64| {
            json!({
                "path": mask, "attr": PATH, "time": frame * FRAME,
                "keys": [{"offset": 0, "keyframe": Keyframe::hold(value.clone())}]
            })
        };
        fx.run("key.paste", item(2));
        assert_tracks(&fx, &mask, &[0, 2, 5]);
        assert_eq!(read(&fx, &mask, 2), expected);
        assert_eq!(read(&fx, &mask, 4), expected);
        assert_undo(&mut fx, &mask, &before);

        fx.run("key.paste_many", json!({"items": [item(4)]}));
        assert_tracks(&fx, &mask, &[0, 2, 4, 5]);
        assert_eq!(read(&fx, &mask, 4), expected);
        assert_undo(&mut fx, &mask, &before);

        fx.run(
            "attr.set_animated",
            json!({"path": mask, "attr": PATH, "time": 0, "animated": false}),
        );
        let stopped = tracks(&fx, &mask);
        fx.run(
            "key.paste_many",
            json!({"items": [item(4)], "values": true}),
        );
        assert_tracks(&fx, &mask, &[]);
        assert_eq!(fx.value(&mask, PATH), Some(value));
        assert_eq!(read(&fx, &mask, 0), expected);
        assert_undo(&mut fx, &mask, &stopped);

        // Pasting only an expression does not replace a static control polygon.
        fx.run(
            "key.paste_many",
            json!({"items": [{
                "path": mask, "attr": PATH, "time": 0, "keys": [],
                "expression": {"source": "value"}
            }]}),
        );
        let [path, data] = tracks(&fx, &mask);
        assert_eq!(path.expression.unwrap().source, "value");
        assert_eq!(data, stopped[1]);
        assert_undo(&mut fx, &mask, &stopped);
    }
}

#[test]
fn slip_preview_and_commit_keep_selected_path_and_control_keys_together() {
    use bae_motion::{keys::KeyRef, layer::slipped_keys};
    for mode in MODES {
        let (mut fx, layer, mask) = tracked(mode, &[0, 2, 5]);
        fx.run(
            "layer.trim",
            json!({"layers": [layer], "in_point": 0, "out_point": 5 * SEC}),
        );
        let before = tracks(&fx, &mask);
        let selected = [KeyRef::new(mask.clone(), PATH, Time(2 * FRAME))];
        let preview = slipped_keys(&fx.stage, &layer, Time(-FRAME), &selected);
        fx.run(
            "layer.slip",
            json!({"layers": [layer], "delta": -FRAME, "keys": selected}),
        );
        assert_tracks(&fx, &mask, &[1, 2, 6]);
        assert_eq!(read(&fx, &mask, 1), cage(0));
        assert_eq!(read(&fx, &mask, 2), cage(2));
        assert_eq!(read(&fx, &mask, 6), cage(5));
        for attr in [PATH, DATA] {
            let planned = preview
                .iter()
                .find(|e| e.prim == mask && e.attr == attr)
                .unwrap();
            assert_eq!(
                query::attr_spec(&fx.stage, &mask, attr),
                Some(&planned.spec)
            );
        }
        assert_undo(&mut fx, &mask, &before);
        assert_eq!(
            query::layer_timing(&fx.stage, &layer).start_time,
            Time::ZERO
        );
    }
}
