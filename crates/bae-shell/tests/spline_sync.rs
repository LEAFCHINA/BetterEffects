//! Exercise the tracker's paired mask edits through two independent sync sessions.
use bae_model::{AuthorId, CommandRegistry, PrimPath, Stage, Time};
use bae_motion::path::PATH_ATTR;
use bae_motion::spline::{self, SPLINE_DATA_ATTR, SplineControl, SplineMode, SplinePoint};
use bae_motion::{KeyRef, query};
use bae_sync::{ClientId, MemoryTransport, ProjectVersion, SessionConfig, SyncSession};
use bae_track::worker::mask::{self, TrackedMask};
use serde_json::{Value, json};

fn frame(n: i64) -> Time {
    Time(n * (Time::FLICKS_PER_SECOND / 30))
}

struct Editor {
    stage: Stage,
    author: AuthorId,
    session: SyncSession,
    link: MemoryTransport,
}

impl Editor {
    fn new(name: &str, link: MemoryTransport) -> Self {
        Self {
            stage: Stage::new(),
            author: AuthorId::new(&format!("user:{name}")).unwrap(),
            session: SyncSession::new(SessionConfig::new(ClientId::new(name).unwrap())),
            link,
        }
    }

    fn run(&mut self, commands: &CommandRegistry, id: &str, params: Value) -> Value {
        commands
            .execute(&mut self.stage, &self.author, id, params)
            .unwrap_or_else(|e| panic!("{id}: {e}"))
            .output
    }

    fn pump(&mut self) {
        let out = self.session.pump(&mut self.stage, &mut self.link).unwrap();
        assert!(out.errors.is_empty(), "{:?}", out.errors);
    }

    fn read(&self, mask: &PrimPath, n: i64) -> SplineControl {
        spline::read_control(&self.stage, mask, Some(frame(n))).unwrap()
    }
}

fn sync(a: &mut Editor, b: &mut Editor, mask: &PrimPath, frames: &[i64]) {
    for _ in 0..8 {
        a.pump();
        b.pump();
        if ProjectVersion::current(&a.stage) == ProjectVersion::current(&b.stage) {
            break;
        }
    }
    assert_eq!(
        ProjectVersion::current(&a.stage),
        ProjectVersion::current(&b.stage)
    );
    for attr in [PATH_ATTR, SPLINE_DATA_ATTR] {
        let left = query::attr_spec(&a.stage, mask, attr).unwrap();
        let right = query::attr_spec(&b.stage, mask, attr).unwrap();
        assert!(
            left.keyframes
                .keys()
                .copied()
                .eq(frames.iter().copied().map(frame)),
            "{attr}: {:?}",
            left.keyframes.keys()
        );
        assert_eq!(left, right, "{attr}");
    }
}

#[test]
fn tracked_spline_reconnect_and_remote_edit_keep_the_same_cage() {
    let mut commands = CommandRegistry::with_builtins();
    bae_motion::register_commands(&mut commands);
    for mode in [SplineMode::BSpline, SplineMode::XSpline] {
        let (la, lb) = MemoryTransport::pair();
        let mut a = Editor::new("alice", la);
        let mut b = Editor::new("bob", lb);
        let comp = a.run(
            &commands,
            "comp.create",
            json!({"width": 800, "height": 600, "fps": 30}),
        );
        let layer = a.run(
            &commands,
            "layer.create",
            json!({"comp": comp["path"], "kind": "solid"}),
        );
        let created = a.run(
            &commands,
            "mask.create",
            json!({
                "layer": layer["path"], "kind": "rect",
                "position": [200, 180], "size": [200, 160]
            }),
        );
        let mask: PrimPath = created["mask"].as_str().unwrap().parse().unwrap();
        let base = SplineControl {
            closed: true,
            points: [[100., 100.], [300., 100.], [300., 260.], [100., 260.]]
                .map(|p| SplinePoint::new(p, 0.5))
                .to_vec(),
            snapshot: None,
        };
        a.run(
            &commands,
            "spline.set_points",
            json!({"path": mask, "mode": mode, "control": base}),
        );
        let tracking = (0..=5)
            .map(|i| {
                // Make the discarded keys far from their replacement interpolants.
                let dx = if (1..=4).contains(&i) {
                    120.
                } else {
                    i as f64 * 6.
                };
                let control = spline::warp_control(&base, |[x, y]| [x + dx, y]);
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
        let edits = mask::keys(&a.stage, &tracking);
        a.run(
            &commands,
            "attr.set_many",
            json!({"auto_key": true, "edits": edits}),
        );
        sync(&mut a, &mut b, &mask, &[0, 1, 2, 3, 4, 5]);

        // Lose the deletion in transit. The remaining edit is made offline.
        let keys = (1..=4)
            .map(|i| KeyRef::new(mask.clone(), PATH_ATTR, frame(i)))
            .collect::<Vec<_>>();
        a.run(&commands, "key.delete", json!({"keys": keys}));
        let sent = a.session.stats().bytes_sent;
        a.pump();
        assert!(a.session.stats().bytes_sent > sent);
        a.session.reset();
        b.session.reset();
        let mut manual = a.read(&mask, 2);
        manual.points[0].pos[1] += 45.;
        manual.points[0].weight = 0.125;
        a.run(
            &commands,
            "spline.set_points",
            json!({"path": mask, "mode": mode, "time": frame(2), "control": manual}),
        );
        assert_eq!(b.read(&mask, 3).points[0].pos, [220., 100.]);

        (a.link, b.link) = MemoryTransport::pair();
        sync(&mut a, &mut b, &mask, &[0, 2, 5]);
        assert_eq!(spline::spline_mode(&b.stage, &mask), mode);
        let mut next = b.read(&mask, 3);
        assert_eq!(next, a.read(&mask, 3));
        let pt = next.points[0];
        assert!((pt.pos[0] - 118.).abs() < 1e-8 && (pt.pos[1] - 130.).abs() < 1e-8);
        assert!((pt.weight - 0.25).abs() < 1e-8);

        next.points[1].pos[1] += 5.;
        b.run(
            &commands,
            "spline.set_points",
            json!({"path": mask, "mode": mode, "time": frame(3), "control": next}),
        );
        sync(&mut a, &mut b, &mask, &[0, 2, 3, 5]);
        assert_eq!(a.read(&mask, 3), next);
        b.stage.undo(&b.author).unwrap();
        sync(&mut a, &mut b, &mask, &[0, 2, 5]);
        assert_eq!(a.read(&mask, 2), manual);
        assert_eq!(b.read(&mask, 3).points[0], pt);
    }
}
