//! Dual-mode spline solver (Nuke-style B-Spline and Mocha-style X-Spline) and
//! `spline.set_points` command on mask paths and shape Path prims.
//!
//! Standard After Effects Bezier paths never carry `bae:spline_mode` or
//! `bae:spline_data`. When a path switches to `b_spline` or `x_spline`, the
//! authored control points live in `bae:spline_data` as JSON and are baked into
//! the ordinary `path` (`BezierPath`) attribute so rendering, compositing, and
//! AE interoperability continue to operate on standard cubic Beziers.

use bae_model::{
    AttrSpec, BezierPath, Command, CommandError, FeatherPoint, Interpolation, Keyframe, PrimPath,
    PrimType, Stage, Time, Transaction, Value,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::keys::{SetAt, SetAtParams};
use crate::path::{self, PATH_ATTR, ROTO_BEZIER_ATTR, is_roto_bezier, require_path_prim};
use crate::query;
use crate::util::{fail, set, write_attr};

/// Attribute storing the active spline mode (`"bezier"`, `"b_spline"`, or `"x_spline"`).
pub const SPLINE_MODE_ATTR: &str = "bae:spline_mode";

/// Attribute storing serialized [`SplineControl`] JSON for non-Bezier spline modes.
/// Standard AE Bezier paths omit this attribute.
pub const SPLINE_DATA_ATTR: &str = "bae:spline_data";

/// Maximum recursion depth for adaptive X-Spline cubic fitting.
const XSPLINE_MAX_DEPTH: usize = 3;

/// Maximum curve fitting deviation (in pixels) before bisecting an X-Spline span.
const XSPLINE_FIT_TOLERANCE: f64 = 0.15;

/// Threshold below which both X-Spline span weights produce a straight corner segment.
const XSPLINE_STRAIGHT_EPS: f64 = 1e-6;

type P = [f64; 2];

fn add(a: P, b: P) -> P {
    [a[0] + b[0], a[1] + b[1]]
}

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}

fn scale(a: P, s: f64) -> P {
    [a[0] * s, a[1] * s]
}

fn lerp(a: P, b: P, t: f64) -> P {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

fn len(a: P) -> f64 {
    a[0].hypot(a[1])
}

fn normalize(a: P) -> Option<P> {
    let l = len(a);
    (l > 1e-9 && l.is_finite()).then(|| [a[0] / l, a[1] / l])
}

/// Clamp `v` to `[min, max]`, substituting `0.0` (clamped into range) if non-finite.
pub fn clamp_finite(v: f64, min: f64, max: f64) -> f64 {
    if v.is_finite() {
        v.clamp(min, max)
    } else {
        0.0_f64.clamp(min, max)
    }
}

/// Replace non-finite coordinates with `0.0`.
pub fn finite_point(p: [f64; 2]) -> [f64; 2] {
    [
        if p[0].is_finite() { p[0] } else { 0.0 },
        if p[1].is_finite() { p[1] } else { 0.0 },
    ]
}

fn default_weight() -> f64 {
    1.0
}

/// Spline solver mode stored in [`SPLINE_MODE_ATTR`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SplineMode {
    #[default]
    Bezier,
    BSpline,
    XSpline,
}

impl SplineMode {
    /// Canonical string token stored in [`SPLINE_MODE_ATTR`].
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bezier => "bezier",
            Self::BSpline => "b_spline",
            Self::XSpline => "x_spline",
        }
    }

    /// Parse a mode string lossily, defaulting unknown values to [`SplineMode::Bezier`].
    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "b_spline" => Self::BSpline,
            "x_spline" => Self::XSpline,
            _ => Self::Bezier,
        }
    }

    /// Default per-point weight for newly created or converted control points.
    pub fn default_weight(self) -> f64 {
        match self {
            Self::BSpline => 1.0,
            Self::XSpline => 0.5,
            Self::Bezier => 0.0,
        }
    }

    /// Valid closed weight interval for this mode.
    pub fn weight_range(self) -> (f64, f64) {
        match self {
            Self::BSpline => (0.0, 1.0),
            Self::XSpline => (-1.0, 1.0),
            Self::Bezier => (0.0, 0.0),
        }
    }
}

/// One spline control point and its solver weight.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SplinePoint {
    pub pos: [f64; 2],
    #[serde(default = "default_weight")]
    pub weight: f64,
}

impl SplinePoint {
    /// Construct a control point.
    pub fn new(pos: [f64; 2], weight: f64) -> Self {
        Self { pos, weight }
    }

    /// Whether both coordinates and the weight are finite numbers.
    pub fn is_finite(self) -> bool {
        self.pos[0].is_finite() && self.pos[1].is_finite() && self.weight.is_finite()
    }

    /// Return a copy with finite coordinates and weight clamped to `[min_w, max_w]`.
    pub fn sanitized(self, min_w: f64, max_w: f64) -> Self {
        Self {
            pos: finite_point(self.pos),
            weight: clamp_finite(self.weight, min_w, max_w),
        }
    }
}

/// One-step unedited snapshot captured during a spline mode switch for lossless round-trip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SplineSnapshot {
    pub mode: SplineMode,
    pub points: Vec<SplinePoint>,
}

/// Control polygon and optional round-trip snapshot stored in [`SPLINE_DATA_ATTR`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SplineControl {
    pub closed: bool,
    pub points: Vec<SplinePoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<SplineSnapshot>,
}

impl SplineControl {
    /// Sanitize all coordinates and clamp weights according to `mode` (and the snapshot's mode).
    pub fn sanitized(&self, mode: SplineMode) -> Self {
        let (min_w, max_w) = mode.weight_range();
        let points = self
            .points
            .iter()
            .map(|pt| pt.sanitized(min_w, max_w))
            .collect();
        let snapshot = self.snapshot.as_ref().map(|snap| {
            let (smin, smax) = snap.mode.weight_range();
            SplineSnapshot {
                mode: snap.mode,
                points: snap
                    .points
                    .iter()
                    .map(|pt| pt.sanitized(smin, smax))
                    .collect(),
            }
        });
        Self {
            closed: self.closed,
            points,
            snapshot,
        }
    }
}

/// Sanitize a [`SplineControl`] for JSON encoding so non-finite floats never fail serialization.
fn sanitize_for_json(c: &SplineControl) -> SplineControl {
    let fix = |pt: &SplinePoint| SplinePoint {
        pos: finite_point(pt.pos),
        weight: if pt.weight.is_finite() {
            pt.weight
        } else {
            0.0
        },
    };
    SplineControl {
        closed: c.closed,
        points: c.points.iter().map(fix).collect(),
        snapshot: c.snapshot.as_ref().map(|snap| SplineSnapshot {
            mode: snap.mode,
            points: snap.points.iter().map(fix).collect(),
        }),
    }
}

/// Serialize a [`SplineControl`] to JSON.
pub fn encode_control(c: &SplineControl) -> String {
    serde_json::to_string(&sanitize_for_json(c)).unwrap_or_default()
}

/// Deserialize a [`SplineControl`] from JSON, returning `None` on malformed input.
pub fn decode_control(s: &str) -> Option<SplineControl> {
    serde_json::from_str::<SplineControl>(s).ok()
}

/// Active [`SplineMode`] of `path` (defaults to [`SplineMode::Bezier`] when absent).
pub fn spline_mode(stage: &Stage, path: &PrimPath) -> SplineMode {
    stage
        .prim(path)
        .and_then(|v| query::static_value(&v, SPLINE_MODE_ATTR))
        .and_then(|v| v.as_str().map(SplineMode::from_str_lossy))
        .unwrap_or(SplineMode::Bezier)
}

/// Decode the [`SplineControl`] stored on `spec` at `time` (if animated) or statically.
/// Between two adjacent non-Hold keyframes with matching point counts and `closed` flags,
/// linearly interpolates each control point's position and weight.
fn decode_from_spec(
    spec: &AttrSpec,
    path_spec: Option<&AttrSpec>,
    time: Option<Time>,
) -> Option<SplineControl> {
    if !spec.is_animated() {
        return spec
            .value
            .as_ref()
            .and_then(Value::as_str)
            .and_then(decode_control);
    }
    let Some(t) = time else {
        return spec
            .value
            .as_ref()
            .or_else(|| spec.keyframes.values().next().map(|k| &k.value))
            .and_then(Value::as_str)
            .and_then(decode_control);
    };
    if let Some(exact) = spec.keyframes.get(&t) {
        return exact.value.as_str().and_then(decode_control);
    }
    let prev = spec.keyframes.range(..t).next_back();
    let next = spec.keyframes.range(t..).next();
    if let (Some((t0, k0)), Some((t1, k1))) = (prev, next)
        && t1.0 > t0.0
    {
        let path_holds = path_spec
            .and_then(|ps| ps.keyframes.get(t0))
            .is_some_and(|pk| pk.interp_out == Interpolation::Hold);
        if k0.interp_out != Interpolation::Hold
            && !path_holds
            && let (Some(c0), Some(c1)) = (
                k0.value.as_str().and_then(decode_control),
                k1.value.as_str().and_then(decode_control),
            )
            && c0.points.len() == c1.points.len()
            && c0.closed == c1.closed
        {
            let span = (t1.0 as i128 - t0.0 as i128) as f64;
            let f = ((t.0 as i128 - t0.0 as i128) as f64 / span).clamp(0.0, 1.0);
            let points = c0
                .points
                .iter()
                .zip(&c1.points)
                .map(|(a, b)| {
                    let pos = finite_point(lerp(finite_point(a.pos), finite_point(b.pos), f));
                    let weight = if a.weight.is_finite() && b.weight.is_finite() {
                        a.weight + (b.weight - a.weight) * f
                    } else {
                        a.weight
                    };
                    SplinePoint::new(pos, weight)
                })
                .collect();
            return Some(SplineControl {
                closed: c0.closed,
                points,
                snapshot: None,
            });
        }
    }
    prev.or_else(|| spec.keyframes.iter().next())
        .map(|(_, k)| &k.value)
        .or(spec.value.as_ref())
        .and_then(Value::as_str)
        .and_then(decode_control)
}

/// Read the [`SplineControl`] of `path` at `time` (or its static value when unanimated or `None`).
pub fn read_control(stage: &Stage, path: &PrimPath, time: Option<Time>) -> Option<SplineControl> {
    let spec = query::attr_spec(stage, path, SPLINE_DATA_ATTR)?;
    let path_spec = query::attr_spec(stage, path, PATH_ATTR);
    decode_from_spec(spec, path_spec, time)
}

// ---------------------------------------------------------------------------
// Nuke-style B-Spline -> exact cubic Bezier
// ---------------------------------------------------------------------------

/// Analytically convert a Nuke-style weighted cubic B-Spline into an equivalent
/// [`BezierPath`] with the same number of vertices and zero approximation error.
pub fn bake_bspline(control: &SplineControl) -> BezierPath {
    let n = control.points.len();
    let closed = control.closed;
    if n == 0 {
        return BezierPath {
            closed,
            ..Default::default()
        };
    }
    if n == 1 {
        return BezierPath {
            vertices: vec![finite_point(control.points[0].pos)],
            in_tangents: vec![[0.0, 0.0]],
            out_tangents: vec![[0.0, 0.0]],
            closed,
            feather: Vec::new(),
        };
    }
    if n == 2 && !closed {
        return BezierPath {
            vertices: vec![
                finite_point(control.points[0].pos),
                finite_point(control.points[1].pos),
            ],
            in_tangents: vec![[0.0, 0.0]; 2],
            out_tangents: vec![[0.0, 0.0]; 2],
            closed: false,
            feather: Vec::new(),
        };
    }

    let mut vertices = Vec::with_capacity(n);
    let mut in_tangents = Vec::with_capacity(n);
    let mut out_tangents = Vec::with_capacity(n);

    for i in 0..n {
        let p_cur = finite_point(control.points[i].pos);
        let is_open_start = !closed && i == 0;
        let is_open_end = !closed && i + 1 == n;
        let w = if is_open_start || is_open_end {
            0.0
        } else {
            clamp_finite(control.points[i].weight, 0.0, 1.0)
        };
        let prev_i = if closed {
            (i + n - 1) % n
        } else {
            i.saturating_sub(1)
        };
        let next_i = if closed {
            (i + 1) % n
        } else {
            (i + 1).min(n - 1)
        };
        let p_prev = finite_point(control.points[prev_i].pos);
        let p_next = finite_point(control.points[next_i].pos);

        let q_minus = add(p_cur, scale(sub(p_prev, p_cur), w / 3.0));
        let q_plus = add(p_cur, scale(sub(p_next, p_cur), w / 3.0));
        let v = scale(add(q_minus, q_plus), 0.5);

        vertices.push(v);
        in_tangents.push(if is_open_start {
            [0.0, 0.0]
        } else {
            sub(q_minus, v)
        });
        out_tangents.push(if is_open_end {
            [0.0, 0.0]
        } else {
            sub(q_plus, v)
        });
    }

    BezierPath {
        vertices,
        in_tangents,
        out_tangents,
        closed,
        feather: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Mocha-style X-Spline (Blanc & Schlick 1995 C2 rational quintic basis)
// ---------------------------------------------------------------------------

fn f_blend(x: f64, p: f64) -> f64 {
    x * x * x * ((10.0 - p) + (2.0 * p - 15.0) * x + (6.0 - p) * x * x)
}

fn f_blend_deriv(x: f64, p: f64) -> f64 {
    x * x * (3.0 * (10.0 - p) + 4.0 * (2.0 * p - 15.0) * x + 5.0 * (6.0 - p) * x * x)
}

fn g_blend(x: f64, q: f64) -> f64 {
    x * (q + x * (q + x * ((8.0 - 9.0 * q) + x * ((-11.0 + 11.0 * q) + x * (4.0 - 4.0 * q)))))
}

fn g_blend_deriv(x: f64, q: f64) -> f64 {
    q + x
        * (2.0 * q
            + x * (3.0 * (8.0 - 9.0 * q)
                + x * (4.0 * (-11.0 + 11.0 * q) + 5.0 * (4.0 - 4.0 * q) * x)))
}

fn h_blend(y: f64, q: f64) -> f64 {
    q * y * y * y * (-3.0 + 5.0 * y - 2.0 * y * y)
}

fn h_blend_deriv(y: f64, q: f64) -> f64 {
    q * y * y * (-9.0 + 20.0 * y - 10.0 * y * y)
}

/// Evaluate the four unnormalized Blanc & Schlick (1995) basis weights and their derivatives
/// with respect to `u` for `(s0, s1, u)`.
fn xspline_weights_and_derivs(s0: f64, s1: f64, u: f64) -> ([f64; 4], [f64; 4]) {
    let p0 = 2.0 * (1.0 + s0) * (1.0 + s0);
    let p1 = 2.0 * (1.0 + s1) * (1.0 + s1);
    let (a0, da0) = if s0 > 0.0 {
        if u < s0 {
            let x = (s0 - u) / (1.0 + s0);
            (f_blend(x, p0), -f_blend_deriv(x, p0) / (1.0 + s0))
        } else {
            (0.0, 0.0)
        }
    } else if s0 < 0.0 {
        let y = 1.0 - u;
        let q = -0.5 * s0;
        (h_blend(y, q), -h_blend_deriv(y, q))
    } else {
        (0.0, 0.0)
    };
    let (a1, da1) = if s1 >= 0.0 {
        let x = (1.0 + s1 - u) / (1.0 + s1);
        (f_blend(x, p1), -f_blend_deriv(x, p1) / (1.0 + s1))
    } else {
        let x = 1.0 - u;
        let q = -0.5 * s1;
        (g_blend(x, q), -g_blend_deriv(x, q))
    };
    let (a2, da2) = if s0 >= 0.0 {
        let x = (u + s0) / (1.0 + s0);
        (f_blend(x, p0), f_blend_deriv(x, p0) / (1.0 + s0))
    } else {
        let q = -0.5 * s0;
        (g_blend(u, q), g_blend_deriv(u, q))
    };
    let (a3, da3) = if s1 > 0.0 {
        if u > 1.0 - s1 {
            let x = (u + s1 - 1.0) / (1.0 + s1);
            (f_blend(x, p1), f_blend_deriv(x, p1) / (1.0 + s1))
        } else {
            (0.0, 0.0)
        }
    } else if s1 < 0.0 {
        let q = -0.5 * s1;
        (h_blend(u, q), h_blend_deriv(u, q))
    } else {
        (0.0, 0.0)
    };
    ([a0, a1, a2, a3], [da0, da1, da2, da3])
}

/// Evaluate the four unnormalized Blanc & Schlick (1995) basis weights for `(s0, s1, u)`.
#[cfg(test)]
fn xspline_weights(s0: f64, s1: f64, u: f64) -> [f64; 4] {
    xspline_weights_and_derivs(s0, s1, u).0
}

/// Evaluate one X-Spline span and its exact analytical derivative `dP/du` for control points
/// `(p0, p1, p2, p3)` and weights `(s0, s1)` on `u` in `[0, 1]`.
pub fn eval_xspline_span_with_deriv(
    p0: P,
    p1: P,
    p2: P,
    p3: P,
    s0: f64,
    s1: f64,
    u: f64,
) -> (P, P) {
    let p0 = finite_point(p0);
    let p1 = finite_point(p1);
    let p2 = finite_point(p2);
    let p3 = finite_point(p3);
    let s0 = clamp_finite(s0, -1.0, 1.0);
    let s1 = clamp_finite(s1, -1.0, 1.0);
    let u = clamp_finite(u, 0.0, 1.0);

    let ([a0, a1, a2, a3], [da0, da1, da2, da3]) = xspline_weights_and_derivs(s0, s1, u);
    let denom = a0 + a1 + a2 + a3;
    if !denom.is_finite() || denom.abs() < 1e-12 {
        return (lerp(p1, p2, u), sub(p2, p1));
    }
    let ddenom = da0 + da1 + da2 + da3;
    let nx = a0 * p0[0] + a1 * p1[0] + a2 * p2[0] + a3 * p3[0];
    let ny = a0 * p0[1] + a1 * p1[1] + a2 * p2[1] + a3 * p3[1];
    let dnx = da0 * p0[0] + da1 * p1[0] + da2 * p2[0] + da3 * p3[0];
    let dny = da0 * p0[1] + da1 * p1[1] + da2 * p2[1] + da3 * p3[1];
    let pos = [nx / denom, ny / denom];
    let deriv = [
        (dnx - pos[0] * ddenom) / denom,
        (dny - pos[1] * ddenom) / denom,
    ];
    (finite_point(pos), finite_point(deriv))
}

/// Evaluate one X-Spline span defined by control points `(p0, p1, p2, p3)` and
/// weights `(s0, s1)` on `u` in `[0, 1]`.
pub fn eval_xspline_span(p0: P, p1: P, p2: P, p3: P, s0: f64, s1: f64, u: f64) -> P {
    eval_xspline_span_with_deriv(p0, p1, p2, p3, s0, s1, u).0
}

fn eval_cubic(b0: P, b1: P, b2: P, b3: P, t: f64) -> P {
    let mt = 1.0 - t;
    let w0 = mt * mt * mt;
    let w1 = 3.0 * mt * mt * t;
    let w2 = 3.0 * mt * t * t;
    let w3 = t * t * t;
    [
        w0 * b0[0] + w1 * b1[0] + w2 * b2[0] + w3 * b3[0],
        w0 * b0[1] + w1 * b1[1] + w2 * b2[1] + w3 * b3[1],
    ]
}

fn fit_xspline_cubic(
    eval: &impl Fn(f64) -> (P, P),
    a: f64,
    b: f64,
    depth: usize,
    out: &mut Vec<[P; 4]>,
) {
    let h = b - a;
    let (q0, d0) = eval(a);
    let (q3, d3) = eval(b);
    let b1 = [q0[0] + (h / 3.0) * d0[0], q0[1] + (h / 3.0) * d0[1]];
    let b2 = [q3[0] - (h / 3.0) * d3[0], q3[1] - (h / 3.0) * d3[1]];
    if depth < XSPLINE_MAX_DEPTH {
        let max_err = [1.0 / 6.0, 1.0 / 3.0, 0.5, 2.0 / 3.0, 5.0 / 6.0]
            .into_iter()
            .map(|t| len(sub(eval_cubic(q0, b1, b2, q3, t), eval(a + h * t).0)))
            .fold(0.0_f64, f64::max);
        if max_err > XSPLINE_FIT_TOLERANCE {
            let mid = 0.5 * (a + b);
            fit_xspline_cubic(eval, a, mid, depth + 1, out);
            fit_xspline_cubic(eval, mid, b, depth + 1, out);
            return;
        }
    }
    out.push([q0, b1, b2, q3]);
}

/// Adaptively bake a Mocha-style X-Spline into a cubic [`BezierPath`].
pub fn bake_xspline(control: &SplineControl) -> BezierPath {
    let n = control.points.len();
    let closed = control.closed;
    if n == 0 {
        return BezierPath {
            closed,
            ..Default::default()
        };
    }
    if n == 1 {
        return BezierPath {
            vertices: vec![finite_point(control.points[0].pos)],
            in_tangents: vec![[0.0, 0.0]],
            out_tangents: vec![[0.0, 0.0]],
            closed,
            feather: Vec::new(),
        };
    }
    if n == 2 && !closed {
        return BezierPath {
            vertices: vec![
                finite_point(control.points[0].pos),
                finite_point(control.points[1].pos),
            ],
            in_tangents: vec![[0.0, 0.0]; 2],
            out_tangents: vec![[0.0, 0.0]; 2],
            closed: false,
            feather: Vec::new(),
        };
    }

    let idx = |i: isize| -> usize {
        if closed {
            i.rem_euclid(n as isize) as usize
        } else {
            i.clamp(0, (n - 1) as isize) as usize
        }
    };
    let span_count = if closed { n } else { n - 1 };
    let mut segments: Vec<[P; 4]> = Vec::with_capacity(span_count);

    for k in 0..span_count {
        let ki = k as isize;
        let i0 = idx(ki - 1);
        let i1 = idx(ki);
        let i2 = idx(ki + 1);
        let i3 = idx(ki + 2);
        let p0 = finite_point(control.points[i0].pos);
        let p1 = finite_point(control.points[i1].pos);
        let p2 = finite_point(control.points[i2].pos);
        let p3 = finite_point(control.points[i3].pos);
        let s0 = if !closed && i1 == 0 {
            0.0
        } else {
            clamp_finite(control.points[i1].weight, -1.0, 1.0)
        };
        let s1 = if !closed && i2 == n - 1 {
            0.0
        } else {
            clamp_finite(control.points[i2].weight, -1.0, 1.0)
        };
        if s0.abs() < XSPLINE_STRAIGHT_EPS && s1.abs() < XSPLINE_STRAIGHT_EPS {
            segments.push([p1, p1, p2, p2]);
        } else {
            fit_xspline_cubic(
                &|u| eval_xspline_span_with_deriv(p0, p1, p2, p3, s0, s1, u),
                0.0,
                1.0,
                0,
                &mut segments,
            );
        }
    }

    let mut vertices = Vec::with_capacity(segments.len() + 1);
    let mut in_tangents = Vec::with_capacity(segments.len() + 1);
    let mut out_tangents = Vec::with_capacity(segments.len() + 1);

    vertices.push(segments[0][0]);
    in_tangents.push([0.0, 0.0]);
    out_tangents.push([0.0, 0.0]);

    for [_, b1, b2, b3] in &segments {
        let last = vertices.len() - 1;
        out_tangents[last] = sub(*b1, vertices[last]);
        vertices.push(*b3);
        in_tangents.push(sub(*b2, *b3));
        out_tangents.push([0.0, 0.0]);
    }

    if closed && vertices.len() > 1 {
        let last_in = in_tangents.pop().unwrap();
        out_tangents.pop();
        vertices.pop();
        in_tangents[0] = last_in;
    }

    BezierPath {
        vertices,
        in_tangents,
        out_tangents,
        closed,
        feather: Vec::new(),
    }
}

/// Bake `control` into a [`BezierPath`] using `mode`.
pub fn bake_to_bezier(mode: SplineMode, control: &SplineControl) -> BezierPath {
    match mode {
        SplineMode::BSpline => bake_bspline(control),
        SplineMode::XSpline => bake_xspline(control),
        SplineMode::Bezier => {
            let n = control.points.len();
            BezierPath {
                vertices: control
                    .points
                    .iter()
                    .map(|pt| finite_point(pt.pos))
                    .collect(),
                in_tangents: vec![[0.0, 0.0]; n],
                out_tangents: vec![[0.0, 0.0]; n],
                closed: control.closed,
                feather: Vec::new(),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Mode conversion, feather remapping, and UI geometry helpers
// ---------------------------------------------------------------------------

/// Convert control points from `from_mode` to `to_mode`, preserving one unedited
/// snapshot so switching back restores the original control points losslessly.
pub fn convert_control(
    from_mode: SplineMode,
    from_control: Option<&SplineControl>,
    current_bezier: &BezierPath,
    to_mode: SplineMode,
) -> SplineControl {
    if to_mode == from_mode {
        return match from_control {
            Some(prev) => prev.sanitized(to_mode),
            None => SplineControl {
                closed: current_bezier.closed,
                points: current_bezier
                    .vertices
                    .iter()
                    .map(|pos| SplinePoint::new(finite_point(*pos), to_mode.default_weight()))
                    .collect(),
                snapshot: None,
            },
        };
    }

    if let Some(prev) = from_control
        && let Some(snap) = &prev.snapshot
        && snap.mode == to_mode
    {
        return SplineControl {
            closed: prev.closed,
            points: snap.points.clone(),
            snapshot: None,
        }
        .sanitized(to_mode);
    }

    let (min_w, max_w) = to_mode.weight_range();
    let (closed, points, snapshot) = match from_control {
        Some(prev) => {
            let snapshot = Some(SplineSnapshot {
                mode: from_mode,
                points: prev.sanitized(from_mode).points,
            });
            let mapped = prev
                .points
                .iter()
                .map(|pt| {
                    let pos = finite_point(pt.pos);
                    let weight = match (from_mode, to_mode) {
                        (SplineMode::BSpline, SplineMode::XSpline) => {
                            clamp_finite(pt.weight, 0.0, 1.0)
                        }
                        (SplineMode::XSpline, SplineMode::BSpline) => {
                            clamp_finite(pt.weight, 0.0, 1.0)
                        }
                        (SplineMode::Bezier, _) => to_mode.default_weight(),
                        (_, SplineMode::Bezier) => 0.0,
                        _ => clamp_finite(pt.weight, min_w, max_w),
                    };
                    SplinePoint::new(pos, weight)
                })
                .collect();
            (prev.closed, mapped, snapshot)
        }
        None => {
            let mapped = current_bezier
                .vertices
                .iter()
                .map(|pos| SplinePoint::new(finite_point(*pos), to_mode.default_weight()))
                .collect();
            (current_bezier.closed, mapped, None)
        }
    };

    SplineControl {
        closed,
        points,
        snapshot,
    }
    .sanitized(to_mode)
}

/// Remap `old`'s variable-width feather points onto `new` by normalized arc-length ratio.
pub fn remap_feathers(old: &BezierPath, new: &BezierPath) -> BezierPath {
    let mut out = new.clone();
    if old.feather.is_empty() {
        out.feather.clear();
        return out;
    }
    let new_segs = path::segment_count(new);
    if new_segs == 0 {
        out.feather.clear();
        return out;
    }
    let old_line = path::polyline(old);
    let new_line = path::polyline(new);
    let old_total = old_line.last().map_or(0.0, |l| l.1);
    let new_total = new_line.last().map_or(0.0, |l| l.1);
    if old_total <= 0.0 || new_total <= 0.0 || old_line.len() < 2 || new_line.len() < 2 {
        out.feather.clear();
        return out;
    }
    let old_max_u = old_line.last().map_or(0.0, |l| l.2);
    let old_len_at = |u: f64| -> f64 {
        let u = clamp_finite(u, 0.0, old_max_u);
        let i = old_line
            .partition_point(|l| l.2 < u)
            .clamp(1, old_line.len() - 1);
        let (a, b) = (old_line[i - 1], old_line[i]);
        let f = if b.2 > a.2 {
            (u - a.2) / (b.2 - a.2)
        } else {
            0.0
        };
        a.1 + (b.1 - a.1) * f
    };
    let new_param_at = |s: f64| -> f64 {
        let s = clamp_finite(s, 0.0, new_total);
        let i = new_line
            .partition_point(|l| l.1 < s)
            .clamp(1, new_line.len() - 1);
        let (a, b) = (new_line[i - 1], new_line[i]);
        let f = if b.1 > a.1 {
            (s - a.1) / (b.1 - a.1)
        } else {
            0.0
        };
        a.2 + (b.2 - a.2) * f
    };

    out.feather = old
        .feather
        .iter()
        .map(|f| {
            let u_old = f64::from(f.segment) + clamp_finite(f.t, 0.0, 1.0);
            let ratio = clamp_finite(old_len_at(u_old) / old_total, 0.0, 1.0);
            let u_new = new_param_at(ratio * new_total);
            let seg = (u_new.floor() as usize).min(new_segs - 1);
            let t = clamp_finite(u_new - seg as f64, 0.0, 1.0);
            FeatherPoint {
                segment: seg as u32,
                t,
                ..*f
            }
        })
        .collect();
    out
}

/// Insert a control point right after `after_index`, clearing any mode-switch snapshot.
pub fn insert_control_point(
    control: &SplineControl,
    after_index: usize,
    pos: [f64; 2],
    weight: f64,
) -> SplineControl {
    let mut out = control.clone();
    let idx = after_index.saturating_add(1).min(out.points.len());
    let w = if weight.is_finite() { weight } else { 0.0 };
    out.points
        .insert(idx, SplinePoint::new(finite_point(pos), w));
    out.snapshot = None;
    out
}

/// Remove the control point at `index` (leaving at least one point), clearing any snapshot.
pub fn remove_control_point(control: &SplineControl, index: usize) -> SplineControl {
    let mut out = control.clone();
    if index < out.points.len() && out.points.len() > 1 {
        out.points.remove(index);
        out.snapshot = None;
    }
    out
}

/// Unit direction vector for a control point's weight handle (inward bisector of its
/// adjacent chords, falling back to a chord normal and then `[0.0, -1.0]`).
pub fn weight_handle_dir(control: &SplineControl, index: usize) -> [f64; 2] {
    let n = control.points.len();
    if n < 2 || index >= n || (!control.closed && (index == 0 || index + 1 == n)) {
        return [0.0, -1.0];
    }
    let prev_i = if control.closed {
        (index + n - 1) % n
    } else {
        index.saturating_sub(1)
    };
    let next_i = if control.closed {
        (index + 1) % n
    } else {
        (index + 1).min(n - 1)
    };
    let curr = finite_point(control.points[index].pos);
    let prev = finite_point(control.points[prev_i].pos);
    let next = finite_point(control.points[next_i].pos);
    let d_prev = normalize(sub(prev, curr));
    let d_next = normalize(sub(next, curr));
    if let (Some(a), Some(b)) = (d_prev, d_next) {
        if let Some(bis) = normalize(add(a, b)) {
            return bis;
        }
        return [-b[1], b[0]];
    }
    if let Some(d) = d_next.or(d_prev) {
        return [-d[1], d[0]];
    }
    [0.0, -1.0]
}

/// Apply a 2D point transform to every control point position, keeping weights and
/// `closed`, guarding non-finite outputs, and clearing any mode-switch snapshot.
pub fn warp_control(control: &SplineControl, warp: impl Fn([f64; 2]) -> [f64; 2]) -> SplineControl {
    SplineControl {
        closed: control.closed,
        points: control
            .points
            .iter()
            .map(|pt| SplinePoint::new(finite_point(warp(finite_point(pt.pos))), pt.weight))
            .collect(),
        snapshot: None,
    }
}

fn bounds_center_size(points: &[P]) -> (P, P) {
    let mut min = [f64::INFINITY, f64::INFINITY];
    let mut max = [f64::NEG_INFINITY, f64::NEG_INFINITY];
    for &raw in points {
        let p = finite_point(raw);
        min[0] = min[0].min(p[0]);
        min[1] = min[1].min(p[1]);
        max[0] = max[0].max(p[0]);
        max[1] = max[1].max(p[1]);
    }
    let center = [(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5];
    let size = [max[0] - min[0], max[1] - min[1]];
    (center, size)
}

fn centroid(points: &[P]) -> P {
    let mut sum = [0.0, 0.0];
    for &raw in points {
        let p = finite_point(raw);
        sum[0] += p[0];
        sum[1] += p[1];
    }
    let inv = 1.0 / points.len() as f64;
    [sum[0] * inv, sum[1] * inv]
}

/// Least-squares 2D affine fit `q ≈ A * p + t` via centered normal equations.
/// Returns `[a00, a01, tx, a10, a11, ty]` when non-degenerate and well-scaled.
fn fit_affine_2d(src: &[P], dst: &[P]) -> Option<[f64; 6]> {
    if src.len() < 3 || src.len() != dst.len() {
        return None;
    }
    let c_src = centroid(src);
    let c_dst = centroid(dst);
    let (mut m00, mut m01, mut m11) = (0.0, 0.0, 0.0);
    let (mut r00, mut r01, mut r10, mut r11) = (0.0, 0.0, 0.0, 0.0);
    for (&sp, &dp) in src.iter().zip(dst) {
        let sp = finite_point(sp);
        let dp = finite_point(dp);
        let (dx, dy) = (sp[0] - c_src[0], sp[1] - c_src[1]);
        let (du, dv) = (dp[0] - c_dst[0], dp[1] - c_dst[1]);
        m00 += dx * dx;
        m01 += dx * dy;
        m11 += dy * dy;
        r00 += dx * du;
        r01 += dy * du;
        r10 += dx * dv;
        r11 += dy * dv;
    }
    let gram_det = m00 * m11 - m01 * m01;
    let trace = m00 + m11;
    if !gram_det.is_finite() || gram_det <= 1e-6 || gram_det <= 1e-6 * trace * trace {
        return None;
    }
    let a00 = (m11 * r00 - m01 * r01) / gram_det;
    let a01 = (-m01 * r00 + m00 * r01) / gram_det;
    let a10 = (m11 * r10 - m01 * r11) / gram_det;
    let a11 = (-m01 * r10 + m00 * r11) / gram_det;
    let det = a00 * a11 - a01 * a10;
    let col0 = a00.hypot(a10);
    let col1 = a01.hypot(a11);
    if !(a00.is_finite()
        && a01.is_finite()
        && a10.is_finite()
        && a11.is_finite()
        && det.is_finite()
        && det.abs() > 1e-6
        && (0.05..=20.0).contains(&col0)
        && (0.05..=20.0).contains(&col1))
    {
        return None;
    }
    let tx = c_dst[0] - (a00 * c_src[0] + a01 * c_src[1]);
    let ty = c_dst[1] - (a10 * c_src[0] + a11 * c_src[1]);
    (tx.is_finite() && ty.is_finite()).then_some([a00, a01, tx, a10, a11, ty])
}

/// Align `control` to a tracked or externally moved `target_path` by fitting a 2D affine
/// transform from the baked vertices (falling back to bbox scale+translate or centroid shift).
pub fn sync_control_to_path(
    mode: SplineMode,
    control: &SplineControl,
    target_path: &BezierPath,
) -> SplineControl {
    let baked = bake_to_bezier(mode, control);
    let src = &baked.vertices;
    let dst = &target_path.vertices;
    if src.is_empty() || dst.is_empty() {
        return control.clone();
    }

    if src.len() == dst.len() {
        let max_dist = src
            .iter()
            .zip(dst)
            .map(|(&a, &b)| len(sub(finite_point(b), finite_point(a))))
            .fold(0.0_f64, f64::max);
        if max_dist <= 1.0 {
            return control.clone();
        }
        if let Some([a00, a01, tx, a10, a11, ty]) = fit_affine_2d(src, dst) {
            return warp_control(control, |p| {
                [a00 * p[0] + a01 * p[1] + tx, a10 * p[0] + a11 * p[1] + ty]
            });
        }
    } else {
        let (sc, ss) = bounds_center_size(src);
        let (dc, ds) = bounds_center_size(dst);
        if (sc[0] - dc[0]).abs() <= 1.0
            && (sc[1] - dc[1]).abs() <= 1.0
            && (ss[0] - ds[0]).abs() <= 1.0
            && (ss[1] - ds[1]).abs() <= 1.0
        {
            return control.clone();
        }
    }

    let (sc, ss) = bounds_center_size(src);
    let (dc, ds) = bounds_center_size(dst);
    if ss[0] > 1e-3 && ss[1] > 1e-3 && ds[0] > 1e-3 && ds[1] > 1e-3 {
        let sx = ds[0] / ss[0];
        let sy = ds[1] / ss[1];
        if (0.05..=20.0).contains(&sx) && (0.05..=20.0).contains(&sy) {
            return warp_control(control, |p| {
                [(p[0] - sc[0]) * sx + dc[0], (p[1] - sc[1]) * sy + dc[1]]
            });
        }
    }

    let shift = sub(centroid(dst), centroid(src));
    warp_control(control, |p| add(p, shift))
}

// ---------------------------------------------------------------------------
// Stage update helpers shared with `path::EditWhole`
// ---------------------------------------------------------------------------

/// Switch `path` back to plain Bezier mode without altering its baked `path` geometry.
pub(crate) fn clear_to_bezier(
    tx: &mut Transaction<'_>,
    path: &PrimPath,
) -> Result<(), CommandError> {
    tx.clear_attr(path, SPLINE_MODE_ATTR)?;
    tx.clear_attr(path, SPLINE_DATA_ATTR)?;
    Ok(())
}

/// Convert `path`'s static value and every keyframe to `to_mode` (preserving feathers).
pub(crate) fn convert_path_mode(
    tx: &mut Transaction<'_>,
    path: &PrimPath,
    to_mode: SplineMode,
) -> Result<(), CommandError> {
    require_path_prim(tx, path)?;
    let from_mode = spline_mode(tx.stage(), path);
    if from_mode == SplineMode::Bezier && to_mode == SplineMode::Bezier {
        return Ok(());
    }
    if to_mode == SplineMode::Bezier {
        return clear_to_bezier(tx, path);
    }

    let mut path_spec = query::attr_spec(tx.stage(), path, PATH_ATTR)
        .cloned()
        .ok_or_else(|| fail(format!("{path} has no path yet")))?;
    let old_data_spec = query::attr_spec(tx.stage(), path, SPLINE_DATA_ATTR).cloned();
    let mut new_data_spec = AttrSpec::default();

    let convert_one = |old_b: &BezierPath, time: Option<Time>| -> (SplineControl, BezierPath) {
        let old_ctrl = if from_mode == SplineMode::Bezier {
            None
        } else {
            let orig_path_spec = query::attr_spec(tx.stage(), path, PATH_ATTR);
            old_data_spec
                .as_ref()
                .and_then(|spec| decode_from_spec(spec, orig_path_spec, time))
        };
        let new_ctrl = convert_control(from_mode, old_ctrl.as_ref(), old_b, to_mode);
        let baked = bake_to_bezier(to_mode, &new_ctrl);
        (new_ctrl, remap_feathers(old_b, &baked))
    };

    if let Some(Value::Bezier(old_b)) = path_spec.value.as_ref() {
        let (new_ctrl, new_b) = convert_one(old_b, None);
        new_data_spec.value = Some(Value::String(encode_control(&new_ctrl)));
        path_spec.value = Some(Value::Bezier(new_b.into()));
    }
    for (t, key) in &mut path_spec.keyframes {
        if let Value::Bezier(old_b) = &key.value {
            let (new_ctrl, new_b) = convert_one(old_b, Some(*t));
            new_data_spec
                .keyframes
                .insert(*t, Keyframe::hold(Value::String(encode_control(&new_ctrl))));
            key.value = Value::Bezier(new_b.into());
        }
    }

    if is_roto_bezier(tx.stage(), path) {
        set(tx, path, ROTO_BEZIER_ATTR, Value::Bool(false))?;
    }
    set(
        tx,
        path,
        SPLINE_MODE_ATTR,
        Value::String(to_mode.as_str().into()),
    )?;
    write_attr(tx, path, SPLINE_DATA_ATTR, new_data_spec)?;
    write_attr(tx, path, PATH_ATTR, path_spec)
}

/// Update `closed` on a B-Spline / X-Spline path across its static value and all keyframes.
pub(crate) fn set_path_closed(
    tx: &mut Transaction<'_>,
    path: &PrimPath,
    mode: SplineMode,
    closed: bool,
) -> Result<(), CommandError> {
    require_path_prim(tx, path)?;
    let mut path_spec = query::attr_spec(tx.stage(), path, PATH_ATTR)
        .cloned()
        .ok_or_else(|| fail(format!("{path} has no path yet")))?;
    let old_data_spec = query::attr_spec(tx.stage(), path, SPLINE_DATA_ATTR).cloned();
    let mut new_data_spec = old_data_spec.clone().unwrap_or_default();
    let mut wrote_data = false;

    let update_one =
        |old_b: &BezierPath, time: Option<Time>| -> (Option<SplineControl>, BezierPath) {
            let orig_path_spec = query::attr_spec(tx.stage(), path, PATH_ATTR);
            let ctrl = old_data_spec
                .as_ref()
                .and_then(|spec| decode_from_spec(spec, orig_path_spec, time));
            if let Some(mut ctrl) = ctrl {
                ctrl.closed = closed;
                let baked = bake_to_bezier(mode, &ctrl);
                (Some(ctrl), remap_feathers(old_b, &baked))
            } else {
                let mut b = old_b.clone();
                b.closed = closed;
                (None, b)
            }
        };

    if let Some(Value::Bezier(old_b)) = path_spec.value.as_ref() {
        let (ctrl, new_b) = update_one(old_b, None);
        if let Some(ctrl) = ctrl {
            new_data_spec.value = Some(Value::String(encode_control(&ctrl)));
            wrote_data = true;
        }
        path_spec.value = Some(Value::Bezier(new_b.into()));
    }
    for (t, key) in &mut path_spec.keyframes {
        if let Value::Bezier(old_b) = &key.value {
            let (ctrl, new_b) = update_one(old_b, Some(*t));
            if let Some(ctrl) = ctrl {
                new_data_spec
                    .keyframes
                    .insert(*t, Keyframe::hold(Value::String(encode_control(&ctrl))));
                wrote_data = true;
            }
            key.value = Value::Bezier(new_b.into());
        }
    }

    if wrote_data {
        write_attr(tx, path, SPLINE_DATA_ATTR, new_data_spec)?;
    }
    write_attr(tx, path, PATH_ATTR, path_spec)
}

/// Rotate a closed control polygon to start at `index`, or keep/reverse an open one at its ends.
fn control_with_first_vertex(
    control: &SplineControl,
    index: usize,
) -> Result<SplineControl, CommandError> {
    let n = control.points.len();
    if index >= n {
        return Err(fail(format!("the path has no vertex {index}")));
    }
    let points = if !control.closed {
        match index {
            0 => control.points.clone(),
            i if i + 1 == n => control.points.iter().rev().copied().collect(),
            _ => return Err(fail("an open path starts at one of its ends")),
        }
    } else {
        control.points[index..]
            .iter()
            .chain(&control.points[..index])
            .copied()
            .collect()
    };
    Ok(SplineControl {
        closed: control.closed,
        points,
        snapshot: None,
    })
}

/// Sync `FirstVertex` across the static value and all keyframes of a B-Spline / X-Spline path.
pub(crate) fn set_first_vertex(
    tx: &mut Transaction<'_>,
    path: &PrimPath,
    mode: SplineMode,
    index: usize,
) -> Result<(), CommandError> {
    require_path_prim(tx, path)?;
    let mut path_spec = query::attr_spec(tx.stage(), path, PATH_ATTR)
        .cloned()
        .ok_or_else(|| fail(format!("{path} has no path yet")))?;
    let old_data_spec = query::attr_spec(tx.stage(), path, SPLINE_DATA_ATTR).cloned();
    let mut new_data_spec = old_data_spec.clone().unwrap_or_default();
    let mut wrote_data = false;

    let update_one = |old_b: &BezierPath,
                      time: Option<Time>|
     -> Result<(Option<SplineControl>, BezierPath), CommandError> {
        let orig_path_spec = query::attr_spec(tx.stage(), path, PATH_ATTR);
        let ctrl = old_data_spec
            .as_ref()
            .and_then(|spec| decode_from_spec(spec, orig_path_spec, time));
        if let Some(ctrl) = ctrl {
            let next = control_with_first_vertex(&ctrl, index)?;
            let baked = bake_to_bezier(mode, &next);
            Ok((Some(next), remap_feathers(old_b, &baked)))
        } else {
            Ok((None, path::with_first_vertex(old_b, index)?))
        }
    };

    if path_spec.is_animated() {
        for (t, key) in &mut path_spec.keyframes {
            if let Value::Bezier(old_b) = &key.value {
                let (ctrl, new_b) = update_one(old_b, Some(*t))?;
                if let Some(ctrl) = ctrl {
                    new_data_spec
                        .keyframes
                        .insert(*t, Keyframe::hold(Value::String(encode_control(&ctrl))));
                    wrote_data = true;
                }
                key.value = Value::Bezier(new_b.into());
            }
        }
    } else if let Some(Value::Bezier(old_b)) = path_spec.value.as_ref() {
        let (ctrl, new_b) = update_one(old_b, None)?;
        if let Some(ctrl) = ctrl {
            new_data_spec.value = Some(Value::String(encode_control(&ctrl)));
            wrote_data = true;
        }
        path_spec.value = Some(Value::Bezier(new_b.into()));
    }

    if wrote_data {
        write_attr(tx, path, SPLINE_DATA_ATTR, new_data_spec)?;
    }
    write_attr(tx, path, PATH_ATTR, path_spec)
}

// ---------------------------------------------------------------------------
// Command: spline.set_points
// ---------------------------------------------------------------------------

pub struct SetSpline;

#[derive(Deserialize, JsonSchema)]
pub struct SetSplineParams {
    /// The mask or shape Path prim.
    pub path: PrimPath,
    /// Keyframe time in flicks (layer time) when the path is animated.
    #[serde(default)]
    pub time: Option<Time>,
    /// Spline solver mode (`bezier`, `b_spline`, or `x_spline`).
    pub mode: SplineMode,
    /// Control polygon and closed flag. Editing clears any mode-switch snapshot.
    pub control: SplineControl,
}

impl Command for SetSpline {
    type Params = SetSplineParams;
    type Output = ();
    const ID: &'static str = "spline.set_points";
    const TITLE: &'static str = "Edit Spline";
    const DESCRIPTION: &'static str = "Replace the control points and solver mode of a mask path or shape Path (`b_spline`, `x_spline`, or `bezier`), baking the curve into `path` while remapping feather points by arc length.";

    fn run(&self, tx: &mut Transaction<'_>, p: Self::Params) -> Result<(), CommandError> {
        require_path_prim(tx, &p.path)?;
        if p.control.points.is_empty() {
            return Err(fail("a spline needs at least one control point"));
        }

        let key_time = p.time.unwrap_or(Time::ZERO);
        let mut control = p.control.sanitized(p.mode);
        control.snapshot = None;

        let is_mask = tx
            .stage()
            .prim(&p.path)
            .and_then(|v| v.prim_type().cloned())
            == Some(PrimType::MASK);
        let path_spec = query::attr_spec(tx.stage(), &p.path, PATH_ATTR).cloned();
        let path_animated = path_spec.as_ref().is_some_and(AttrSpec::is_animated);
        let old_bezier = match query::sample_attr(tx.stage(), &p.path, PATH_ATTR, key_time) {
            Some(Value::Bezier(b)) => Some(b),
            _ => None,
        };
        let was_open = old_bezier.as_ref().is_some_and(|b| !b.closed);
        let mode_none = tx
            .stage()
            .prim(&p.path)
            .and_then(|v| query::static_value(&v, "mode"))
            .and_then(|v| v.as_str().map(str::to_owned))
            .as_deref()
            == Some("none");
        let closes = is_mask
            && was_open
            && control.closed
            && mode_none
            && !crate::text_path::is_path(tx.stage(), &p.path);

        let baked = bake_to_bezier(p.mode, &control);
        let shape = match old_bezier.as_deref() {
            Some(old) => remap_feathers(old, &baked),
            None => baked,
        };

        if p.mode == SplineMode::Bezier {
            clear_to_bezier(tx, &p.path)?;
        } else {
            set(
                tx,
                &p.path,
                SPLINE_MODE_ATTR,
                Value::String(p.mode.as_str().into()),
            )?;
            if is_roto_bezier(tx.stage(), &p.path) {
                set(tx, &p.path, ROTO_BEZIER_ATTR, Value::Bool(false))?;
            }
            let encoded = Value::String(encode_control(&control));
            if path_animated {
                let mut data_spec = query::attr_spec(tx.stage(), &p.path, SPLINE_DATA_ATTR)
                    .cloned()
                    .unwrap_or_default();
                if data_spec.keyframes.is_empty()
                    && let Some(prev_static) = data_spec.value.clone()
                    && let Some(ps) = path_spec.as_ref()
                {
                    for &t in ps.keyframes.keys() {
                        if t != key_time {
                            data_spec
                                .keyframes
                                .insert(t, Keyframe::linear(prev_static.clone()));
                        }
                    }
                }
                if let Some(near) =
                    query::key_near(tx.stage(), &p.path, &data_spec.keyframes, key_time)
                    && near != key_time
                {
                    data_spec.keyframes.remove(&near);
                }
                data_spec
                    .keyframes
                    .insert(key_time, Keyframe::linear(encoded));
                write_attr(tx, &p.path, SPLINE_DATA_ATTR, data_spec)?;
            } else {
                SetAt.run(
                    tx,
                    SetAtParams {
                        auto_key: false,
                        path: p.path.clone(),
                        attr: SPLINE_DATA_ATTR.into(),
                        time: key_time,
                        value: encoded,
                        exact: false,
                    },
                )?;
            }
        }

        let path = p.path.clone();
        SetAt.run(
            tx,
            SetAtParams {
                auto_key: false,
                path: p.path,
                attr: PATH_ATTR.into(),
                time: key_time,
                value: Value::Bezier(shape.into()),
                exact: false,
            },
        )?;

        if closes {
            set(tx, &path, "mode", Value::Enum("add".into()))?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use bae_model::{AuthorId, CommandRegistry};
    use serde_json::{Value as Json, json};

    fn uniform_bspline_eval(p0: P, p1: P, p2: P, p3: P, t: f64) -> P {
        let t2 = t * t;
        let t3 = t2 * t;
        let b0 = (-t3 + 3.0 * t2 - 3.0 * t + 1.0) / 6.0;
        let b1 = (3.0 * t3 - 6.0 * t2 + 4.0) / 6.0;
        let b2 = (-3.0 * t3 + 3.0 * t2 + 3.0 * t + 1.0) / 6.0;
        let b3 = t3 / 6.0;
        [
            b0 * p0[0] + b1 * p1[0] + b2 * p2[0] + b3 * p3[0],
            b0 * p0[1] + b1 * p1[1] + b2 * p2[1] + b3 * p3[1],
        ]
    }

    fn ctrl(closed: bool, pts: &[(f64, f64, f64)]) -> SplineControl {
        SplineControl {
            closed,
            points: pts
                .iter()
                .map(|&(x, y, w)| SplinePoint::new([x, y], w))
                .collect(),
            snapshot: None,
        }
    }

    fn test_fx() -> (Stage, CommandRegistry, AuthorId, PrimPath, PrimPath) {
        let mut reg = CommandRegistry::with_builtins();
        crate::register_commands(&mut reg);
        let mut stage = Stage::new();
        let author = AuthorId::new("user:test").unwrap();
        let comp: PrimPath = reg
            .execute(
                &mut stage,
                &author,
                "comp.create",
                json!({"width": 1920, "height": 1080, "fps": 30}),
            )
            .unwrap()
            .output["path"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let layer: PrimPath = reg
            .execute(
                &mut stage,
                &author,
                "layer.create",
                json!({"comp": comp, "kind": "solid"}),
            )
            .unwrap()
            .output["path"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let mask: PrimPath = reg
            .execute(
                &mut stage,
                &author,
                "mask.create",
                json!({
                    "layer": layer,
                    "kind": "path",
                    "path": {
                        "vertices": [[0.0, 0.0], [100.0, 0.0], [100.0, 100.0]],
                        "in_tangents": [[0.0, 0.0], [0.0, 0.0], [0.0, 0.0]],
                        "out_tangents": [[0.0, 0.0], [0.0, 0.0], [0.0, 0.0]],
                        "closed": false
                    },
                    "mode": "none"
                }),
            )
            .unwrap()
            .output["mask"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        (stage, reg, author, layer, mask)
    }

    fn run(
        stage: &mut Stage,
        reg: &CommandRegistry,
        author: &AuthorId,
        id: &str,
        params: Json,
    ) -> Json {
        reg.execute(stage, author, id, params)
            .unwrap_or_else(|e| panic!("{id}: {e}"))
            .output
    }

    #[test]
    fn bspline_matches_uniform_cubic_bspline_exactly() {
        let c = ctrl(
            true,
            &[
                (10.0, 20.0, 1.0),
                (140.0, 0.0, 1.0),
                (180.0, 120.0, 1.0),
                (60.0, 160.0, 1.0),
                (-20.0, 90.0, 1.0),
            ],
        );
        let baked = bake_bspline(&c);
        assert_eq!(baked.vertices.len(), c.points.len());
        assert!(baked.closed);
        assert!(baked.is_consistent());
        let n = c.points.len();
        for seg in 0..n {
            let p0 = c.points[(seg + n - 1) % n].pos;
            let p1 = c.points[seg].pos;
            let p2 = c.points[(seg + 1) % n].pos;
            let p3 = c.points[(seg + 2) % n].pos;
            for step in 0..=20 {
                let t = step as f64 / 20.0;
                let got = path::point_at(&baked, seg, t);
                let want = uniform_bspline_eval(p0, p1, p2, p3, t);
                assert!(
                    len(sub(got, want)) < 1e-9,
                    "seg {seg} t {t}: got {got:?} want {want:?}"
                );
            }
        }
    }

    #[test]
    fn bspline_sharp_corners_and_small_counts() {
        assert!(bake_bspline(&ctrl(false, &[])).vertices.is_empty());
        assert_eq!(
            bake_bspline(&ctrl(false, &[(5.0, 6.0, 1.0)])).vertices,
            vec![[5.0, 6.0]]
        );
        let two = bake_bspline(&ctrl(false, &[(0.0, 0.0, 1.0), (50.0, 20.0, 1.0)]));
        assert_eq!(two.vertices, vec![[0.0, 0.0], [50.0, 20.0]]);
        assert!(path::is_corner(&two, 0) && path::is_corner(&two, 1));

        let open3 = bake_bspline(&ctrl(
            false,
            &[(0.0, 0.0, 1.0), (50.0, 100.0, 0.0), (100.0, 0.0, 1.0)],
        ));
        assert_eq!(
            open3.vertices,
            vec![[0.0, 0.0], [50.0, 100.0], [100.0, 0.0]]
        );
        assert!((0..3).all(|i| path::is_corner(&open3, i)));

        let closed3 = bake_bspline(&ctrl(
            true,
            &[(0.0, 0.0, 0.0), (100.0, 0.0, 1.0), (50.0, 80.0, 0.5)],
        ));
        assert_eq!(closed3.vertices[0], [0.0, 0.0]);
        assert!(path::is_corner(&closed3, 0));
        assert!(!path::is_corner(&closed3, 1));
        assert!(!path::is_corner(&closed3, 2));
    }

    #[test]
    fn xspline_c2_continuity_interpolation_and_corners() {
        let pts = [
            [0.0, 0.0],
            [80.0, -40.0],
            [160.0, 60.0],
            [240.0, -20.0],
            [320.0, 80.0],
        ];
        // Negative weights interpolate control points exactly.
        for s in [-1.0, -0.6, -0.25, 0.0] {
            let start = eval_xspline_span(pts[0], pts[1], pts[2], pts[3], s, -0.5, 0.0);
            assert!(len(sub(start, pts[1])) < 1e-12, "s={s}: {start:?}");
            let end = eval_xspline_span(pts[0], pts[1], pts[2], pts[3], -0.5, s, 1.0);
            assert!(len(sub(end, pts[2])) < 1e-12, "s={s}: {end:?}");
        }

        // Numerical C2 continuity check across an interior knot for mixed weights.
        for &(s_mid, s_l, s_r) in &[
            (-0.7, 0.8, 0.4),
            (0.6, -0.5, 0.9),
            (-0.3, -0.8, -0.4),
            (0.5, 0.5, 0.5),
        ] {
            let h = 1e-4;
            let left = |u: f64| eval_xspline_span(pts[0], pts[1], pts[2], pts[3], s_l, s_mid, u);
            let right = |u: f64| eval_xspline_span(pts[1], pts[2], pts[3], pts[4], s_mid, s_r, u);
            let p_l = left(1.0);
            let p_r = right(0.0);
            assert!(len(sub(p_l, p_r)) < 1e-10);
            let d1_l = scale(sub(left(1.0), left(1.0 - h)), 1.0 / h);
            let d1_r = scale(sub(right(h), right(0.0)), 1.0 / h);
            assert!(
                len(sub(d1_l, d1_r)) < 0.1,
                "C1 gap s={s_mid}: {d1_l:?} vs {d1_r:?}"
            );
            let d2_l = scale(
                sub(
                    add(left(1.0), left(1.0 - 2.0 * h)),
                    scale(left(1.0 - h), 2.0),
                ),
                1.0 / (h * h),
            );
            let d2_r = scale(
                sub(add(right(2.0 * h), right(0.0)), scale(right(h), 2.0)),
                1.0 / (h * h),
            );
            assert!(
                len(sub(d2_l, d2_r)) < 2.0,
                "C2 gap s={s_mid}: {d2_l:?} vs {d2_r:?}"
            );
        }

        // Zero-weight span stays an exact straight corner segment.
        let corner = bake_xspline(&ctrl(
            true,
            &[
                (0.0, 0.0, 0.0),
                (100.0, 0.0, 0.0),
                (100.0, 100.0, 0.8),
                (0.0, 100.0, -0.5),
            ],
        ));
        assert_eq!(corner.vertices[0], [0.0, 0.0]);
        assert_eq!(corner.vertices[1], [100.0, 0.0]);
        assert_eq!(corner.out_tangents[0], [0.0, 0.0]);
        assert_eq!(corner.in_tangents[1], [0.0, 0.0]);
    }

    #[test]
    fn xspline_denominator_positive_nan_safe_and_fit_accuracy() {
        for si in -10..=10 {
            let s0 = si as f64 / 10.0;
            for sj in -10..=10 {
                let s1 = sj as f64 / 10.0;
                for ui in 0..=20 {
                    let u = ui as f64 / 20.0;
                    let w = xspline_weights(s0, s1, u);
                    let denom: f64 = w.iter().sum();
                    assert!(
                        denom.is_finite() && denom > 0.0,
                        "s0={s0} s1={s1} u={u} denom={denom}"
                    );
                }
            }
        }

        let nan_pt = eval_xspline_span(
            [f64::NAN, 0.0],
            [10.0, f64::INFINITY],
            [20.0, f64::NEG_INFINITY],
            [30.0, 40.0],
            f64::NAN,
            f64::INFINITY,
            f64::NAN,
        );
        assert!(nan_pt[0].is_finite() && nan_pt[1].is_finite());

        let c = ctrl(
            true,
            &[
                (0.0, 0.0, -0.8),
                (180.0, -60.0, 0.9),
                (260.0, 140.0, -0.4),
                (60.0, 210.0, 0.7),
            ],
        );
        let baked = bake_xspline(&c);
        assert!(baked.closed && baked.is_consistent());
        let n = c.points.len();
        // Verify every sampled point on the exact X-Spline is within 0.2 px of the baked Bezier.
        let mut cursor = 0usize;
        let segs = path::segment_count(&baked);
        for k in 0..n {
            let p0 = c.points[(k + n - 1) % n].pos;
            let p1 = c.points[k].pos;
            let p2 = c.points[(k + 1) % n].pos;
            let p3 = c.points[(k + 2) % n].pos;
            let s0 = c.points[k].weight;
            let s1 = c.points[(k + 1) % n].weight;
            // Collect baked segments belonging to span k by advancing until end matches p_next.
            let span_end = eval_xspline_span(p0, p1, p2, p3, s0, s1, 1.0);
            let mut local = Vec::new();
            while cursor < segs {
                let s = path::segment(&baked, cursor);
                local.push(s);
                cursor += 1;
                if len(sub(s[3], span_end)) < 1e-9 {
                    break;
                }
            }
            assert!(!local.is_empty());
            for step in 0..=40 {
                let u = step as f64 / 40.0;
                let exact = eval_xspline_span(p0, p1, p2, p3, s0, s1, u);
                let dist = local
                    .iter()
                    .flat_map(|seg| {
                        (0..=40).map(move |j| {
                            let t = j as f64 / 40.0;
                            len(sub(eval_cubic(seg[0], seg[1], seg[2], seg[3], t), exact))
                        })
                    })
                    .fold(f64::INFINITY, f64::min);
                assert!(dist < 0.2, "span {k} u {u}: deviation {dist}");
            }
        }
        assert_eq!(cursor, segs);
    }

    #[test]
    fn xspline_analytical_derivative_matches_finite_differences() {
        let p0 = [10.0, 20.0];
        let p1 = [90.0, -30.0];
        let p2 = [210.0, 140.0];
        let p3 = [300.0, 60.0];
        let weight_pairs = [
            (0.5, 0.5),
            (1.0, 1.0),
            (-0.5, -0.5),
            (-1.0, -1.0),
            (0.0, 0.0),
            (0.5, -0.5),
            (-0.5, 0.5),
            (0.0, 0.7),
            (0.7, 0.0),
            (1.0, -1.0),
            (-0.8, 0.0),
        ];
        let eps = 1e-6;
        for (s0, s1) in weight_pairs {
            for ui in 0..=10 {
                let u = ui as f64 / 10.0;
                let (pos, deriv) = eval_xspline_span_with_deriv(p0, p1, p2, p3, s0, s1, u);
                assert!(pos[0].is_finite() && pos[1].is_finite());
                assert!(deriv[0].is_finite() && deriv[1].is_finite());
                let fd = if u == 0.0 {
                    scale(
                        sub(eval_xspline_span(p0, p1, p2, p3, s0, s1, eps), pos),
                        1.0 / eps,
                    )
                } else if u == 1.0 {
                    scale(
                        sub(pos, eval_xspline_span(p0, p1, p2, p3, s0, s1, 1.0 - eps)),
                        1.0 / eps,
                    )
                } else {
                    scale(
                        sub(
                            eval_xspline_span(p0, p1, p2, p3, s0, s1, u + eps),
                            eval_xspline_span(p0, p1, p2, p3, s0, s1, u - eps),
                        ),
                        1.0 / (2.0 * eps),
                    )
                };
                let err = len(sub(deriv, fd));
                assert!(
                    err < 1e-3,
                    "s0={s0} s1={s1} u={u}: deriv={deriv:?} fd={fd:?} err={err}"
                );
            }
        }
    }

    #[test]
    fn xspline_hermite_bake_preserves_g1_continuity_and_crisp_corners() {
        let base_pts = [
            (0.0, 0.0),
            (220.0, 0.0),
            (220.0, 90.0),
            (100.0, 90.0),
            (100.0, 200.0),
            (0.0, 200.0),
        ];
        let weight_sets: &[(&str, [f64; 6])] = &[
            ("positive", [0.6, 0.5, 0.7, 0.5, 0.8, 0.4]),
            ("negative", [-0.5, -0.8, -0.4, -0.7, -0.6, -0.5]),
            ("mixed", [0.7, -0.6, 0.5, -0.8, 0.6, -0.4]),
        ];

        for (label, weights) in weight_sets {
            let pts: Vec<(f64, f64, f64)> = base_pts
                .iter()
                .zip(weights)
                .map(|(&(x, y), &w)| (x, y, w))
                .collect();
            let c = ctrl(true, &pts);
            let baked = bake_xspline(&c);
            assert!(baked.closed && baked.is_consistent());
            assert!(
                baked.vertices.len() > c.points.len(),
                "{label}: expected adaptive subdivision"
            );

            // Every vertex (span junctions and subdivided interior junctions) is strictly G1.
            for i in 0..baked.vertices.len() {
                let ui = normalize(baked.in_tangents[i])
                    .unwrap_or_else(|| panic!("{label} vertex {i} missing in_tangent"));
                let uo = normalize(baked.out_tangents[i])
                    .unwrap_or_else(|| panic!("{label} vertex {i} missing out_tangent"));
                let dot = ui[0] * uo[0] + ui[1] * uo[1];
                assert!(
                    dot < -0.999999,
                    "{label} vertex {i} tangent kink: dot={dot} in={ui:?} out={uo:?}"
                );
            }

            // Every span stays within XSPLINE_FIT_TOLERANCE of the analytical X-Spline.
            let n = c.points.len();
            let segs = path::segment_count(&baked);
            let mut cursor = 0usize;
            for k in 0..n {
                let p0 = c.points[(k + n - 1) % n].pos;
                let p1 = c.points[k].pos;
                let p2 = c.points[(k + 1) % n].pos;
                let p3 = c.points[(k + 2) % n].pos;
                let s0 = c.points[k].weight;
                let s1 = c.points[(k + 1) % n].weight;
                let span_end = eval_xspline_span(p0, p1, p2, p3, s0, s1, 1.0);
                let mut local = Vec::new();
                while cursor < segs {
                    let s = path::segment(&baked, cursor);
                    local.push(s);
                    cursor += 1;
                    if len(sub(s[3], span_end)) < 1e-9 {
                        break;
                    }
                }
                assert!(!local.is_empty(), "{label} span {k} empty");
                for step in 0..=40 {
                    let u = step as f64 / 40.0;
                    let exact = eval_xspline_span(p0, p1, p2, p3, s0, s1, u);
                    let dist = local
                        .iter()
                        .flat_map(|seg| {
                            (0..=40).map(move |j| {
                                let t = j as f64 / 40.0;
                                len(sub(eval_cubic(seg[0], seg[1], seg[2], seg[3], t), exact))
                            })
                        })
                        .fold(f64::INFINITY, f64::min);
                    assert!(
                        dist <= XSPLINE_FIT_TOLERANCE,
                        "{label} span {k} u={u}: dist={dist}"
                    );
                }
            }
            assert_eq!(cursor, segs);
        }

        // Corner vertex (weight == 0.0) stays crisp with finite coordinates and zero tangents.
        let corner_ctrl = ctrl(
            true,
            &[
                (0.0, 0.0, 0.0),
                (220.0, 0.0, 0.6),
                (220.0, 90.0, -0.5),
                (100.0, 90.0, 0.0),
                (100.0, 200.0, 0.7),
                (0.0, 200.0, -0.4),
            ],
        );
        let corner_baked = bake_xspline(&corner_ctrl);
        assert!(corner_baked.is_consistent());
        for (i, v) in corner_baked.vertices.iter().enumerate() {
            assert!(v[0].is_finite() && v[1].is_finite());
            assert!(corner_baked.in_tangents[i].iter().all(|c| c.is_finite()));
            assert!(corner_baked.out_tangents[i].iter().all(|c| c.is_finite()));
        }
        for target in [[0.0, 0.0], [100.0, 90.0]] {
            let idx = corner_baked
                .vertices
                .iter()
                .position(|v| len(sub(*v, target)) < 1e-9)
                .unwrap_or_else(|| panic!("missing corner vertex {target:?}"));
            assert_eq!(corner_baked.in_tangents[idx], [0.0, 0.0]);
            assert_eq!(corner_baked.out_tangents[idx], [0.0, 0.0]);
        }
    }

    #[test]
    fn feather_remapping_preserves_normalized_arc_length_and_metadata() {
        let mut old = BezierPath {
            vertices: vec![[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]],
            in_tangents: vec![[0.0, 0.0]; 4],
            out_tangents: vec![[0.0, 0.0]; 4],
            closed: true,
            feather: vec![FeatherPoint {
                segment: 2,
                t: 0.25,
                radius: 18.0,
                tension: 0.6,
                hold: true,
                inner: true,
                corner_angle: 12.5,
            }],
        };
        let target = bake_bspline(&ctrl(
            true,
            &[
                (0.0, 0.0, 0.8),
                (200.0, 0.0, 0.8),
                (200.0, 200.0, 0.8),
                (0.0, 200.0, 0.8),
            ],
        ));
        let remapped = remap_feathers(&old, &target);
        assert_eq!(remapped.feather.len(), 1);
        let f = remapped.feather[0];
        assert_eq!(
            (f.radius, f.tension, f.hold, f.inner, f.corner_angle),
            (18.0, 0.6, true, true, 12.5)
        );
        let ratio_at = |p: &BezierPath, u: f64| -> f64 {
            let line = path::polyline(p);
            let total = line.last().unwrap().1;
            let i = line.partition_point(|l| l.2 < u).clamp(1, line.len() - 1);
            let (a, b) = (line[i - 1], line[i]);
            let frac = if b.2 > a.2 {
                (u - a.2) / (b.2 - a.2)
            } else {
                0.0
            };
            (a.1 + (b.1 - a.1) * frac) / total
        };
        let old_ratio = ratio_at(&old, 2.25);
        let new_ratio = ratio_at(&remapped, f64::from(f.segment) + f.t);
        assert!(
            (old_ratio - new_ratio).abs() < 1e-4,
            "{old_ratio} vs {new_ratio}"
        );
        // On a straight zero-tangent segment, t=0.25 maps to cubic Hermite 3t^2 - 2t^3 = 0.15625.
        assert!((old_ratio - (2.0 + 0.15625) / 4.0).abs() < 1e-4);

        // Degenerate target clears feather points safely.
        let single = bake_bspline(&ctrl(false, &[(0.0, 0.0, 1.0)]));
        assert!(remap_feathers(&old, &single).feather.is_empty());
        old.feather.clear();
        assert!(remap_feathers(&old, &target).feather.is_empty());
    }

    #[test]
    fn snapshot_round_trip_restores_unedited_points_and_edit_clears_snapshot() {
        let orig = ctrl(
            true,
            &[(0.0, 0.0, 0.25), (120.0, 0.0, 0.9), (60.0, 90.0, 0.6)],
        );
        let dummy = bake_bspline(&orig);
        let to_x = convert_control(
            SplineMode::BSpline,
            Some(&orig),
            &dummy,
            SplineMode::XSpline,
        );
        assert_eq!(
            to_x.points.iter().map(|p| p.weight).collect::<Vec<_>>(),
            vec![0.25, 0.9, 0.6]
        );
        assert!(to_x.snapshot.is_some());
        let back_to_b = convert_control(
            SplineMode::XSpline,
            Some(&to_x),
            &dummy,
            SplineMode::BSpline,
        );
        assert_eq!(back_to_b, orig);

        let edited = insert_control_point(&to_x, 0, [60.0, -10.0], -0.5);
        assert!(edited.snapshot.is_none());
        let removed = remove_control_point(&edited, 1);
        assert_eq!(removed.points.len(), 3);
        let dir = weight_handle_dir(&orig, 1);
        assert!((len(dir) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn commands_undo_redo_auto_add_and_leave_legacy_bezier_clean() {
        let (mut stage, reg, author, _layer, mask) = test_fx();

        // Standard Bezier edits never write bae:spline_*.
        assert_eq!(spline_mode(&stage, &mask), SplineMode::Bezier);
        assert!(query::attr_spec(&stage, &mask, SPLINE_MODE_ATTR).is_none());
        assert!(query::attr_spec(&stage, &mask, SPLINE_DATA_ATTR).is_none());
        run(
            &mut stage,
            &reg,
            &author,
            "path.edit_whole",
            json!({"paths": [mask], "edit": "closed", "closed": false}),
        );
        assert!(query::attr_spec(&stage, &mask, SPLINE_MODE_ATTR).is_none());
        assert!(query::attr_spec(&stage, &mask, SPLINE_DATA_ATTR).is_none());

        // SetSpline closes open mask with mode "none" -> auto-promotes to "add".
        let b_ctrl = ctrl(
            true,
            &[
                (0.0, 0.0, 0.8),
                (120.0, 0.0, 0.3),
                (120.0, 120.0, 1.0),
                (0.0, 120.0, 0.0),
            ],
        );
        run(
            &mut stage,
            &reg,
            &author,
            "spline.set_points",
            json!({"path": mask, "mode": "b_spline", "control": b_ctrl}),
        );
        assert_eq!(spline_mode(&stage, &mask), SplineMode::BSpline);
        assert_eq!(read_control(&stage, &mask, None), Some(b_ctrl.clone()));
        assert_eq!(
            query::static_value(&stage.prim(&mask).unwrap(), "mode"),
            Some(Value::Enum("add".into()))
        );
        assert_eq!(
            query::static_value(&stage.prim(&mask).unwrap(), ROTO_BEZIER_ATTR),
            Some(Value::Bool(false))
        );

        // Undo restores original open Bezier mask cleanly in one step.
        assert!(stage.undo(&author).is_some());
        assert_eq!(spline_mode(&stage, &mask), SplineMode::Bezier);
        assert!(read_control(&stage, &mask, None).is_none());
        assert_eq!(
            query::static_value(&stage.prim(&mask).unwrap(), "mode"),
            Some(Value::Enum("none".into()))
        );
        assert!(stage.redo(&author).is_some());
        assert_eq!(spline_mode(&stage, &mask), SplineMode::BSpline);

        // WholeEdit::SplineMode switches B-Spline -> X-Spline -> B-Spline losslessly.
        run(
            &mut stage,
            &reg,
            &author,
            "path.edit_whole",
            json!({"paths": [mask], "edit": "spline_mode", "mode": "x_spline"}),
        );
        assert_eq!(spline_mode(&stage, &mask), SplineMode::XSpline);
        let x_ctrl = read_control(&stage, &mask, None).unwrap();
        assert_eq!(x_ctrl.snapshot.as_ref().unwrap().mode, SplineMode::BSpline);

        run(
            &mut stage,
            &reg,
            &author,
            "path.edit_whole",
            json!({"paths": [mask], "edit": "spline_mode", "mode": "b_spline"}),
        );
        assert_eq!(read_control(&stage, &mask, None), Some(b_ctrl));

        // Undo returns to X-Spline, redo returns to B-Spline.
        assert!(stage.undo(&author).is_some());
        assert_eq!(spline_mode(&stage, &mask), SplineMode::XSpline);
        assert!(stage.redo(&author).is_some());
        assert_eq!(spline_mode(&stage, &mask), SplineMode::BSpline);

        // WholeEdit::Closed syncs spline data and re-bakes.
        run(
            &mut stage,
            &reg,
            &author,
            "path.edit_whole",
            json!({"paths": [mask], "edit": "closed", "closed": false}),
        );
        assert!(!read_control(&stage, &mask, None).unwrap().closed);
        if let Some(Value::Bezier(b)) = query::static_value(&stage.prim(&mask).unwrap(), PATH_ATTR)
        {
            assert!(!b.closed);
        } else {
            panic!("expected Bezier path");
        }

        // Enabling RotoBezier returns spline mode to bezier and clears both spline attributes.
        run(
            &mut stage,
            &reg,
            &author,
            "path.edit_whole",
            json!({"paths": [mask], "edit": "roto_bezier", "on": true}),
        );
        assert_eq!(spline_mode(&stage, &mask), SplineMode::Bezier);
        assert!(query::attr_spec(&stage, &mask, SPLINE_MODE_ATTR).is_none());
        assert!(query::attr_spec(&stage, &mask, SPLINE_DATA_ATTR).is_none());
        assert!(read_control(&stage, &mask, None).is_none());

        // Malformed JSON safely returns None.
        assert!(decode_control("{not json").is_none());
    }

    #[test]
    fn first_vertex_syncs_spline_data_keyframes_feathers_and_clear_to_bezier() {
        let (mut stage, reg, author, _layer, mask) = test_fx();
        let t0 = Time::ZERO;
        let t1 = Time::from_seconds(1.0);

        // Build an animated closed X-Spline where baked vertex count > control point count.
        let x0 = ctrl(
            true,
            &[
                (0.0, 0.0, -0.8),
                (180.0, -60.0, 0.9),
                (260.0, 140.0, -0.4),
                (60.0, 210.0, 0.7),
            ],
        );
        let x1 = ctrl(
            true,
            &[
                (10.0, 20.0, -0.8),
                (200.0, -40.0, 0.9),
                (280.0, 160.0, -0.4),
                (80.0, 230.0, 0.7),
            ],
        );
        assert!(bake_xspline(&x0).vertices.len() > x0.points.len());

        // Seed feather points on the mask before animating spline keyframes.
        let mut seeded = bake_xspline(&x0);
        seeded.feather.push(FeatherPoint {
            segment: 1,
            t: 0.4,
            radius: 14.0,
            tension: 0.5,
            hold: false,
            inner: true,
            corner_angle: 0.0,
        });
        run(
            &mut stage,
            &reg,
            &author,
            "path.set_vertices",
            json!({"path": mask, "vertices": seeded.vertices, "in_tangents": seeded.in_tangents, "out_tangents": seeded.out_tangents, "closed": true, "feather": seeded.feather}),
        );
        run(
            &mut stage,
            &reg,
            &author,
            "attr.set_animated",
            json!({"path": mask, "attr": PATH_ATTR, "animated": true, "time": t0}),
        );
        run(
            &mut stage,
            &reg,
            &author,
            "spline.set_points",
            json!({"path": mask, "time": t0, "mode": "x_spline", "control": x0}),
        );
        run(
            &mut stage,
            &reg,
            &author,
            "spline.set_points",
            json!({"path": mask, "time": t1, "mode": "x_spline", "control": x1}),
        );
        // Attach a snapshot via mode round-trip setup check: switch to B-Spline then verify FirstVertex clears it.
        run(
            &mut stage,
            &reg,
            &author,
            "path.edit_whole",
            json!({"paths": [mask], "edit": "spline_mode", "mode": "b_spline"}),
        );
        assert!(
            read_control(&stage, &mask, Some(t0))
                .unwrap()
                .snapshot
                .is_some()
        );
        run(
            &mut stage,
            &reg,
            &author,
            "path.edit_whole",
            json!({"paths": [mask], "edit": "spline_mode", "mode": "x_spline"}),
        );
        // Re-set x0/x1 cleanly, then rotate closed X-Spline to start at control index 2.
        run(
            &mut stage,
            &reg,
            &author,
            "spline.set_points",
            json!({"path": mask, "time": t0, "mode": "x_spline", "control": x0}),
        );
        run(
            &mut stage,
            &reg,
            &author,
            "spline.set_points",
            json!({"path": mask, "time": t1, "mode": "x_spline", "control": x1}),
        );
        run(
            &mut stage,
            &reg,
            &author,
            "path.edit_whole",
            json!({"paths": [mask], "edit": "first_vertex", "index": 2}),
        );
        let r0 = read_control(&stage, &mask, Some(t0)).unwrap();
        let r1 = read_control(&stage, &mask, Some(t1)).unwrap();
        assert_eq!(r0.points[0], x0.points[2]);
        assert_eq!(r0.points[2], x0.points[0]);
        assert_eq!(r1.points[0], x1.points[2]);
        assert!(r0.snapshot.is_none() && r1.snapshot.is_none());
        let expected_b0 = bake_xspline(&r0);
        match query::sample_attr(&stage, &mask, PATH_ATTR, t0) {
            Some(Value::Bezier(b)) => {
                assert_eq!(b.vertices, expected_b0.vertices);
                assert_eq!(b.feather.len(), 1);
                assert_eq!(b.feather[0].radius, 14.0);
                assert!(b.feather[0].inner);
            }
            other => panic!("expected Bezier at t0, got {other:?}"),
        }

        // Open path: middle index and out-of-bounds index fail; last index reverses control points.
        let open_b = ctrl(
            false,
            &[(0.0, 0.0, 0.0), (50.0, 80.0, 0.7), (120.0, 20.0, 0.0)],
        );
        run(
            &mut stage,
            &reg,
            &author,
            "path.edit_whole",
            json!({"paths": [mask], "edit": "closed", "closed": false}),
        );
        run(
            &mut stage,
            &reg,
            &author,
            "spline.set_points",
            json!({"path": mask, "time": t0, "mode": "b_spline", "control": open_b}),
        );
        run(
            &mut stage,
            &reg,
            &author,
            "spline.set_points",
            json!({"path": mask, "time": t1, "mode": "b_spline", "control": open_b}),
        );
        assert!(
            reg.execute(
                &mut stage,
                &author,
                "path.edit_whole",
                json!({"paths": [mask], "edit": "first_vertex", "index": 1}),
            )
            .is_err()
        );
        assert!(
            reg.execute(
                &mut stage,
                &author,
                "path.edit_whole",
                json!({"paths": [mask], "edit": "first_vertex", "index": 3}),
            )
            .is_err()
        );
        run(
            &mut stage,
            &reg,
            &author,
            "path.edit_whole",
            json!({"paths": [mask], "edit": "first_vertex", "index": 2}),
        );
        let rev = read_control(&stage, &mask, Some(t0)).unwrap();
        assert_eq!(rev.points[0].pos, open_b.points[2].pos);
        assert_eq!(rev.points[2].pos, open_b.points[0].pos);
        assert!(rev.snapshot.is_none());

        // FirstVertex clears snapshot when present (e.g. right after B-Spline -> X-Spline switch).
        run(
            &mut stage,
            &reg,
            &author,
            "path.edit_whole",
            json!({"paths": [mask], "edit": "spline_mode", "mode": "x_spline"}),
        );
        assert!(
            read_control(&stage, &mask, Some(t0))
                .unwrap()
                .snapshot
                .is_some()
        );
        run(
            &mut stage,
            &reg,
            &author,
            "path.edit_whole",
            json!({"paths": [mask], "edit": "first_vertex", "index": 0}),
        );
        assert!(
            read_control(&stage, &mask, Some(t0))
                .unwrap()
                .snapshot
                .is_none()
        );

        // Switching back to Bezier via EditWhole or SetSpline clears both spline attributes.
        run(
            &mut stage,
            &reg,
            &author,
            "path.edit_whole",
            json!({"paths": [mask], "edit": "spline_mode", "mode": "bezier"}),
        );
        assert_eq!(spline_mode(&stage, &mask), SplineMode::Bezier);
        assert!(query::attr_spec(&stage, &mask, SPLINE_MODE_ATTR).is_none());
        assert!(query::attr_spec(&stage, &mask, SPLINE_DATA_ATTR).is_none());

        run(
            &mut stage,
            &reg,
            &author,
            "spline.set_points",
            json!({"path": mask, "time": t0, "mode": "b_spline", "control": open_b}),
        );
        assert!(query::attr_spec(&stage, &mask, SPLINE_MODE_ATTR).is_some());
        run(
            &mut stage,
            &reg,
            &author,
            "spline.set_points",
            json!({"path": mask, "time": t0, "mode": "bezier", "control": open_b}),
        );
        assert_eq!(spline_mode(&stage, &mask), SplineMode::Bezier);
        assert!(query::attr_spec(&stage, &mask, SPLINE_MODE_ATTR).is_none());
        assert!(query::attr_spec(&stage, &mask, SPLINE_DATA_ATTR).is_none());
    }

    #[test]
    fn keyframe_interpolation_respects_hold_and_seeds_first_frame() {
        let (mut stage, reg, author, _layer, mask) = test_fx();
        let t0 = Time::ZERO;
        let t_mid = Time::from_seconds(0.5);
        let t1 = Time::from_seconds(1.0);
        let c0 = ctrl(
            true,
            &[(0.0, 0.0, 0.2), (100.0, 0.0, 0.4), (50.0, 80.0, 0.8)],
        );
        let c1 = ctrl(
            true,
            &[(20.0, 40.0, 1.0), (140.0, 20.0, 0.8), (90.0, 120.0, 0.0)],
        );

        // Static spline -> enable stopwatch on path -> edit t1 seeds t0 linearly without losing c0.
        run(
            &mut stage,
            &reg,
            &author,
            "spline.set_points",
            json!({"path": mask, "mode": "b_spline", "control": c0}),
        );
        run(
            &mut stage,
            &reg,
            &author,
            "attr.set_animated",
            json!({"path": mask, "attr": PATH_ATTR, "animated": true, "time": t0}),
        );
        run(
            &mut stage,
            &reg,
            &author,
            "spline.set_points",
            json!({"path": mask, "time": t1, "mode": "b_spline", "control": c1}),
        );

        let data_spec = query::attr_spec(&stage, &mask, SPLINE_DATA_ATTR).unwrap();
        assert_eq!(data_spec.keyframes[&t0].interp_out, Interpolation::Linear);
        assert_eq!(data_spec.keyframes[&t1].interp_out, Interpolation::Linear);
        assert_eq!(read_control(&stage, &mask, Some(t0)), Some(c0.clone()));
        assert_eq!(read_control(&stage, &mask, Some(t1)), Some(c1.clone()));

        let mid = read_control(&stage, &mask, Some(t_mid)).unwrap();
        assert!(mid.snapshot.is_none());
        assert_eq!(mid.points.len(), 3);
        for (i, pt) in mid.points.iter().enumerate() {
            let want_pos = lerp(c0.points[i].pos, c1.points[i].pos, 0.5);
            let want_w = 0.5 * (c0.points[i].weight + c1.points[i].weight);
            assert!(len(sub(pt.pos, want_pos)) < 1e-9);
            assert!((pt.weight - want_w).abs() < 1e-9);
        }

        // Hold on path keyframe at t0 prevents spline interpolation.
        run(
            &mut stage,
            &reg,
            &author,
            "key.set_interpolation",
            json!({
                "keys": [{"path": mask, "attr": PATH_ATTR, "time": t0}],
                "interp_out": "hold"
            }),
        );
        assert_eq!(read_control(&stage, &mask, Some(t_mid)), Some(c0.clone()));

        // Restore linear on path, then verify Hold on spline_data keyframe at t0 is respected.
        run(
            &mut stage,
            &reg,
            &author,
            "key.set_interpolation",
            json!({
                "keys": [{"path": mask, "attr": PATH_ATTR, "time": t0}],
                "interp_out": "linear"
            }),
        );
        run(
            &mut stage,
            &reg,
            &author,
            "key.set_interpolation",
            json!({
                "keys": [{"path": mask, "attr": SPLINE_DATA_ATTR, "time": t0}],
                "interp_out": "hold"
            }),
        );
        assert_eq!(read_control(&stage, &mask, Some(t_mid)), Some(c0));
    }

    #[test]
    fn warp_control_and_sync_control_to_path_handle_affine_and_degenerate_cases() {
        let mut c = ctrl(
            true,
            &[
                (0.0, 0.0, 0.8),
                (100.0, 0.0, 0.6),
                (100.0, 100.0, 0.9),
                (0.0, 100.0, 0.5),
            ],
        );
        c.snapshot = Some(SplineSnapshot {
            mode: SplineMode::XSpline,
            points: c.points.clone(),
        });

        // Projective homography preserves weights/closed, clears snapshot, guards NaN/Inf.
        let warped = warp_control(&c, |[x, y]| {
            let d = 1.0 + 0.002 * x;
            [(x * 1.2 + 10.0) / d, (y + 20.0) / d]
        });
        assert!(warped.closed && warped.snapshot.is_none());
        assert_eq!(
            warped.points.iter().map(|p| p.weight).collect::<Vec<_>>(),
            vec![0.8, 0.6, 0.9, 0.5]
        );
        let safe_nan = warp_control(&c, |_| [f64::NAN, f64::INFINITY]);
        assert!(safe_nan.points.iter().all(|p| p.pos == [0.0, 0.0]));

        // Already matching target returns clone verbatim (including snapshot).
        let baked = bake_to_bezier(SplineMode::BSpline, &c);
        assert_eq!(sync_control_to_path(SplineMode::BSpline, &c, &baked), c);

        // Affine-transformed target is recovered accurately.
        let theta = 0.4_f64;
        let (ct, st) = (theta.cos(), theta.sin());
        let affine = |[x, y]: P| {
            [
                1.5 * ct * x - 1.2 * st * y + 40.0,
                1.5 * st * x + 1.2 * ct * y - 25.0,
            ]
        };
        let mut target = baked.clone();
        target.vertices = baked.vertices.iter().copied().map(affine).collect();
        let synced = sync_control_to_path(SplineMode::BSpline, &c, &target);
        assert!(synced.snapshot.is_none());
        for (got, orig) in synced.points.iter().zip(&c.points) {
            let want = affine(orig.pos);
            assert!(
                len(sub(got.pos, want)) < 1e-6,
                "got {:?} want {want:?}",
                got.pos
            );
            assert_eq!(got.weight, orig.weight);
        }

        // Collinear open path falls back safely to centroid shift without NaN/Inf.
        let line_ctrl = ctrl(
            false,
            &[(0.0, 0.0, 0.0), (50.0, 0.0, 0.5), (100.0, 0.0, 0.0)],
        );
        let mut line_target = bake_to_bezier(SplineMode::BSpline, &line_ctrl);
        for v in &mut line_target.vertices {
            v[0] += 30.0;
            v[1] -= 15.0;
        }
        let line_synced = sync_control_to_path(SplineMode::BSpline, &line_ctrl, &line_target);
        for (got, orig) in line_synced.points.iter().zip(&line_ctrl.points) {
            assert!(len(sub(got.pos, [orig.pos[0] + 30.0, orig.pos[1] - 15.0])) < 1e-9);
        }
    }
}
