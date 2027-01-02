//! Layer masks (docs/spec/ae/compositing-3d-color.md AE-CMP-036..045): which
//! masks count, how they combine, where the result can be non-zero, and the
//! geometry the GPU rasterises.
//!
//! Masks act on the layer's source in layer space, before effects and the layer
//! transform (AE-CMP-007). The render graph plans one [`MaskNode`] per masked
//! layer; the executor runs, per mask (`gpu/mask.wgsl`):
//!
//! 1. **Coverage.** The flattened path is accumulated as exact signed area per
//!    texel: every edge adds, to each texel of its rows, the part of the texel to
//!    its right (additive blending into an RG16F buffer). R holds the path's
//!    winding number, G the coverage of the Mask Expansion outline: the texels
//!    within `|expansion|` of the path ([`Outline`]), so growing is the union
//!    with it (a morphological dilation: rounded outer corners, and the whole
//!    layer once the distance reaches everywhere) and shrinking removes it
//!    from the inside (an erosion: sharp inner corners, nothing left once the
//!    distance passes the shape's inner radius). The resolve applies the fill
//!    rule, on the mask's whole area: also what lies outside the layer, so that
//!    a feather softens the mask's edges only (AE-CMP-041).
//! 2. **Feather.** A separable bell ([`feather_sigma`]),
//!    separately in x and y. Large feathers are rasterised and blurred at a
//!    reduced resolution (the result is smooth, so a bilinear upsample is
//!    indistinguishable) – the cost does not grow with the feather.
//! 3. **Combine.** `m = inverted ? 1 − cov : cov`, times the mask opacity, merged
//!    top to bottom into an accumulator with fixed-function blending: Add
//!    `acc + m − acc·m`, Subtract `acc·(1 − m)`, Intersect `acc·m`, Lighten
//!    `max`, Darken `min`, Difference `|acc − m|` (AE-CMP-038). The
//!    accumulator starts at 1 when the first mask intersects or darkens, else
//!    0; a first one that subtracts adds what is outside it. A single mask skips
//!    the accumulator: the layer draw applies `a + b·cov` itself.
//!
//! The layer draw then multiplies its alpha by the result (`composite.wgsl`); for
//! layers with effects, a layer-space composite applies the mask before the first
//! effect.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};

use bae_model::{BezierPath, PrimPath};
use kurbo::{BezPath, PathEl, Point};
use parking_lot::Mutex;
use rustc_hash::FxHasher;

use crate::blend::MaskMode;
use crate::geom::{IRect, Rect};
use crate::input::RenderMask;

/// Mask Feather → the standard deviation of its bell, both in pixels of AE's
/// raster (AE-CMP-041). Measured in AE 26.2.1 at 1 to 120 pixels: a straight
/// edge is AE's to two levels or so. The bell is three boxes in a row
/// ([`bell`]); below 3 pixels their widths are whole pixels'.
pub fn feather_sigma(feather: f64) -> f64 {
    const FEW: [f64; 4] = [0.0, 0.764, 1.149, 1.641];
    let f = feather.max(0.0);
    if f < 3.0 {
        let i = f as usize;
        FEW[i] + (FEW[i + 1] - FEW[i]) * f.fract()
    } else {
        0.3694 * f + 0.533
    }
}

/// Three boxes of twice the standard deviation in a row, `t` such widths from
/// the middle (`bell` in `mask.wgsl`).
fn bell(t: f32) -> f32 {
    let t = t.abs();
    if t < 0.5 {
        0.75 - t * t
    } else {
        0.5 * (1.5 - t).max(0.0).powi(2)
    }
}

/// Fill rule for self-intersecting mask paths: what the path goes around twice
/// is outside (AE 26.2.1, a pentagram; AE-CMP-045).
pub const MASK_EVEN_ODD: bool = true;

/// Largest raster side in texels (the coverage buffers are scaled down beyond
/// it); leaves room for the atlas gutters within an 8192-texel page.
const MAX_TEXELS: f64 = 8000.0;

/// A path edge in raster texels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaskEdge {
    /// Start.
    pub p0: [f32; 2],
    /// End.
    pub p1: [f32; 2],
    /// Winding contribution: 1, or `1 / FEATHER_STEPS` for a variable-width
    /// feather contour.
    pub weight: f32,
}

/// Nested contours between the inner and outer variable-width feather
/// boundaries (AE-CMP-043): each adds `1 / FEATHER_STEPS` of winding, so the
/// coverage ramps across the band; the blur smooths the steps.
pub const FEATHER_STEPS: usize = 16;

/// Pixels from one sample of a path to the next for the feather contours, and the fewest and the
/// most samples of a segment.
const FEATHER_SAMPLE: f64 = 6.0;
const FEATHER_SAMPLES: (f64, f64) = (4.0, 400.0);
/// Target maximum chord length (px) on the offset boundary around curved corners, minimum
/// turning angle (rad) worth bisecting, maximum bisection depth, and total sample cap.
const FEATHER_OFFSET_CHORD: f64 = 10.0;
const FEATHER_MIN_TURN: f64 = 0.03;
const FEATHER_MAX_REFINE_DEPTH: usize = 5;
const FEATHER_MAX_SAMPLES: usize = 4096;
/// Maximum finite variable-feather radius (pixels), matching `sigma_px::FAR` and `bae_model::drawable`.
const FEATHER_MAX_RADIUS: f64 = 1e7;

/// A feather point as (path parameter, signed radius: outward positive).
fn signed(f: &bae_model::FeatherPoint) -> (f64, f64) {
    let r = f.radius.abs();
    (
        f64::from(f.segment) + f.t,
        if f.inner || f.radius < 0.0 { -r } else { r },
    )
}

/// Widest outward and inward variable-width feather radii (pixels).
fn feather_reach(m: &RenderMask) -> (f64, f64) {
    m.shape.feather.iter().fold((0.0, 0.0), |(o, i), f| {
        if !f.radius.is_finite() || !f.t.is_finite() {
            return (o, i);
        }
        let r = signed(f).1.clamp(-FEATHER_MAX_RADIUS, FEATHER_MAX_RADIUS);
        (o.max(r), i.max(-r))
    })
}

/// A feather point beside a closed path: how far along the path, its radius, its tension.
#[derive(Clone, Copy)]
struct Reach {
    at: f64,
    radius: f64,
    tension: f64,
    hold: bool,
}

/// The feather's radius along a closed path. From one feather point to the next it goes along a
/// cubic whose handles are half as long as the way between them, shorter by the tension, and
/// point where the points on both sides of theirs lie (AE 26.2.1, from its pictures of 2 to 4
/// points on a straight side; to 1 px at 200), with knot slopes clamped symmetrically so control
/// points stay in `[0, 1.05 * max_r]` (strictly C1, no negative undershoot, bounded overshoot).
struct Radii {
    /// How far along the path the points are, in order.
    points: Vec<f64>,
    /// Up to each of them, and on from the last.
    between: Vec<Between>,
    /// Where there are not two of them.
    alone: f64,
    /// Largest control-point radius (used for adaptive curvature sampling).
    max_radius: f64,
}

/// From one feather point to the next: where that begins, how far along the control points of
/// the cubic are, the last the whole way, and the radius at them.
struct Between {
    from: f64,
    along: [f64; 4],
    radius: [f64; 4],
}

fn cubic(t: f64, p: [f64; 4]) -> f64 {
    let c = 1.0 - t;
    c * c * c * p[0] + 3.0 * c * t * (c * p[1] + t * p[2]) + t * t * t * p[3]
}

impl Radii {
    /// Of feather points in order, on a path as long as `around`.
    fn new(points: &[Reach], around: f64) -> Self {
        let clean_r = |r: f64| {
            if r.is_finite() {
                r.clamp(0.0, FEATHER_MAX_RADIUS)
            } else {
                0.0
            }
        };
        let clean_t = |t: f64| {
            if t.is_finite() {
                t.clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        let clean: Vec<Reach> = points
            .iter()
            .filter(|p| p.at.is_finite() && p.radius.is_finite())
            .map(|p| Reach {
                at: p.at,
                radius: clean_r(p.radius),
                tension: clean_t(p.tension),
                hold: p.hold,
            })
            .collect();
        let n = clean.len();
        let max_radius = clean.iter().map(|p| p.radius).fold(0.0_f64, f64::max);
        if n == 0 || !around.is_finite() || around <= 0.0 {
            let alone = clean.first().map_or(0.0, |p| p.radius);
            return Self {
                points: Vec::new(),
                between: Vec::new(),
                alone,
                max_radius,
            };
        }
        // (Before the first and after the last it goes on around the path.)
        let point = |i: isize| {
            let p = clean[i.rem_euclid(n as isize) as usize];
            (p.at + around * i.div_euclid(n as isize) as f64, p.radius)
        };
        // Precompute C1 knot slopes clamped symmetrically so neither adjacent handle
        // undershoots below 0 or overshoots past 1.05 * max_radius (preserving AE 26.2.1's
        // slight Catmull-Rom lift while preventing wild overshoot and flat-zero kinks).
        let hi = 1.05 * max_radius;
        let slopes: Vec<f64> = if n < 2 {
            Vec::new()
        } else {
            (0..n as isize)
                .map(|i| {
                    let ((a, ra), (s, r), (b, rb)) = (point(i - 1), point(i), point(i + 1));
                    let mut m = (rb - ra) / (b - a).max(1e-9);
                    let factor = 0.5 * (1.0 - clean[i as usize].tension);
                    let h_in = factor * (s - a).max(0.0);
                    let h_out = factor * (b - s).max(0.0);
                    let up = (hi - r).max(0.0);
                    let down = r.max(0.0);
                    if m > 0.0 {
                        if h_out > 1e-12 {
                            m = m.min(up / h_out);
                        }
                        if h_in > 1e-12 {
                            m = m.min(down / h_in);
                        }
                    } else if m < 0.0 {
                        if h_out > 1e-12 {
                            m = m.max(-down / h_out);
                        }
                        if h_in > 1e-12 {
                            m = m.max(-up / h_in);
                        }
                    }
                    if m.is_finite() { m } else { 0.0 }
                })
                .collect()
        };
        let up_to = |next: isize| {
            let ((s0, r0), (s1, r1)) = (point(next - 1), point(next));
            let way = s1 - s0;
            let i0 = (next - 1).rem_euclid(n as isize) as usize;
            let i1 = next.rem_euclid(n as isize) as usize;
            let h0 = 0.5 * way * (1.0 - clean[i0].tension);
            let h1 = 0.5 * way * (1.0 - clean[i1].tension);
            Between {
                from: s0,
                along: [0.0, h0, way - h1, way],
                // The next point itself starts its own interval (partition_point).
                radius: if clean[i0].hold {
                    [r0; 4]
                } else {
                    [r0, r0 + slopes[i0] * h0, r1 - slopes[i1] * h1, r1]
                },
            }
        };
        let last = if n < 2 { -1 } else { n as isize };
        Self {
            points: clean.iter().map(|p| p.at).collect(),
            between: (0..=last).map(up_to).collect(),
            alone: clean.first().map_or(0.0, |p| p.radius),
            max_radius,
        }
    }

    fn max_radius(&self) -> f64 {
        self.max_radius
    }

    /// The radius a length along the path.
    fn at(&self, at: f64) -> f64 {
        if !at.is_finite() {
            return 0.0;
        }
        let next = self.points.partition_point(|p| *p <= at);
        let Some(Between {
            from,
            along,
            radius,
        }) = self.between.get(next)
        else {
            return self.alone;
        };
        let (at, way) = (at - from, along[3]);
        if !way.is_finite() || way < 1e-9 {
            return radius[3];
        }
        // (Along the path it only goes forward: by its slope, halved where that leads out.)
        let (mut low, mut high, mut t) = (0.0, 1.0, (at / way).clamp(0.0, 1.0));
        for _ in 0..24 {
            let off = cubic(t, *along) - at;
            if off.abs() < 1e-9 * way {
                break;
            }
            if off < 0.0 {
                low = t;
            } else {
                high = t;
            }
            let c = 1.0 - t;
            let slope =
                c * c * along[1] + 2.0 * c * t * (along[2] - along[1]) + t * t * (way - along[2]);
            let by = t - off / (3.0 * slope);
            t = if slope > 0.0 && by > low && by < high {
                by
            } else {
                0.5 * (low + high)
            };
        }
        let val = cubic(t, *radius);
        if val.is_finite() { val.max(0.0) } else { 0.0 }
    }
}

/// A point of a closed path.
#[derive(Clone, Copy)]
struct Sample {
    at: [f64; 2],
    /// Outward, of length 1.
    normal: [f64; 2],
    /// Where the path goes on to, of length 1.
    along: [f64; 2],
    /// Path parameter: segment index + t.
    u: f64,
    /// How far along the path, from the first vertex on.
    way: f64,
}

/// Sampled closed path with exact perimeter, parameter range, and winding orientation.
#[derive(Clone)]
struct SampledPath {
    samples: Vec<Sample>,
    around: f64,
    total_u: f64,
    /// +1.0 for positively oriented paths (CW in Y-down), -1.0 otherwise.
    side: f64,
}

impl SampledPath {
    fn empty() -> Self {
        Self {
            samples: Vec::new(),
            around: 0.0,
            total_u: 0.0,
            side: 1.0,
        }
    }

    fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }
}

fn finite2(p: [f64; 2]) -> bool {
    p[0].is_finite() && p[1].is_finite()
}

fn far2(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// Control points `[p0, p1, p2, p3]` of closed segment `i`.
fn segment_ctrl(path: &BezierPath, i: usize) -> [[f64; 2]; 4] {
    let n = path.vertices.len();
    let j = (i + 1) % n;
    let tangent = |list: &[[f64; 2]], k: usize| list.get(k).copied().unwrap_or([0.0, 0.0]);
    let p0 = path.vertices[i];
    let o = tangent(&path.out_tangents, i);
    let t = tangent(&path.in_tangents, j);
    let p3 = path.vertices[j];
    [
        p0,
        [p0[0] + o[0], p0[1] + o[1]],
        [p3[0] + t[0], p3[1] + t[1]],
        p3,
    ]
}

/// Evaluate position and unit forward tangent on cubic `[p0, p1, p2, p3]` at `s`.
/// Returns `None` if inputs are non-finite or all derivative/chord fallbacks are degenerate.
fn eval_cubic_point(ctrl: [[f64; 2]; 4], s: f64) -> Option<([f64; 2], [f64; 2])> {
    if !s.is_finite() || !ctrl.iter().all(|&p| finite2(p)) {
        return None;
    }
    let [p0, p1, p2, p3] = ctrl;
    let c = 1.0 - s;
    let at = |d: usize| {
        c * c * c * p0[d] + 3.0 * c * c * s * p1[d] + 3.0 * c * s * s * p2[d] + s * s * s * p3[d]
    };
    let pos = [at(0), at(1)];
    if !finite2(pos) {
        return None;
    }
    let der = |d: usize| {
        3.0 * c * c * (p1[d] - p0[d])
            + 6.0 * c * s * (p2[d] - p1[d])
            + 3.0 * s * s * (p3[d] - p2[d])
    };
    // (At an end whose handle has no length the curve heads for the other handle.)
    let ways = [
        [der(0), der(1)],
        if s < 0.5 {
            [p2[0] - p0[0], p2[1] - p0[1]]
        } else {
            [p3[0] - p1[0], p3[1] - p1[1]]
        },
        [p3[0] - p0[0], p3[1] - p0[1]],
    ];
    let ahead = ways.into_iter().find(|v| {
        let len = v[0].hypot(v[1]);
        len.is_finite() && len > 1e-9
    })?;
    let len = ahead[0].hypot(ahead[1]);
    let dir = [ahead[0] / len, ahead[1] / len];
    if !finite2(dir) {
        return None;
    }
    Some((pos, dir))
}

/// Push a sample, deduplicating G1-smooth segment junctions while keeping distinct C0 corners.
fn push_dedup_sample(samples: &mut Vec<Sample>, at: [f64; 2], along: [f64; 2], u: f64) {
    if let Some(prev) = samples.last()
        && far2(at, prev.at) <= 1e-9
    {
        let dot = along[0] * prev.along[0] + along[1] * prev.along[1];
        if dot > 0.999_999 {
            return;
        }
    }
    let way = samples.last().map_or(0.0, |s| s.way + far2(s.at, at));
    samples.push(Sample {
        at,
        normal: [0.0; 2],
        along,
        u,
        way,
    });
}

/// Finalize a sampled closed path: record full perimeter, deduplicate G1 wrap junction,
/// and orient outward normals.
fn finish_sampled(mut samples: Vec<Sample>, total_u: f64, forced_side: Option<f64>) -> SampledPath {
    if samples.len() < 2 {
        return SampledPath::empty();
    }
    let close_len = far2(samples.last().unwrap().at, samples[0].at);
    let around = samples.last().unwrap().way + close_len;
    if !around.is_finite() || around <= 1e-9 {
        return SampledPath::empty();
    }
    if samples.len() > 1 && close_len <= 1e-9 {
        let last = samples.last().unwrap();
        let first = &samples[0];
        let dot = last.along[0] * first.along[0] + last.along[1] * first.along[1];
        if dot > 0.999_999 {
            samples.pop();
        }
    }
    if samples.len() < 2 {
        return SampledPath::empty();
    }
    let side = match forced_side {
        Some(s) => s,
        None => {
            let area: f64 = (0..samples.len())
                .map(|i| {
                    let (a, b) = (samples[i].at, samples[(i + 1) % samples.len()].at);
                    a[0] * b[1] - b[0] * a[1]
                })
                .sum();
            if !area.is_finite() {
                return SampledPath::empty();
            }
            if area >= 0.0 { 1.0 } else { -1.0 }
        }
    };
    for s in &mut samples {
        s.normal = [side * s.along[1], -side * s.along[0]];
    }
    SampledPath {
        samples,
        around,
        total_u,
        side,
    }
}

/// Samples of a closed path, deduplicating G1 junctions while keeping two samples at C0 corners;
/// skips zero-length or non-finite degenerate segments; empty for an open or degenerate path.
fn path_samples(path: &BezierPath) -> SampledPath {
    path_samples_along(path, FEATHER_SAMPLE)
}

/// [`path_samples`] at a given sample spacing (layer pixels per chord).
fn path_samples_along(path: &BezierPath, spacing: f64) -> SampledPath {
    let n = path.vertices.len();
    if !path.closed || n < 2 {
        return SampledPath::empty();
    }
    let mut samples: Vec<Sample> = Vec::new();
    for i in 0..n {
        let ctrl = segment_ctrl(path, i);
        if !ctrl.iter().all(|&p| finite2(p)) {
            continue;
        }
        let long = far2(ctrl[0], ctrl[1]) + far2(ctrl[1], ctrl[2]) + far2(ctrl[2], ctrl[3]);
        if !long.is_finite() || long <= 1e-9 {
            continue;
        }
        let (fewest, most) = FEATHER_SAMPLES;
        let steps = (long / spacing).clamp(fewest, most).ceil() as usize;
        let straight = path.is_straight(i);
        for k in 0..=steps {
            // (Evenly along a straight one.)
            let s = match (straight, k as f64 / steps as f64) {
                (true, part) => path.t_at_part(i as u32, part),
                (false, t) => t,
            };
            if let Some((at, along)) = eval_cubic_point(ctrl, s) {
                push_dedup_sample(&mut samples, at, along, i as f64 + s);
            }
        }
    }
    finish_sampled(samples, n as f64, None)
}

/// Refine curved segments adaptively by `turn_angle * max_offset_radius` so large feathers on
/// tight spline corners never emit coarse flat chords.
fn refine_samples(
    path: &BezierPath,
    base: &SampledPath,
    outer: &Radii,
    inner: &Radii,
    extra_radius: f64,
) -> SampledPath {
    let max_r = outer.max_radius().max(inner.max_radius()) + extra_radius;
    if base.is_empty() || !max_r.is_finite() || max_r <= 1.0 {
        return base.clone();
    }
    let n = path.vertices.len();
    let mut samples: Vec<Sample> = Vec::with_capacity(base.samples.len() * 2);
    for i in 0..n {
        let ctrl = segment_ctrl(path, i);
        if !ctrl.iter().all(|&p| finite2(p)) {
            continue;
        }
        let long = far2(ctrl[0], ctrl[1]) + far2(ctrl[1], ctrl[2]) + far2(ctrl[2], ctrl[3]);
        if !long.is_finite() || long <= 1e-9 {
            continue;
        }
        let (fewest, most) = FEATHER_SAMPLES;
        let steps = (long / FEATHER_SAMPLE).clamp(fewest, most).ceil() as usize;
        let straight = path.is_straight(i);
        if straight {
            for k in 0..=steps {
                let s = path.t_at_part(i as u32, k as f64 / steps as f64);
                if let Some((at, along)) = eval_cubic_point(ctrl, s) {
                    push_dedup_sample(&mut samples, at, along, i as f64 + s);
                }
            }
            continue;
        }
        let mut pts: Vec<(f64, [f64; 2], [f64; 2])> = Vec::with_capacity(steps + 1);
        for k in 0..=steps {
            let s = k as f64 / steps as f64;
            if let Some((at, along)) = eval_cubic_point(ctrl, s) {
                pts.push((s, at, along));
            }
        }
        if pts.is_empty() {
            continue;
        }
        struct RefineSpan {
            t0: f64,
            a0: [f64; 2],
            d0: [f64; 2],
            t1: f64,
            a1: [f64; 2],
            d1: [f64; 2],
            depth: usize,
        }
        push_dedup_sample(&mut samples, pts[0].1, pts[0].2, i as f64 + pts[0].0);
        for pair in pts.windows(2) {
            let mut stack = vec![RefineSpan {
                t0: pair[0].0,
                a0: pair[0].1,
                d0: pair[0].2,
                t1: pair[1].0,
                a1: pair[1].1,
                d1: pair[1].2,
                depth: 0,
            }];
            while let Some(RefineSpan {
                t0,
                a0,
                d0,
                t1,
                a1,
                d1,
                depth,
            }) = stack.pop()
            {
                let dot = (d0[0] * d1[0] + d0[1] * d1[1]).clamp(-1.0, 1.0);
                let turn = dot.acos();
                let should_split = if depth < FEATHER_MAX_REFINE_DEPTH
                    && samples.len() + stack.len() < FEATHER_MAX_SAMPLES
                    && turn > FEATHER_MIN_TURN
                {
                    let way0 = sample_at(base, i as f64 + t0).map_or(0.0, |s| s.way);
                    let way1 = sample_at(base, i as f64 + t1).map_or(0.0, |s| s.way);
                    let r0 = outer.at(way0).max(inner.at(way0)) + extra_radius;
                    let r1 = outer.at(way1).max(inner.at(way1)) + extra_radius;
                    let approx_chord = (far2(a0, a1) + r0.max(r1) * turn).hypot((r1 - r0).abs());
                    approx_chord > FEATHER_OFFSET_CHORD
                } else {
                    false
                };
                if should_split {
                    let tm = 0.5 * (t0 + t1);
                    if let Some((am, dm)) = eval_cubic_point(ctrl, tm) {
                        stack.push(RefineSpan {
                            t0: tm,
                            a0: am,
                            d0: dm,
                            t1,
                            a1,
                            d1,
                            depth: depth + 1,
                        });
                        stack.push(RefineSpan {
                            t0,
                            a0,
                            d0,
                            t1: tm,
                            a1: am,
                            d1: dm,
                            depth: depth + 1,
                        });
                        continue;
                    }
                }
                push_dedup_sample(&mut samples, a1, d1, i as f64 + t1);
            }
        }
    }
    let mut refined = finish_sampled(samples, base.total_u, Some(base.side));
    // Align refined arc lengths to `base.around` so `Radii::at(s.way)` stays synchronized.
    if refined.around > 1e-9 && base.around > 1e-9 {
        let scale = base.around / refined.around;
        for s in &mut refined.samples {
            s.way *= scale;
        }
        refined.around = base.around;
    }
    refined
}

/// A C0 sharp corner after sample `sample_idx`, with its convex/concave sign (`side`) and
/// the turning angle from `samples[i].normal` to `samples[i + 1].normal`.
#[derive(Clone, Copy)]
struct CornerFan {
    sample_idx: usize,
    side: f64,
    turn: f64,
}

/// 1D horizontal-strip acceleration index for fast even-odd point-in-polygon tests.
struct YStrips {
    y_min: f64,
    inv_step: f64,
    strips: usize,
    edges: Vec<[f64; 4]>,
    offsets: Vec<u32>,
    items: Vec<u32>,
}

impl YStrips {
    fn new(poly: &[[f64; 2]]) -> Self {
        let mut edges = Vec::with_capacity(poly.len());
        let (mut y_min, mut y_max) = (f64::INFINITY, f64::NEG_INFINITY);
        let n = poly.len();
        for i in 0..n {
            let a = poly[i];
            let b = poly[(i + 1) % n];
            if !finite2(a) || !finite2(b) {
                continue;
            }
            if (a[1] - b[1]).abs() > 1e-12 {
                edges.push([a[0], a[1], b[0], b[1]]);
                y_min = y_min.min(a[1].min(b[1]));
                y_max = y_max.max(a[1].max(b[1]));
            }
        }
        if edges.is_empty()
            || !y_min.is_finite()
            || !y_max.is_finite()
            || !(y_max - y_min).is_finite()
            || y_max <= y_min
        {
            return Self {
                y_min: 0.0,
                inv_step: 0.0,
                strips: 0,
                edges,
                offsets: Vec::new(),
                items: Vec::new(),
            };
        }
        let strips = (edges.len() / 4).clamp(1, 64);
        let span = (y_max - y_min).max(1e-9);
        let inv_step = strips as f64 / span;
        let strip_of = |y: f64| -> usize {
            (((y - y_min) * inv_step).floor() as isize).clamp(0, strips as isize - 1) as usize
        };
        let mut counts = vec![0u32; strips];
        for e in &edges {
            let lo = strip_of(e[1].min(e[3]));
            let hi = strip_of(e[1].max(e[3]));
            for c in &mut counts[lo..=hi] {
                *c += 1;
            }
        }
        let mut offsets = Vec::with_capacity(strips + 1);
        let mut acc = 0u32;
        for &c in &counts {
            offsets.push(acc);
            acc += c;
        }
        offsets.push(acc);
        let mut items = vec![0u32; acc as usize];
        let mut cursor = offsets[..strips].to_vec();
        for (idx, e) in edges.iter().enumerate() {
            let lo = strip_of(e[1].min(e[3]));
            let hi = strip_of(e[1].max(e[3]));
            for s in lo..=hi {
                items[cursor[s] as usize] = idx as u32;
                cursor[s] += 1;
            }
        }
        Self {
            y_min,
            inv_step,
            strips,
            edges,
            offsets,
            items,
        }
    }

    fn contains(&self, pt: [f64; 2]) -> bool {
        if self.strips == 0 || pt[1] < self.y_min {
            return false;
        }
        let s = ((pt[1] - self.y_min) * self.inv_step).floor() as isize;
        if s < 0 || s >= self.strips as isize {
            return false;
        }
        let s = s as usize;
        let (start, end) = (self.offsets[s] as usize, self.offsets[s + 1] as usize);
        let mut inside = false;
        for &idx in &self.items[start..end] {
            let [ax, ay, bx, by] = self.edges[idx as usize];
            if (ay > pt[1]) != (by > pt[1]) {
                let x_int = ax + (pt[1] - ay) * (bx - ax) / (by - ay);
                if pt[0] < x_int {
                    inside = !inside;
                }
            }
        }
        inside
    }
}

/// Flat CSR 2D spatial grid for fast pairwise segment intersections, point-in-quad lookups,
/// and Amanatides-Woo DDA ray queries.
struct SpatialGrid {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
    cell_x: f64,
    cell_y: f64,
    inv_x: f64,
    inv_y: f64,
    nx: usize,
    ny: usize,
    cell_boxes: Vec<[u16; 4]>,
    offsets: Vec<u32>,
    items: Vec<u32>,
    large: Vec<u32>,
}

impl SpatialGrid {
    fn new(bboxes: &[[f64; 4]]) -> Self {
        if bboxes.is_empty() {
            return Self {
                min_x: 0.0,
                min_y: 0.0,
                max_x: 0.0,
                max_y: 0.0,
                cell_x: 1.0,
                cell_y: 1.0,
                inv_x: 0.0,
                inv_y: 0.0,
                nx: 0,
                ny: 0,
                cell_boxes: Vec::new(),
                offsets: Vec::new(),
                items: Vec::new(),
                large: Vec::new(),
            };
        }
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        );
        for b in bboxes {
            if !b.iter().all(|v| v.is_finite()) {
                return Self {
                    min_x: 0.0,
                    min_y: 0.0,
                    max_x: 0.0,
                    max_y: 0.0,
                    cell_x: 1.0,
                    cell_y: 1.0,
                    inv_x: 0.0,
                    inv_y: 0.0,
                    nx: 0,
                    ny: 0,
                    cell_boxes: Vec::new(),
                    offsets: Vec::new(),
                    items: Vec::new(),
                    large: Vec::new(),
                };
            }
            min_x = min_x.min(b[0]);
            min_y = min_y.min(b[1]);
            max_x = max_x.max(b[2]);
            max_y = max_y.max(b[3]);
        }
        let span_x = max_x - min_x;
        let span_y = max_y - min_y;
        if !span_x.is_finite() || !span_y.is_finite() {
            return Self {
                min_x: 0.0,
                min_y: 0.0,
                max_x: 0.0,
                max_y: 0.0,
                cell_x: 1.0,
                cell_y: 1.0,
                inv_x: 0.0,
                inv_y: 0.0,
                nx: 0,
                ny: 0,
                cell_boxes: Vec::new(),
                offsets: Vec::new(),
                items: Vec::new(),
                large: Vec::new(),
            };
        }
        let dx = span_x.max(1e-6);
        let dy = span_y.max(1e-6);
        let target = (bboxes.len() as f64).sqrt().clamp(1.0, 64.0);
        let aspect = (dx / dy).sqrt().clamp(0.25, 4.0);
        let nx = (target * aspect).round().clamp(1.0, 64.0) as usize;
        let ny = (target / aspect).round().clamp(1.0, 64.0) as usize;
        let cell_x = dx / nx as f64;
        let cell_y = dy / ny as f64;
        let inv_x = 1.0 / cell_x;
        let inv_y = 1.0 / cell_y;
        let cx = |x: f64| -> usize {
            (((x - min_x) * inv_x).floor() as isize).clamp(0, nx as isize - 1) as usize
        };
        let cy = |y: f64| -> usize {
            (((y - min_y) * inv_y).floor() as isize).clamp(0, ny as isize - 1) as usize
        };

        let mut cell_boxes = Vec::with_capacity(bboxes.len());
        let mut counts = vec![0u32; nx * ny];
        let mut large = Vec::new();
        for (idx, b) in bboxes.iter().enumerate() {
            let x0 = cx(b[0]);
            let y0 = cy(b[1]);
            let x1 = cx(b[2]);
            let y1 = cy(b[3]);
            let span = (x1 - x0 + 1) * (y1 - y0 + 1);
            if span > 64 {
                cell_boxes.push([u16::MAX; 4]);
                large.push(idx as u32);
            } else {
                cell_boxes.push([x0 as u16, y0 as u16, x1 as u16, y1 as u16]);
                for gy in y0..=y1 {
                    let row = gy * nx;
                    for gx in x0..=x1 {
                        counts[row + gx] += 1;
                    }
                }
            }
        }
        let mut offsets = Vec::with_capacity(nx * ny + 1);
        let mut acc = 0u32;
        for &c in &counts {
            offsets.push(acc);
            acc += c;
        }
        offsets.push(acc);
        let mut items = vec![0u32; acc as usize];
        let mut cursor = offsets[..nx * ny].to_vec();
        for (idx, cb) in cell_boxes.iter().enumerate() {
            if cb[0] == u16::MAX {
                continue;
            }
            let (x0, y0, x1, y1) = (
                cb[0] as usize,
                cb[1] as usize,
                cb[2] as usize,
                cb[3] as usize,
            );
            for gy in y0..=y1 {
                let row = gy * nx;
                for gx in x0..=x1 {
                    let cell = row + gx;
                    items[cursor[cell] as usize] = idx as u32;
                    cursor[cell] += 1;
                }
            }
        }
        Self {
            min_x,
            min_y,
            max_x,
            max_y,
            cell_x,
            cell_y,
            inv_x,
            inv_y,
            nx,
            ny,
            cell_boxes,
            offsets,
            items,
            large,
        }
    }

    /// Invoke `f(i, j)` once for every pair `i < j` whose bounding boxes overlap in the grid.
    fn for_each_pair(&self, mut f: impl FnMut(usize, usize)) {
        if self.nx == 0 || self.ny == 0 {
            return;
        }
        // Oversized items vs everything else (exact deduplication: large-vs-large tests li < lj).
        for (k, &li) in self.large.iter().enumerate() {
            let li = li as usize;
            for (j, cb) in self.cell_boxes.iter().enumerate() {
                if cb[0] != u16::MAX {
                    let (a, b) = if li < j { (li, j) } else { (j, li) };
                    f(a, b);
                }
            }
            for &lj in &self.large[k + 1..] {
                let lj = lj as usize;
                let (a, b) = if li < lj { (li, lj) } else { (lj, li) };
                f(a, b);
            }
        }
        // Grid-resident pairs: emit only in the unique top-left common cell.
        for gy in 0..self.ny {
            let row = gy * self.nx;
            for gx in 0..self.nx {
                let cell = row + gx;
                let slice =
                    &self.items[self.offsets[cell] as usize..self.offsets[cell + 1] as usize];
                for a_pos in 0..slice.len() {
                    let i = slice[a_pos] as usize;
                    let bi = self.cell_boxes[i];
                    for &j_u32 in &slice[a_pos + 1..] {
                        let j = j_u32 as usize;
                        let bj = self.cell_boxes[j];
                        if gx == (bi[0].max(bj[0]) as usize) && gy == (bi[1].max(bj[1]) as usize) {
                            let (u, v) = if i < j { (i, j) } else { (j, i) };
                            f(u, v);
                        }
                    }
                }
            }
        }
    }

    /// Test all items whose cell contains `pt` (plus oversized items), stopping on first `true`.
    fn any_at(&self, pt: [f64; 2], mut pred: impl FnMut(usize) -> bool) -> bool {
        if self.nx == 0 || self.ny == 0 {
            return false;
        }
        for &li in &self.large {
            if pred(li as usize) {
                return true;
            }
        }
        if pt[0] < self.min_x || pt[0] > self.max_x || pt[1] < self.min_y || pt[1] > self.max_y {
            return false;
        }
        let gx = (((pt[0] - self.min_x) * self.inv_x).floor() as isize)
            .clamp(0, self.nx as isize - 1) as usize;
        let gy = (((pt[1] - self.min_y) * self.inv_y).floor() as isize)
            .clamp(0, self.ny as isize - 1) as usize;
        let cell = gy * self.nx + gx;
        for &idx in &self.items[self.offsets[cell] as usize..self.offsets[cell + 1] as usize] {
            if pred(idx as usize) {
                return true;
            }
        }
        false
    }

    /// Nearest ray hit `(min_t, grazed)` against `segs` using Amanatides-Woo 2D DDA.
    fn ray_nearest_hit(
        &self,
        origin: [f64; 2],
        dir: [f64; 2],
        segs: &[([f64; 2], [f64; 2])],
        skip: usize,
    ) -> (f64, bool) {
        let mut min_t = f64::INFINITY;
        let mut grazed = false;
        let test_seg = |idx: usize, min_t: &mut f64, grazed: &mut bool| {
            if idx == skip {
                return;
            }
            let (c, e) = segs[idx];
            let s = [e[0] - c[0], e[1] - c[1]];
            let den = cross2(dir, s);
            if den.abs() < 1e-12 {
                return;
            }
            let cm = [c[0] - origin[0], c[1] - origin[1]];
            let t = cross2(cm, s) / den;
            let u = cross2(cm, dir) / den;
            if t > 1e-12 && (-1e-7..=1.0 + 1e-7).contains(&u) && t < *min_t {
                *min_t = t;
                *grazed = !(1e-4..=1.0 - 1e-4).contains(&u);
            }
        };
        for &li in &self.large {
            test_seg(li as usize, &mut min_t, &mut grazed);
        }
        if self.nx == 0 || self.ny == 0 {
            return (min_t, grazed);
        }
        // Clip ray against grid AABB [min_x..max_x] x [min_y..max_y].
        const DIR_EPS: f64 = 1e-15;
        let (mut t_enter, mut t_exit) = (0.0_f64, f64::INFINITY);
        for (o, d, lo, hi) in [
            (origin[0], dir[0], self.min_x, self.max_x),
            (origin[1], dir[1], self.min_y, self.max_y),
        ] {
            if d.abs() < DIR_EPS {
                if o < lo || o > hi {
                    return (min_t, grazed);
                }
            } else {
                let mut t0 = (lo - o) / d;
                let mut t1 = (hi - o) / d;
                if t0 > t1 {
                    std::mem::swap(&mut t0, &mut t1);
                }
                t_enter = t_enter.max(t0);
                t_exit = t_exit.min(t1);
                if t_enter > t_exit {
                    return (min_t, grazed);
                }
            }
        }
        let start = [origin[0] + dir[0] * t_enter, origin[1] + dir[1] * t_enter];
        let mut gx = (((start[0] - self.min_x) * self.inv_x).floor() as isize)
            .clamp(0, self.nx as isize - 1);
        let mut gy = (((start[1] - self.min_y) * self.inv_y).floor() as isize)
            .clamp(0, self.ny as isize - 1);
        let step_x: isize = if dir[0] >= DIR_EPS {
            1
        } else if dir[0] <= -DIR_EPS {
            -1
        } else {
            0
        };
        let step_y: isize = if dir[1] >= DIR_EPS {
            1
        } else if dir[1] <= -DIR_EPS {
            -1
        } else {
            0
        };
        let t_delta_x = if step_x != 0 {
            self.cell_x / dir[0].abs()
        } else {
            f64::INFINITY
        };
        let t_delta_y = if step_y != 0 {
            self.cell_y / dir[1].abs()
        } else {
            f64::INFINITY
        };
        let mut t_max_x = if step_x > 0 {
            (self.min_x + (gx + 1) as f64 * self.cell_x - origin[0]) / dir[0]
        } else if step_x < 0 {
            (self.min_x + gx as f64 * self.cell_x - origin[0]) / dir[0]
        } else {
            f64::INFINITY
        };
        let mut t_max_y = if step_y > 0 {
            (self.min_y + (gy + 1) as f64 * self.cell_y - origin[1]) / dir[1]
        } else if step_y < 0 {
            (self.min_y + gy as f64 * self.cell_y - origin[1]) / dir[1]
        } else {
            f64::INFINITY
        };
        let mut t_cell_enter = t_enter;
        let max_steps = self.nx + self.ny + 2;
        for _ in 0..max_steps {
            if t_cell_enter > min_t * (1.0 + 1e-9) + 1e-9 {
                break;
            }
            let cell = gy as usize * self.nx + gx as usize;
            let slice = &self.items[self.offsets[cell] as usize..self.offsets[cell + 1] as usize];
            for &idx in slice {
                test_seg(idx as usize, &mut min_t, &mut grazed);
            }
            if !t_max_x.is_finite() && !t_max_y.is_finite() {
                break;
            }
            if t_max_x < t_max_y {
                t_cell_enter = t_max_x;
                gx += step_x;
                t_max_x += t_delta_x;
                if gx < 0 || gx >= self.nx as isize {
                    break;
                }
            } else {
                t_cell_enter = t_max_y;
                gy += step_y;
                t_max_y += t_delta_y;
                if gy < 0 || gy >= self.ny as isize {
                    break;
                }
            }
        }
        (min_t, grazed)
    }
}

fn cross2(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn signed_area_2d(poly: &[[f64; 2]]) -> f64 {
    let n = poly.len();
    if n < 3 {
        return 0.0;
    }
    let twice: f64 = (0..n)
        .map(|i| {
            let (a, b) = (poly[i], poly[(i + 1) % n]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum();
    0.5 * twice
}

/// Even-odd point-in-4-gon test. For bowtie swept quads, this tests the exact union of both
/// swept triangles without special cases; for corner triangles (`p0 == p1`), it tests the triangle.
fn quad_contains(q: &[[f64; 2]; 4], pt: [f64; 2]) -> bool {
    let mut inside = false;
    for i in 0..4 {
        let a = q[i];
        let b = q[(i + 1) % 4];
        if (a[1] > pt[1]) != (b[1] > pt[1]) {
            let x_int = a[0] + (pt[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
            if pt[0] < x_int {
                inside = !inside;
            }
        }
    }
    inside
}

/// A closed path ready for its variable-width offset outlines across all fractions `f`.
struct Beside {
    samples: Vec<Sample>,
    /// How far outward and inward the outlines go from each sample.
    ends: Vec<[f64; 2]>,
    /// Sharp C0 corners where outward/inward rounded arc fans are inserted.
    corners: Vec<CornerFan>,
    /// Base polygon orientation (+1.0 for CW in Y-down, -1.0 otherwise).
    side: f64,
    /// Accelerated even-odd point-in-base-polygon test.
    base_strips: YStrips,
}

impl Beside {
    /// `ends`: how far outward and inward the outlines go from each sample.
    fn new(sampled: &SampledPath, ends: impl Fn(&Sample) -> [f64; 2]) -> Self {
        let samples = sampled.samples.clone();
        let n = samples.len();
        let ends: Vec<[f64; 2]> = samples.iter().map(ends).collect();
        let mut corners = Vec::new();
        for i in 0..n {
            let a = &samples[i];
            let b = &samples[(i + 1) % n];
            if far2(a.at, b.at) > 1e-9 {
                continue;
            }
            let turn = (a.normal[0] * b.normal[1] - a.normal[1] * b.normal[0])
                .atan2(a.normal[0] * b.normal[0] + a.normal[1] * b.normal[1]);
            let side: f64 = (0..2)
                .map(|d| (b.normal[d] - a.normal[d]) * (a.along[d] + b.along[d]))
                .sum();
            if turn.abs() > 1e-4 && side.abs() > 1e-9 {
                corners.push(CornerFan {
                    sample_idx: i,
                    side,
                    turn,
                });
            }
        }
        let base_poly: Vec<[f64; 2]> = samples.iter().map(|s| s.at).collect();
        let base_strips = YStrips::new(&base_poly);
        Self {
            samples,
            ends,
            corners,
            side: sampled.side,
            base_strips,
        }
    }
}

/// Pairwise segment intersection (crossing, T-junction, or collinear overlap).
/// Appends interior split parameters `t in (1e-7, 1 - 1e-7)` for both segments and returns
/// `true` if the two segments touch or intersect at all.
fn segment_splits(
    a: [f64; 2],
    b: [f64; 2],
    c: [f64; 2],
    d: [f64; 2],
    splits_a: &mut Vec<f64>,
    splits_b: &mut Vec<f64>,
) -> bool {
    let r = [b[0] - a[0], b[1] - a[1]];
    let s = [d[0] - c[0], d[1] - c[1]];
    let lr = r[0].hypot(r[1]);
    let ls = s[0].hypot(s[1]);
    if lr < 1e-12 || ls < 1e-12 {
        return false;
    }
    let den = cross2(r, s);
    let ca = [c[0] - a[0], c[1] - a[1]];
    if den.abs() <= 1e-10 * lr * ls {
        // Collinear overlap check.
        if cross2(ca, r).abs() > 1e-6 * lr {
            return false;
        }
        let r2 = r[0] * r[0] + r[1] * r[1];
        let s2 = s[0] * s[0] + s[1] * s[1];
        let tc = ((c[0] - a[0]) * r[0] + (c[1] - a[1]) * r[1]) / r2;
        let td = ((d[0] - a[0]) * r[0] + (d[1] - a[1]) * r[1]) / r2;
        if tc.max(td) < -1e-7 || tc.min(td) > 1.0 + 1e-7 {
            return false;
        }
        let ua = ((a[0] - c[0]) * s[0] + (a[1] - c[1]) * s[1]) / s2;
        let ub = ((b[0] - c[0]) * s[0] + (b[1] - c[1]) * s[1]) / s2;
        for t in [tc, td] {
            if (1e-7..1.0 - 1e-7).contains(&t) {
                splits_a.push(t);
            }
        }
        for u in [ua, ub] {
            if (1e-7..1.0 - 1e-7).contains(&u) {
                splits_b.push(u);
            }
        }
        return true;
    }
    let t = cross2(ca, s) / den;
    let u = cross2(ca, r) / den;
    const EPS: f64 = 1e-7;
    if (-EPS..=1.0 + EPS).contains(&t) && (-EPS..=1.0 + EPS).contains(&u) {
        let t = t.clamp(0.0, 1.0);
        let u = u.clamp(0.0, 1.0);
        if (1e-7..1.0 - 1e-7).contains(&t) {
            splits_a.push(t);
        }
        if (1e-7..1.0 - 1e-7).contains(&u) {
            splits_b.push(u);
        }
        return true;
    }
    false
}

/// Strictly interior sample point of a simple closed polygon (for the fast no-crossing path).
fn simple_interior_point(poly: &[[f64; 2]]) -> [f64; 2] {
    let n = poly.len();
    let area = signed_area_2d(poly);
    let sign = if area >= 0.0 { 1.0 } else { -1.0 };
    let best = (0..n)
        .max_by(|&i, &j| {
            far2(poly[i], poly[(i + 1) % n]).total_cmp(&far2(poly[j], poly[(j + 1) % n]))
        })
        .unwrap_or(0);
    let a = poly[best];
    let b = poly[(best + 1) % n];
    let d = [b[0] - a[0], b[1] - a[1]];
    let len = d[0].hypot(d[1]);
    if len < 1e-12 {
        return a;
    }
    // Right-hand interior normal for CW (area > 0), left-hand for CCW (area < 0).
    let nrm = [-sign * d[1] / len, sign * d[0] / len];
    for frac in [0.5, 0.37, 0.63] {
        let mid = [a[0] + d[0] * frac, a[1] + d[1] * frac];
        let mut min_t = f64::INFINITY;
        let mut grazed = false;
        for k in 0..n {
            if k == best {
                continue;
            }
            let (c, e) = (poly[k], poly[(k + 1) % n]);
            let s = [e[0] - c[0], e[1] - c[1]];
            let den = cross2(nrm, s);
            if den.abs() < 1e-12 {
                continue;
            }
            let cm = [c[0] - mid[0], c[1] - mid[1]];
            let t = cross2(cm, s) / den;
            let u = cross2(cm, nrm) / den;
            if t > 1e-12 && (-1e-7..=1.0 + 1e-7).contains(&u) && t < min_t {
                min_t = t;
                grazed = !(1e-4..=1.0 - 1e-4).contains(&u);
            }
        }
        if !grazed && min_t.is_finite() {
            return [mid[0] + nrm[0] * 0.5 * min_t, mid[1] + nrm[1] * 0.5 * min_t];
        }
    }
    let mid = [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])];
    [mid[0] + nrm[0] * 1e-3, mid[1] + nrm[1] * 1e-3]
}

/// The exact variable-width offset outlines beside a closed path at fraction `f` of the way
/// from the innermost (`f = 0`) to the outermost (`f = 1`) feather boundary.
///
/// Builds the raw variable-width offset polyline (with circular arc fans at convex/concave C0
/// corners), splits self-intersections into a planar half-edge arrangement, classifies every
/// face against `(base_interior ∪ outward_ribbon) \ inward_ribbon`, and traces the clean
/// boundary loops. Handles arbitrary variable radii, swallowtails, dumbbell splits, huge
/// inward collapse, concave outward holes, and mixed-sign intermediate contours.
fn outlines_beside(path: &Beside, f: f64) -> Vec<Vec<Point>> {
    let n_s = path.samples.len();
    if n_s < 2 || !f.is_finite() {
        return Vec::new();
    }
    // 1. Build offset ring `(base_p, offset_q, signed_off)` including corner arc fans.
    let mut ring: Vec<([f64; 2], [f64; 2], f64)> = Vec::with_capacity(n_s + path.corners.len() * 8);
    let mut corners = path.corners.iter().peekable();
    for (i, (sample, [out, into])) in path.samples.iter().zip(&path.ends).enumerate() {
        let off = -into + f * (into + out);
        let q = [
            sample.at[0] + sample.normal[0] * off,
            sample.at[1] + sample.normal[1] * off,
        ];
        if !off.is_finite() || !finite2(q) {
            return Vec::new();
        }
        ring.push((sample.at, q, off));
        if let Some(corner) = corners.next_if(|c| c.sample_idx == i)
            && corner.side * off > 0.0
        {
            let step_ang = (FEATHER_OFFSET_CHORD / off.abs().max(1.0)).clamp(0.03, 0.2);
            let steps = (corner.turn.abs() / step_ang).ceil().max(1.0) as usize;
            let n0 = sample.normal;
            for k in 1..steps {
                let (sin, cos) = (corner.turn * k as f64 / steps as f64).sin_cos();
                let nrm = [n0[0] * cos - n0[1] * sin, n0[0] * sin + n0[1] * cos];
                let aq = [sample.at[0] + nrm[0] * off, sample.at[1] + nrm[1] * off];
                if !finite2(aq) {
                    return Vec::new();
                }
                ring.push((sample.at, aq, off));
            }
        }
    }

    // 2. Collect offset boundary segments and swept ribbon quads (splitting sign changes at off=0).
    let m = ring.len();
    let mut q_edges: Vec<([f64; 2], [f64; 2])> = Vec::with_capacity(m);
    let mut in_quads: Vec<[[f64; 2]; 4]> = Vec::new();
    let mut in_boxes: Vec<[f64; 4]> = Vec::new();
    let mut out_quads: Vec<[[f64; 2]; 4]> = Vec::new();
    let mut out_boxes: Vec<[f64; 4]> = Vec::new();
    let push_quad =
        |quad: [[f64; 2]; 4], list: &mut Vec<[[f64; 2]; 4]>, boxes: &mut Vec<[f64; 4]>| {
            let mut bx = [
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            ];
            for p in &quad {
                bx[0] = bx[0].min(p[0]);
                bx[1] = bx[1].min(p[1]);
                bx[2] = bx[2].max(p[0]);
                bx[3] = bx[3].max(p[1]);
            }
            list.push(quad);
            boxes.push(bx);
        };
    struct RibbonPiece {
        pa: [f64; 2],
        qa: [f64; 2],
        oa: f64,
        pb: [f64; 2],
        qb: [f64; 2],
        ob: f64,
    }
    for i in 0..m {
        let (p0, q0, o0) = ring[i];
        let (p1, q1, o1) = ring[(i + 1) % m];
        let pieces: [Option<RibbonPiece>; 2] = if (o0 < 0.0 && o1 > 0.0) || (o0 > 0.0 && o1 < 0.0) {
            let alpha = -o0 / (o1 - o0);
            let pz = [
                p0[0] + (p1[0] - p0[0]) * alpha,
                p0[1] + (p1[1] - p0[1]) * alpha,
            ];
            [
                Some(RibbonPiece {
                    pa: p0,
                    qa: q0,
                    oa: o0,
                    pb: pz,
                    qb: pz,
                    ob: 0.0,
                }),
                Some(RibbonPiece {
                    pa: pz,
                    qa: pz,
                    oa: 0.0,
                    pb: p1,
                    qb: q1,
                    ob: o1,
                }),
            ]
        } else {
            [
                Some(RibbonPiece {
                    pa: p0,
                    qa: q0,
                    oa: o0,
                    pb: p1,
                    qb: q1,
                    ob: o1,
                }),
                None,
            ]
        };
        for RibbonPiece {
            pa,
            qa,
            oa,
            pb,
            qb,
            ob,
        } in pieces.into_iter().flatten()
        {
            let edge_len = far2(qa, qb);
            if edge_len.is_finite() && edge_len > 1e-9 {
                q_edges.push((qa, qb));
            }
            if oa < 0.0 || ob < 0.0 {
                push_quad([pa, pb, qb, qa], &mut in_quads, &mut in_boxes);
            } else if oa > 0.0 || ob > 0.0 {
                push_quad([pa, pb, qb, qa], &mut out_quads, &mut out_boxes);
            }
        }
    }
    let ne = q_edges.len();
    if ne < 3 {
        return Vec::new();
    }

    let in_grid = SpatialGrid::new(&in_boxes);
    let out_grid = SpatialGrid::new(&out_boxes);
    let is_inside = |pt: [f64; 2]| -> bool {
        let in_eroded = in_grid.any_at(pt, |idx| {
            let b = in_boxes[idx];
            pt[0] >= b[0]
                && pt[0] <= b[2]
                && pt[1] >= b[1]
                && pt[1] <= b[3]
                && quad_contains(&in_quads[idx], pt)
        });
        if in_eroded {
            return false;
        }
        if path.base_strips.contains(pt) {
            return true;
        }
        out_grid.any_at(pt, |idx| {
            let b = out_boxes[idx];
            pt[0] >= b[0]
                && pt[0] <= b[2]
                && pt[1] >= b[1]
                && pt[1] <= b[3]
                && quad_contains(&out_quads[idx], pt)
        })
    };

    // 3. Detect all pairwise non-adjacent self-intersections via spatial grid.
    const SNAP: f64 = 1e-5;
    let pad = 2.0 * SNAP;
    let e_boxes: Vec<[f64; 4]> = q_edges
        .iter()
        .map(|&(a, b)| {
            [
                a[0].min(b[0]) - pad,
                a[1].min(b[1]) - pad,
                a[0].max(b[0]) + pad,
                a[1].max(b[1]) + pad,
            ]
        })
        .collect();
    let e_grid = SpatialGrid::new(&e_boxes);
    let mut splits: Vec<Vec<f64>> = vec![Vec::new(); ne];
    let mut any_cross = false;
    e_grid.for_each_pair(|i, j| {
        if j == i + 1 || (i == 0 && j == ne - 1) {
            return;
        }
        let (bi, bj) = (e_boxes[i], e_boxes[j]);
        if bi[2] < bj[0] || bj[2] < bi[0] || bi[3] < bj[1] || bj[3] < bi[1] {
            return;
        }
        let (left, right) = splits.split_at_mut(j);
        if segment_splits(
            q_edges[i].0,
            q_edges[i].1,
            q_edges[j].0,
            q_edges[j].1,
            &mut left[i],
            &mut right[0],
        ) {
            any_cross = true;
        }
    });

    // Fast path: no self-intersections in Q.
    if !any_cross {
        let mut poly: Vec<[f64; 2]> = q_edges.iter().map(|e| e.0).collect();
        let area = signed_area_2d(&poly);
        if !area.is_finite() || area.abs() <= 1e-6 {
            return Vec::new();
        }
        let pt = simple_interior_point(&poly);
        if !finite2(pt) || !is_inside(pt) {
            return Vec::new();
        }
        if area * path.side < 0.0 {
            poly.reverse();
        }
        return vec![poly.into_iter().map(|p| Point::new(p[0], p[1])).collect()];
    }

    // 4. Build planar half-edge arrangement from split segments.
    let mut verts: Vec<[f64; 2]> = Vec::with_capacity(ne + 16);
    let mut vmap: rustc_hash::FxHashMap<(i64, i64), usize> = rustc_hash::FxHashMap::default();
    let mut get_vert = |p: [f64; 2]| -> usize {
        let kx = (p[0] / SNAP).round() as i64;
        let ky = (p[1] / SNAP).round() as i64;
        for dx in -1..=1_i64 {
            for dy in -1..=1_i64 {
                if let Some(&vi) = vmap.get(&(kx.saturating_add(dx), ky.saturating_add(dy)))
                    && far2(verts[vi], p) <= SNAP * 2.0
                {
                    return vi;
                }
            }
        }
        let vi = verts.len();
        verts.push(p);
        vmap.insert((kx, ky), vi);
        vi
    };

    let mut undir: Vec<(usize, usize)> = Vec::with_capacity(ne + 32);
    for (i, &(a, b)) in q_edges.iter().enumerate() {
        let ts = &mut splits[i];
        ts.sort_by(f64::total_cmp);
        let mut prev_v = get_vert(a);
        let mut last_t = 0.0;
        for &t in ts.iter() {
            if t - last_t <= 1e-12 {
                continue;
            }
            last_t = t;
            let p = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
            let v = get_vert(p);
            if v != prev_v {
                undir.push((prev_v.min(v), prev_v.max(v)));
                prev_v = v;
            }
        }
        let end_v = get_vert(b);
        if end_v != prev_v {
            undir.push((prev_v.min(end_v), prev_v.max(end_v)));
        }
    }
    undir.sort_unstable();
    undir.dedup();
    if undir.len() < 3 {
        return Vec::new();
    }

    // Half-edge table: undirected edge `idx` -> half-edges `2*idx` (u->v) and `2*idx + 1` (v->u).
    let n_he = undir.len() * 2;
    let mut he_from = Vec::with_capacity(n_he);
    let mut he_to = Vec::with_capacity(n_he);
    let mut he_ang = Vec::with_capacity(n_he);
    let mut out_he: Vec<Vec<usize>> = vec![Vec::new(); verts.len()];
    let mut segs: Vec<([f64; 2], [f64; 2])> = Vec::with_capacity(undir.len());
    let mut seg_boxes: Vec<[f64; 4]> = Vec::with_capacity(undir.len());
    const SEG_PAD: f64 = 1e-6;
    for &(u, v) in &undir {
        let (pu, pv) = (verts[u], verts[v]);
        segs.push((pu, pv));
        seg_boxes.push([
            pu[0].min(pv[0]) - SEG_PAD,
            pu[1].min(pv[1]) - SEG_PAD,
            pu[0].max(pv[0]) + SEG_PAD,
            pu[1].max(pv[1]) + SEG_PAD,
        ]);
        let d = [pv[0] - pu[0], pv[1] - pu[1]];
        let h0 = he_from.len();
        he_from.push(u);
        he_to.push(v);
        he_ang.push(d[1].atan2(d[0]));
        out_he[u].push(h0);
        let h1 = he_from.len();
        he_from.push(v);
        he_to.push(u);
        he_ang.push((-d[1]).atan2(-d[0]));
        out_he[v].push(h1);
    }

    let mut pos_in_out = vec![0usize; n_he];
    for list in &mut out_he {
        list.sort_by(|&a, &b| he_ang[a].total_cmp(&he_ang[b]));
        for (idx, &h) in list.iter().enumerate() {
            pos_in_out[h] = idx;
        }
    }
    let mut next_he = vec![0usize; n_he];
    for h in 0..n_he {
        let v = he_to[h];
        let tw = h ^ 1;
        let ol = &out_he[v];
        next_he[h] = ol[(pos_in_out[tw] + ol.len() - 1) % ol.len()];
    }

    // 5. Walk elementary faces and classify each via a guaranteed interior ray sample.
    let seg_grid = SpatialGrid::new(&seg_boxes);
    let mut he_face = vec![usize::MAX; n_he];
    let mut face_inside: Vec<bool> = Vec::new();
    let mut face_hes: Vec<usize> = Vec::new();
    let mut face_pts: Vec<[f64; 2]> = Vec::new();
    for h0 in 0..n_he {
        if he_face[h0] != usize::MAX {
            continue;
        }
        let fid = face_inside.len();
        face_hes.clear();
        face_pts.clear();
        let mut h = h0;
        while he_face[h] == usize::MAX {
            he_face[h] = fid;
            face_hes.push(h);
            face_pts.push(verts[he_from[h]]);
            h = next_he[h];
        }
        let area = signed_area_2d(&face_pts);
        // `undir` is one connected closed-ring graph: bounded faces have `area > 0`, while the
        // unique unbounded exterior face has `area < 0` and is always outside.
        if !area.is_finite() || area <= 1e-6 || face_pts.len() < 3 {
            face_inside.push(false);
            continue;
        }
        // Pick up to two longest edges of the face and cast onto its `(-dy, +dx)` face side.
        let mut ranked: Vec<(f64, usize)> = face_hes
            .iter()
            .map(|&he| (far2(verts[he_from[he]], verts[he_to[he]]), he))
            .collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut sample_pt: Option<[f64; 2]> = None;
        let mut escaped = false;
        'edges: for &(_, he) in ranked.iter().take(3) {
            let (a, b) = (verts[he_from[he]], verts[he_to[he]]);
            let d = [b[0] - a[0], b[1] - a[1]];
            let len = d[0].hypot(d[1]);
            if len < 1e-12 {
                continue;
            }
            let nrm = [-d[1] / len, d[0] / len];
            let seg_idx = he / 2;
            for frac in [0.5, 0.37, 0.63, 0.23, 0.77] {
                let mid = [a[0] + d[0] * frac, a[1] + d[1] * frac];
                let (min_t, grazed) = seg_grid.ray_nearest_hit(mid, nrm, &segs, seg_idx);
                if !grazed {
                    if min_t.is_finite() {
                        sample_pt =
                            Some([mid[0] + nrm[0] * 0.5 * min_t, mid[1] + nrm[1] * 0.5 * min_t]);
                    } else {
                        escaped = true;
                    }
                    break 'edges;
                }
                if sample_pt.is_none() && min_t.is_finite() {
                    sample_pt =
                        Some([mid[0] + nrm[0] * 0.5 * min_t, mid[1] + nrm[1] * 0.5 * min_t]);
                }
            }
        }
        let inside = if escaped {
            false
        } else {
            sample_pt.is_some_and(&is_inside)
        };
        face_inside.push(inside);
    }

    // 6. Keep boundary half-edges separating an `inside` face from an `outside` face, and trace loops.
    let mut kept = vec![false; n_he];
    let mut kept_list: Vec<usize> = Vec::new();
    for h in 0..n_he {
        if face_inside[he_face[h]] && !face_inside[he_face[h ^ 1]] {
            kept[h] = true;
            kept_list.push(h);
        }
    }
    let mut used = vec![false; n_he];
    let mut outlines: Vec<Vec<Point>> = Vec::new();
    for &h0 in &kept_list {
        if used[h0] {
            continue;
        }
        let mut poly: Vec<[f64; 2]> = Vec::new();
        let mut h = h0;
        while !used[h] {
            used[h] = true;
            poly.push(verts[he_from[h]]);
            let v = he_to[h];
            let tw = h ^ 1;
            let ol = &out_he[v];
            let idx = pos_in_out[tw];
            // Turn sharpest right (consistent with face walk) to separate kissing pinch loops cleanly.
            let next = (1..ol.len())
                .map(|step| ol[(idx + ol.len() - step) % ol.len()])
                .find(|&cand| kept[cand] && !used[cand]);
            match next {
                Some(nh) => h = nh,
                None => break,
            }
        }
        let area = signed_area_2d(&poly);
        if poly.len() >= 3 && area.is_finite() && area.abs() > 1e-3 {
            // Preserve the base path's sign convention (outer loops match `path.side`,
            // holes keep the opposite sign so net signed area equals outer minus hole).
            if path.side < 0.0 {
                poly.reverse();
            }
            outlines.push(poly.into_iter().map(|p| Point::new(p[0], p[1])).collect());
        }
    }
    outlines
}

/// The sample of a closed path at parameter `u` (segment index + t), between its two
/// neighbours.
fn sample_at(sampled: &SampledPath, u: f64) -> Option<Sample> {
    let samples = &sampled.samples;
    if samples.is_empty() || !u.is_finite() {
        return None;
    }
    let u = u.rem_euclid(sampled.total_u.max(1.0));
    let k = samples.partition_point(|s| s.u < u);
    if k == 0 {
        return Some(samples[0]);
    }
    if k == samples.len() {
        let a = samples.last()?;
        let b = &samples[0];
        let span = sampled.total_u - a.u;
        let f = if span > 1e-12 { (u - a.u) / span } else { 1.0 };
        let mix = |x: f64, y: f64| x + (y - x) * f;
        let near = if f < 0.5 { a } else { b };
        return Some(Sample {
            at: [mix(a.at[0], b.at[0]), mix(a.at[1], b.at[1])],
            way: mix(a.way, sampled.around),
            u,
            ..*near
        });
    }
    let (a, b) = (samples.get(k - 1)?, samples.get(k)?);
    let f = if b.u > a.u {
        (u - a.u) / (b.u - a.u)
    } else {
        1.0
    };
    let mix = |a: f64, b: f64| a + (b - a) * f;
    let near = if f < 0.5 { a } else { b };
    Some(Sample {
        at: [mix(a.at[0], b.at[0]), mix(a.at[1], b.at[1])],
        way: mix(a.way, b.way),
        u,
        ..*near
    })
}

/// Point and outward unit normal of a closed path at parameter `u` (segment index + t).
pub fn path_frame(path: &BezierPath, u: f64) -> Option<([f64; 2], [f64; 2])> {
    sample_at(&path_samples(path), u).map(|s| (s.at, s.normal))
}

/// Position, incoming normal and outgoing normal at a feather handle.
pub type FeatherFrame = ([f64; 2], [f64; 2], [f64; 2]);

/// The handle's frame at its position on the mask.
/// At a vertex the two ends of the adjacent segments share the same position.
pub fn feather_frame(path: &BezierPath, point: &bae_model::FeatherPoint) -> Option<FeatherFrame> {
    let u = f64::from(point.segment) + point.t;
    let samples = path_samples(path);
    let at = sample_at(&samples, u)?;
    if point.t == 0. || point.t == 1. {
        Some((
            at.at,
            sample_at(&samples, u - 1e-6)?.normal,
            sample_at(&samples, u + 1e-6)?.normal,
        ))
    } else {
        Some((at.at, at.normal, at.normal))
    }
}

/// Outlines of a closed path between its inner (`f` = 0) and outer (`f` = 1)
/// variable-width feather boundaries (its `feather` points), for one fraction after
/// the other, layer pixels. One can be in several parts, or nowhere.
pub fn feather_offsets(path: &BezierPath, fractions: &[f64]) -> Vec<Vec<Point>> {
    feather_offsets_at(path, fractions, 0.0)
}

fn feather_offsets_at(path: &BezierPath, fractions: &[f64], expansion: f64) -> Vec<Vec<Point>> {
    let base = path_samples(path);
    if base.is_empty() || path.feather.is_empty() {
        return Vec::new();
    }
    let (mut outer, mut inner) = (Vec::new(), Vec::new());
    for f in &path.feather {
        if !f.t.is_finite() || !f.radius.is_finite() {
            continue;
        }
        let (u, r) = signed(f);
        let Some(s) = sample_at(&base, u) else {
            continue;
        };
        let point = Reach {
            at: s.way,
            radius: r.abs().min(FEATHER_MAX_RADIUS),
            tension: if f.tension.is_finite() {
                f.tension.clamp(0.0, 1.0)
            } else {
                0.0
            },
            hold: f.hold,
        };
        // Preserve zero-radius pin points on their own side instead of dropping them.
        if f.inner || f.radius < 0.0 {
            inner.push(point);
        } else {
            outer.push(point);
        }
    }
    if outer.is_empty() && inner.is_empty() {
        return Vec::new();
    }
    outer.sort_by(|a, b| a.at.total_cmp(&b.at));
    inner.sort_by(|a, b| a.at.total_cmp(&b.at));
    let [outer, inner] = [&outer, &inner].map(|points| Radii::new(points, base.around));
    let refined = refine_samples(path, &base, &outer, &inner, expansion.abs());
    let beside = Beside::new(&refined, |s| {
        [outer.at(s.way) + expansion, inner.at(s.way) - expansion]
    });
    let outlines = fractions.iter().flat_map(|f| outlines_beside(&beside, *f));
    outlines.collect()
}

/// The feather contours of a closed mask path, in layer pixels. Coverage
/// across the band is the share of contours around a point: evenly spaced
/// contours give Feather Falloff Linear's straight ramp; Smooth (AE's default)
/// spaces them by the inverse of smoothstep, so the ramp is `3t² − 2t³` (both
/// measured in AE 26.2.1 across a 30 px feather point, 2026-12-02).
pub fn feather_contours(m: &RenderMask) -> Vec<Vec<Point>> {
    feather_contours_of(m, &m.shape, 0.)
}

/// Geometry at each shutter time, or just the frame when the mask is still.
fn samples(m: &RenderMask) -> impl Iterator<Item = (&BezierPath, f32)> {
    let frame = m.motion.is_empty().then_some((&m.shape, m.expansion));
    frame
        .into_iter()
        .chain(m.motion.iter().map(|s| (&s.shape, s.expansion)))
}

/// Smooth convex contours have no hidden joins until an edge collapses.
/// Compute the offset of every vertex once for the whole shutter.
fn convex_offsets(shape: &BezierPath, fine: f64, reach: f64) -> Option<Vec<(Point, kurbo::Vec2)>> {
    if !shape.closed {
        return None;
    }
    let points = polygons(&to_bez_path(shape), fine).pop()?;
    let n = points.len();
    let mut offsets = Vec::with_capacity(n);
    let mut turn = 0.;
    let mut side = 0.;
    for i in 0..n {
        let p = points[i];
        let a = (p - points[(i + n - 1) % n]).normalize();
        let b = (points[(i + 1) % n] - p).normalize();
        let cross = a.cross(b);
        if a.dot(b) < 0.99 || side * cross < 0. {
            return None;
        }
        if cross != 0. {
            side = cross.signum();
        }
        turn += cross.abs().asin();
        let v = (a + b) / (1. + a.dot(b));
        offsets.push((p, kurbo::Vec2::new(v.y, -v.x)));
    }
    // A convex path turns just once. Fall back for loops and for
    // contractions that reverse even one of the parallel edges.
    if (turn - std::f64::consts::TAU).abs() > 1e-5 {
        return None;
    }
    for i in 0..n {
        let (p, v) = offsets[i];
        let (q, w) = offsets[(i + 1) % n];
        if ((q - p) - (w - v) * (reach * side)).dot(q - p) <= 0. {
            return None;
        }
    }
    for (_, v) in &mut offsets {
        *v *= side;
    }
    Some(offsets)
}

/// When only expansion moves, the normals, corners and nearest-edge index
/// are the same for every sample. Reuse them across the entire shutter.
fn expanded<'a>(
    shape: &'a BezierPath,
    distance: f64,
    reach: f64,
    cached: &mut Option<(&'a BezierPath, Beside)>,
) -> Vec<Vec<Point>> {
    let fraction = 0.5 + 0.5 * distance / reach;
    if let Some((previous, beside)) = cached
        && *previous == shape
    {
        return outlines_beside(beside, fraction);
    }
    // A hard edge needs finer spacing than a feathered band.
    let points = path_samples_along(shape, 2.);
    if points.is_empty() {
        return Vec::new();
    }
    let beside = Beside::new(&points, |_| [reach; 2]);
    let contours = outlines_beside(&beside, fraction);
    *cached = Some((shape, beside));
    contours
}

/// [`feather_contours`] of one of the mask's paths (a motion-blur sample).
fn feather_contours_of(m: &RenderMask, shape: &BezierPath, expansion: f64) -> Vec<Vec<Point>> {
    if shape.feather.is_empty() {
        return Vec::new();
    }
    let fractions: Vec<f64> = (1..=FEATHER_STEPS)
        .map(|k| {
            let y = (k as f64 - 0.5) / FEATHER_STEPS as f64;
            if m.linear_falloff {
                y
            } else {
                // t with 3t² − 2t³ = y.
                0.5 - ((1.0 - 2.0 * y).asin() / 3.0).sin()
            }
        })
        .collect();
    feather_offsets_at(shape, &fractions, expansion)
}

/// How a mask's expansion outline modifies its coverage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Expansion {
    /// No expansion.
    None,
    /// Union with the outline (expansion > 0).
    Grow,
    /// Minus the outline (expansion < 0).
    Shrink,
}

/// Mask Expansion's outline: the raster's texels within `distance` of the
/// path, as tiles. A tile wholly within the distance is covered; a tile on
/// its boundary lists the path segments that can be nearest to its texels,
/// and the GPU takes the distance to them per texel, anti-aliased over one
/// texel. Tiles wholly beyond the distance are left out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outline {
    /// The Mask Expansion in layer pixels.
    pub distance: f32,
    /// Shutter samples that share the same distance field, if any.
    pub shutter: Vec<f32>,
    /// The tiles within reach of the distance.
    pub tiles: Vec<OutlineTile>,
    /// Path segments `[x0, y0, x1, y1]` in layer pixels from the raster's
    /// origin: the boundary tiles' lists one after the other.
    pub segments: Vec<[f32; 4]>,
}

/// One tile of an [`Outline`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OutlineTile {
    /// Its texels `x0, y0, x1, y1` in the raster.
    pub texels: [u32; 4],
    /// First of its segments and how many (none: wholly within the distance).
    pub segments: [u32; 2],
}

/// Largest side (texels) of an outline tile on the boundary.
const OUTLINE_TILE: u32 = 16;

/// Distance from `p` to the segment `s` (`[x0, y0, x1, y1]`).
fn point_segment(p: [f64; 2], s: &[f64; 4]) -> f64 {
    let (dx, dy) = (s[2] - s[0], s[3] - s[1]);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((p[0] - s[0]) * dx + (p[1] - s[1]) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p[0] - s[0] - t * dx).hypot(p[1] - s[1] - t * dy)
}

/// Distance from `p` to the rectangle `r` (`[x0, y0, x1, y1]`).
fn point_rect(p: [f64; 2], r: &[f64; 4]) -> f64 {
    let dx = (r[0] - p[0]).max(p[0] - r[2]).max(0.0);
    let dy = (r[1] - p[1]).max(p[1] - r[3]).max(0.0);
    dx.hypot(dy)
}

fn corners(r: &[f64; 4]) -> [[f64; 2]; 4] {
    [[r[0], r[1]], [r[2], r[1]], [r[0], r[3]], [r[2], r[3]]]
}

/// Nearest and farthest distance from the rectangle `r` to the segment `s`
/// (the farthest at a corner: the distance to a segment is convex).
fn rect_segment(r: &[f64; 4], s: &[f64; 4]) -> (f64, f64) {
    let to_corners = corners(r).map(|c| point_segment(c, s));
    let far = to_corners.iter().copied().fold(0.0, f64::max);
    // Liang–Barsky: does the segment touch the rectangle?
    let (dx, dy) = (s[2] - s[0], s[3] - s[1]);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    let mut touches = true;
    for (p, q) in [
        (-dx, s[0] - r[0]),
        (dx, r[2] - s[0]),
        (-dy, s[1] - r[1]),
        (dy, r[3] - s[1]),
    ] {
        if p == 0.0 {
            touches &= q >= 0.0;
        } else if p < 0.0 {
            t0 = t0.max(q / p);
        } else {
            t1 = t1.min(q / p);
        }
    }
    if touches && t0 <= t1 {
        return (0.0, far);
    }
    // Apart, two convex shapes are nearest at a vertex of one of them.
    let near = to_corners
        .into_iter()
        .chain([point_rect([s[0], s[1]], r), point_rect([s[2], s[3]], r)])
        .fold(f64::INFINITY, f64::min);
    (near, far)
}

/// The [`Outline`] of the path `segments` (layer pixels from the raster's
/// origin) at `distance` on a raster of `texels` at `pixel_scale`: a quadtree
/// over the texel centres, keeping per node only the segments that can be
/// nearest to one of them within reach of the distance.
fn outline(
    segments: &[[f64; 4]],
    distance: f64,
    shutter: Vec<f32>,
    pixel_scale: [f64; 2],
    texels: [u32; 2],
) -> Outline {
    let mut out = Outline {
        shutter,
        distance: distance as f32,
        ..Outline::default()
    };
    // Coverage ramps over one texel across the distance, and counts the cells
    // it touches (see `mask.wgsl`).
    let margin = (0.5 + 1.0 / 16.0) * pixel_scale[0].max(pixel_scale[1]);
    let (lo, hi) =
        out.shutter
            .iter()
            .fold((distance - margin, distance + margin), |(lo, hi), d| {
                let r = f64::from(d.abs());
                (lo.min(r - margin), hi.max(r + margin))
            });
    let mut stack: Vec<([u32; 4], Vec<u32>)> = Vec::new();
    if texels[0] > 0 && texels[1] > 0 && !segments.is_empty() {
        stack.push((
            [0, 0, texels[0], texels[1]],
            (0..segments.len() as u32).collect(),
        ));
    }
    while let Some((t, candidates)) = stack.pop() {
        // The texel centres' bounds, in layer pixels.
        let centres = [
            (f64::from(t[0]) + 0.5) * pixel_scale[0],
            (f64::from(t[1]) + 0.5) * pixel_scale[1],
            (f64::from(t[2]) - 0.5) * pixel_scale[0],
            (f64::from(t[3]) - 0.5) * pixel_scale[1],
        ];
        let reach: Vec<(f64, f64)> = candidates
            .iter()
            .map(|&i| rect_segment(&centres, &segments[i as usize]))
            .collect();
        let near = reach.iter().map(|r| r.0).fold(f64::INFINITY, f64::min);
        // Every centre has a segment at most this far.
        let far = reach.iter().map(|r| r.1).fold(f64::INFINITY, f64::min);
        if near >= hi {
            continue;
        }
        if far <= lo {
            out.tiles.push(OutlineTile {
                texels: t,
                segments: [0, 0],
            });
            continue;
        }
        // A segment farther than `far` from every centre is nobody's nearest.
        let keep: Vec<u32> = candidates
            .iter()
            .zip(&reach)
            .filter(|(_, r)| r.0 <= far.min(hi))
            .map(|(i, _)| *i)
            .collect();
        let (w, h) = (t[2] - t[0], t[3] - t[1]);
        if w <= OUTLINE_TILE && h <= OUTLINE_TILE {
            out.tiles.push(OutlineTile {
                texels: t,
                segments: [out.segments.len() as u32, keep.len() as u32],
            });
            out.segments
                .extend(keep.iter().map(|&i| segments[i as usize].map(|v| v as f32)));
            continue;
        }
        let xm = if w > OUTLINE_TILE { t[0] + w / 2 } else { t[2] };
        let ym = if h > OUTLINE_TILE { t[1] + h / 2 } else { t[3] };
        for (x0, x1) in [(t[0], xm), (xm, t[2])] {
            for (y0, y1) in [(t[1], ym), (ym, t[3])] {
                if x0 < x1 && y0 < y1 {
                    stack.push(([x0, y0, x1, y1], keep.clone()));
                }
            }
        }
    }
    out
}

/// One mask, rasterised and feathered on its own buffer.
#[derive(Clone, Debug)]
pub struct MaskRaster {
    /// Mode (how it merges into the masks above).
    pub mode: MaskMode,
    /// Mask value `m = value[0] + value[1] · coverage` (inversion and opacity).
    pub value: [f32; 2],
    /// Expansion outline usage.
    pub expansion: Expansion,
    /// The expansion outline (empty without expansion).
    pub outline: Outline,
    /// Edges in raster texels.
    pub edges: Vec<MaskEdge>,
    /// Right bound of all edges (texels, at most the raster width): the edge
    /// quads reach the texel containing it, beyond which windings cancel.
    pub xmax: f32,
    /// Raster region in layer pixels.
    pub rect: IRect,
    /// Layer pixels per raster texel along x and y (reduced separately for
    /// large feathers).
    pub pixel_scale: [f64; 2],
    /// Gaussian sigma in raster texels (x, y); 0 = no feather on that axis.
    pub sigma: [f32; 2],
    /// The texels drawn (x0, y0, x1, y1 of the raster's texels): all of them
    /// for a layer shown whole; for a layer the view cuts off, the part it
    /// shows plus the blur's reach, snapped out to [`WINDOW_GRID`] texels.
    pub window: [u32; 4],
}

impl MaskRaster {
    /// Size in texels of what is drawn (the window).
    pub fn texels(&self) -> [u32; 2] {
        let [x0, y0, x1, y1] = self.window;
        [x1 - x0, y1 - y0]
    }

    /// The whole raster's size in texels.
    pub fn full_texels(&self) -> [u32; 2] {
        texels_xy(self.rect, self.pixel_scale)
    }

    /// The window covering `visible` (layer pixels): its texels plus what the
    /// feather and the bilinear reads reach, snapped out to [`WINDOW_GRID`]
    /// texels (it changes only when the visible part crosses a grid line).
    fn window_for(&self, visible: IRect) -> [u32; 4] {
        let reach = self.sigma.map(|s| kernel_radius(s) as i64 + 2);
        let full = self.full_texels();
        let origin = [f64::from(self.rect.x0), f64::from(self.rect.y0)];
        let lo = [visible.x0, visible.y0];
        let hi = [visible.x1, visible.y1];
        let mut w = [0u32; 4];
        for i in 0..2 {
            let a =
                ((f64::from(lo[i]) - origin[i]) / self.pixel_scale[i]).floor() as i64 - reach[i];
            let b = ((f64::from(hi[i]) - origin[i]) / self.pixel_scale[i]).ceil() as i64 + reach[i];
            w[i] = snap_down(a).clamp(0, i64::from(full[i])) as u32;
            w[i + 2] = snap_up(b).clamp(i64::from(w[i]), i64::from(full[i])) as u32;
        }
        w
    }
}

/// Grid (texels of a raster, from its origin) the window of a layer cut off
/// by the view snaps out to.
pub const WINDOW_GRID: i64 = 128;

fn snap_down(v: i64) -> i64 {
    v.div_euclid(WINDOW_GRID) * WINDOW_GRID
}

fn snap_up(v: i64) -> i64 {
    (v + WINDOW_GRID - 1).div_euclid(WINDOW_GRID) * WINDOW_GRID
}

/// The mask stage of a layer.
#[derive(Clone, Debug)]
pub struct MaskNode {
    /// The layer.
    pub layer: PrimPath,
    /// Active masks, top first.
    pub rasters: Vec<MaskRaster>,
    /// Initial accumulator value (1 when the first mask subtracts, intersects or
    /// darkens).
    pub init: f32,
    /// Accumulator region in layer pixels (with one mask, the raster itself is
    /// the output and this is unused).
    pub rect: IRect,
    /// Layer pixels per accumulator texel.
    pub pixel_scale: f64,
    /// The accumulator texels drawn ([`MaskRaster::window`]).
    pub window: [u32; 4],
}

impl MaskNode {
    /// The output is the single raster's coverage (the draw applies its value)
    /// rather than a combined accumulator.
    pub fn is_single(&self) -> bool {
        self.rasters.len() == 1
    }
}

/// The masks of a layer that affect its alpha (closed, mode not None), and how
/// they start.
pub(crate) struct MaskStack<'a> {
    masks: Vec<Cow<'a, RenderMask>>,
    init: f32,
}

impl<'a> MaskStack<'a> {
    /// `None` when no mask affects alpha (AE-CMP-036: open paths and None masks
    /// never do).
    pub fn new(masks: &'a [RenderMask]) -> Option<Self> {
        let mut masks: Vec<Cow<'_, RenderMask>> = masks
            .iter()
            .filter(|m| m.mode != MaskMode::None && m.shape.closed)
            .map(Cow::Borrowed)
            .collect();
        let first = masks.first_mut()?;
        // The first of all taken away from the layer is what is left added: its
        // opacity is that of the rest, and inside nothing stays (AE 26.2.1).
        if first.mode == MaskMode::Subtract {
            let first = first.to_mut();
            first.mode = MaskMode::Add;
            first.inverted = !first.inverted;
        }
        let init = match first.mode {
            MaskMode::Intersect | MaskMode::Darken => 1.0,
            _ => 0.0,
        };
        Some(Self { masks, init })
    }

    /// What the layer draw applies to the node's output: `M = a + b · v`.
    pub fn output_value(&self) -> [f32; 2] {
        match self.masks.as_slice() {
            // With one mask the accumulator is `init` merged with `m`: `m`.
            [only] => mask_value(only),
            _ => [0.0, 1.0],
        }
    }

    /// Layer-space bounds (`unit` layer pixels at most to a pixel of AE's
    /// raster) outside which the combined mask is 0, `None` when it
    /// can be non-zero anywhere (inverted masks, a first one that subtracts).
    pub fn support(&self, unit: f64) -> Option<Rect> {
        let mut acc: Option<Rect> = if self.init > 0.0 {
            None
        } else {
            Some(Rect::default())
        };
        for m in &self.masks {
            let own = mask_support(m, unit);
            acc = match m.mode {
                MaskMode::Add | MaskMode::Lighten | MaskMode::Difference => match (acc, own) {
                    (Some(a), Some(b)) => Some(union(&a, &b)),
                    _ => None,
                },
                MaskMode::Intersect | MaskMode::Darken => match (acc, own) {
                    (Some(a), Some(b)) => Some(intersect(&a, &b)),
                    (None, b) => b,
                    (a, None) => a,
                },
                MaskMode::Subtract | MaskMode::None => acc,
            };
        }
        acc
    }

    /// Hash of everything that affects the result.
    pub fn hash_into(&self, h: &mut impl Hasher) {
        self.masks.len().hash(h);
        for m in &self.masks {
            m.hash_into(h);
        }
    }

    /// Plans the GPU work for an output covering `visible` (layer pixels) at
    /// `pixel_scale` layer pixels per texel (`unit` to a pixel AE draws the
    /// masks by, [`touched`]), of a layer whose output would
    /// cover `full` were it shown whole.
    ///
    /// The rasters are planned for `full` and only their window over
    /// `visible` is drawn: a layer the view cuts off gets the very texels it
    /// would have shown whole, whatever the cut. Rasters too large to plan
    /// whole are planned for `visible` instead (feathered ones snapped out to
    /// [`WINDOW_GRID`] layer pixels, so they change less often).
    pub fn plan(
        &self,
        layer: &PrimPath,
        full: IRect,
        visible: IRect,
        pixel_scale: f64,
        unit: f64,
    ) -> MaskNode {
        let side = |r: IRect| f64::from(r.width().max(r.height()).max(1));
        if side(full) / pixel_scale <= MAX_TEXELS {
            let rasters: Option<Vec<MaskRaster>> = self
                .masks
                .iter()
                .map(|m| {
                    let (mut r, resized) = plan_raster(m, full, pixel_scale, unit);
                    r.window = r.window_for(visible);
                    (!resized).then_some(r)
                })
                .collect();
            if let Some(rasters) = rasters {
                let acc = crate::source::texels_for(full, pixel_scale);
                let mut window = [0u32; 4];
                for i in 0..2 {
                    let (lo, hi) = if i == 0 {
                        (visible.x0 - full.x0, visible.x1 - full.x0)
                    } else {
                        (visible.y0 - full.y0, visible.y1 - full.y0)
                    };
                    let a = (f64::from(lo) / pixel_scale).floor() as i64 - 1;
                    let b = (f64::from(hi) / pixel_scale).ceil() as i64 + 1;
                    window[i] = snap_down(a).clamp(0, i64::from(acc[i])) as u32;
                    window[i + 2] =
                        snap_up(b).clamp(i64::from(window[i]), i64::from(acc[i])) as u32;
                }
                return MaskNode {
                    layer: layer.clone(),
                    rasters,
                    init: self.init,
                    rect: full,
                    pixel_scale,
                    window,
                };
            }
        }
        let pixel_scale = pixel_scale.max(side(visible) / MAX_TEXELS);
        let snapped = IRect::new(
            snap_down(i64::from(visible.x0)) as i32,
            snap_down(i64::from(visible.y0)) as i32,
            snap_up(i64::from(visible.x1)) as i32,
            snap_up(i64::from(visible.y1)) as i32,
        )
        .intersect(&full);
        let rasters = self
            .masks
            .iter()
            .map(|m| {
                let feathered = sigma_px(m, unit).iter().any(|s| *s > 0.0);
                let region = if feathered { snapped } else { visible };
                let (mut r, _) = plan_raster(m, region, pixel_scale, unit);
                let [w, h] = r.full_texels();
                r.window = [0, 0, w, h];
                r
            })
            .collect();
        let [w, h] = crate::source::texels_for(visible, pixel_scale);
        MaskNode {
            layer: layer.clone(),
            rasters,
            init: self.init,
            rect: visible,
            pixel_scale,
            window: [0, 0, w, h],
        }
    }
}

/// `m = a + b · coverage` of one mask (AE-CMP-039/040).
fn mask_value(m: &RenderMask) -> [f32; 2] {
    let opacity = m.opacity.clamp(0.0, 1.0);
    if m.inverted {
        [opacity, -opacity]
    } else {
        [0.0, opacity]
    }
}

/// Feather sigmas in layer pixels, `unit` of them to a pixel of AE's raster.
fn sigma_px(m: &RenderMask, unit: f64) -> [f64; 2] {
    // Variable-width feather: at least enough blur to smooth its contour steps.
    let (out, inn) = feather_reach(m);
    let steps = 0.5 * (out + inn) / FEATHER_STEPS as f64;
    // (Out of an expression or a damaged project it may be anything: what is
    // added to it still has to be a pixel's coordinate.)
    const FAR: f64 = 1e7;
    m.feather.map(|f| {
        (feather_sigma(f64::from(f) / unit) * unit)
            .max(steps)
            .min(FAR)
    })
}

/// Bounds where one mask's value can be non-zero (`None`: anywhere).
fn mask_support(m: &RenderMask, unit: f64) -> Option<Rect> {
    if m.opacity <= 0.0 {
        return Some(Rect::default());
    }
    if m.inverted {
        return None;
    }
    Some(geometry_support(m, unit).unwrap_or_default())
}

/// Bounds of a mask's (expanded, feathered) coverage, ignoring inversion and
/// opacity; `None` for an empty path.
fn geometry_support(m: &RenderMask, unit: f64) -> Option<Rect> {
    let mut largest = m.expansion;
    let b = samples(m)
        .filter_map(|(shape, expansion)| {
            largest = largest.max(expansion);
            path_bounds(shape)
        })
        .reduce(|a, b| union(&a, &b))?;
    let s = sigma_px(m, unit);
    // (Between feather points the band can be a little wider than at both.)
    let grow = f64::from(largest).max(0.0) + 1.25 * feather_reach(m).0 + unit.max(1.0);
    Some(Rect::new(
        b.x0 - grow - 3.0 * s[0],
        b.y0 - grow - 3.0 * s[1],
        b.x1 + grow + 3.0 * s[0],
        b.y1 + grow + 3.0 * s[1],
    ))
}

/// Bounds of a path's vertices and control points (contains the curve).
pub(crate) fn path_bounds(path: &BezierPath) -> Option<Rect> {
    let mut r = Rect::new(
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    let mut add = |p: [f64; 2]| {
        if p[0].is_finite() && p[1].is_finite() {
            r.x0 = r.x0.min(p[0]);
            r.y0 = r.y0.min(p[1]);
            r.x1 = r.x1.max(p[0]);
            r.y1 = r.y1.max(p[1]);
        }
    };
    for (i, v) in path.vertices.iter().enumerate() {
        add(*v);
        for list in [&path.in_tangents, &path.out_tangents] {
            if let Some(t) = list.get(i) {
                add([v[0] + t[0], v[1] + t[1]]);
            }
        }
    }
    (r.x0 <= r.x1 && r.y0 <= r.y1).then_some(r)
}

pub(crate) fn union(a: &Rect, b: &Rect) -> Rect {
    if a.is_empty() {
        return *b;
    }
    if b.is_empty() {
        return *a;
    }
    Rect::new(
        a.x0.min(b.x0),
        a.y0.min(b.y0),
        a.x1.max(b.x1),
        a.y1.max(b.y1),
    )
}

/// Intersection (empty rectangles stay empty).
pub(crate) fn intersect(a: &Rect, b: &Rect) -> Rect {
    let r = Rect::new(
        a.x0.max(b.x0),
        a.y0.max(b.y0),
        a.x1.min(b.x1),
        a.y1.min(b.y1),
    );
    if r.is_empty() { Rect::default() } else { r }
}

/// [`kurbo::flatten`] of a path anywhere: points nothing can be drawn at come
/// to the edge of what can ([`bae_model::drawable`]).
pub fn flatten(
    path: impl IntoIterator<Item = PathEl>,
    tolerance: f64,
    callback: impl FnMut(PathEl),
) {
    let near = |p: Point| Point::new(bae_model::drawable(p.x), bae_model::drawable(p.y));
    let path = path.into_iter().map(|el| match el {
        PathEl::MoveTo(p) => PathEl::MoveTo(near(p)),
        PathEl::LineTo(p) => PathEl::LineTo(near(p)),
        PathEl::QuadTo(a, p) => PathEl::QuadTo(near(a), near(p)),
        PathEl::CurveTo(a, b, p) => PathEl::CurveTo(near(a), near(b), near(p)),
        PathEl::ClosePath => PathEl::ClosePath,
    });
    kurbo::flatten(path, tolerance, callback);
}

/// The sub-paths of `path` as AE 26.2.1 draws them, `unit` layer pixels to a
/// pixel of its raster: a curve is halved until its control points lie within
/// 0.07 pixels of the thirds of its chord (measured; the longer way plus half
/// the shorter). Closed, no point twice.
pub fn polygons(path: &BezPath, unit: f64) -> Vec<Vec<Point>> {
    /// Curves so long are out of all bounds ([`bae_model::drawable`]).
    const HALVINGS: u32 = 12;
    let flat = 0.07 * unit;
    let mut out: Vec<Vec<Point>> = Vec::new();
    let mut last = Point::ZERO;
    let add = |out: &mut Vec<Vec<Point>>, p: Point| {
        if let Some(points) = out.last_mut()
            && points.last() != Some(&p)
        {
            points.push(p);
        }
    };
    for el in path.iter() {
        match el {
            PathEl::MoveTo(p) => {
                out.push(vec![p]);
                last = p;
            }
            PathEl::LineTo(p) => {
                add(&mut out, p);
                last = p;
            }
            PathEl::CurveTo(a, b, p) => {
                let mut left = vec![([last, a, b, p], 0)];
                while let Some((c, depth)) = left.pop() {
                    let off = |q: Point, near: Point, far: Point| {
                        let x = (q.x - (2.0 * near.x + far.x) / 3.0).abs();
                        let y = (q.y - (2.0 * near.y + far.y) / 3.0).abs();
                        x.max(y) + 0.5 * x.min(y)
                    };
                    let far = off(c[1], c[0], c[3]).max(off(c[2], c[3], c[0]));
                    if depth >= HALVINGS || (depth > 0 && far <= flat) {
                        add(&mut out, c[3]);
                        continue;
                    }
                    let [ab, bc, cd] = [0, 1, 2].map(|i| c[i].midpoint(c[i + 1]));
                    let (abc, bcd) = (ab.midpoint(bc), bc.midpoint(cd));
                    let half = abc.midpoint(bcd);
                    left.push(([half, bcd, cd, c[3]], depth + 1));
                    left.push(([c[0], ab, abc, half], depth + 1));
                }
                last = p;
            }
            // (Masks have no quadratic curves.)
            PathEl::QuadTo(_, p) => {
                add(&mut out, p);
                last = p;
            }
            PathEl::ClosePath => {}
        }
    }
    out.iter_mut().for_each(close);
    out.retain(|points| points.len() > 1);
    out
}

/// No point twice in a row in the closed line `points`.
fn close(points: &mut Vec<Point>) {
    points.dedup();
    while points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
}

/// AE's coverage counts 16 × 16 cells of a pixel, each one the shape touches
/// (26.2.1, measured: the rule is its own values to a level or so, whatever
/// the angle). That is the shape grown by half a cell all around; an edge
/// along the pixels reaches the next line between cells, and stays where it
/// is on one. The edges of `points` so moved, joined; `unit`: layer pixels to
/// a pixel.
fn touched(points: &[Point], unit: f64, mut edge: impl FnMut(Point, Point)) {
    let n = points.len();
    let after = |i: usize| if i + 1 < n { i + 1 } else { 0 };
    let next = |i: usize| points[after(i)];
    let area: f64 = (0..n)
        .map(|i| points[i].x * next(i).y - next(i).x * points[i].y)
        .sum();
    let side = if area < 0.0 { -1.0 } else { 1.0 };
    let cell = unit / 16.0;
    // `v` moved out (`way`: -1, 1) to a line between cells. On one, the cells
    // to the right and below are touched too, but for a whole pixel's.
    let snap = |v: f64, way: f64| {
        let line = (v / cell).round();
        if (v / cell - line).abs() > 1e-6 {
            (way * v / cell).ceil() * way * cell
        } else if way > 0.0 && line.rem_euclid(16.0) != 0.0 {
            (line + 1.0) * cell
        } else {
            line * cell
        }
    };
    let moved = |i: usize| {
        let (a, b) = (points[i], next(i));
        // The outward normal.
        let (nx, ny) = (side * (b.y - a.y), side * (a.x - b.x));
        if nx.abs() <= 1e-9 * ny.abs() {
            let y = snap(a.y, ny.signum());
            (Point::new(a.x, y), Point::new(b.x, y), Some(true))
        } else if ny.abs() <= 1e-9 * nx.abs() {
            let x = snap(a.x, nx.signum());
            (Point::new(x, a.y), Point::new(x, b.y), Some(false))
        } else {
            let out = kurbo::Vec2::new(nx.signum(), ny.signum()) * (0.5 * cell);
            (a + out, b + out, None)
        }
    };
    let edges: Vec<_> = (0..n).map(moved).collect();
    for i in 0..n {
        let (a, mut b, along) = edges[i];
        let (mut c, _, then) = edges[after(i)];
        let before = &edges[if i > 0 { i - 1 } else { n - 1 }];
        let mut a = a;
        // Where an edge across and one down meet, they meet in a corner.
        let corner = |flat: &Point, up: &Point| Point::new(up.x, flat.y);
        match (along, then) {
            (Some(true), Some(false)) => (b, c) = (corner(&b, &c), corner(&b, &c)),
            (Some(false), Some(true)) => (b, c) = (corner(&c, &b), corner(&c, &b)),
            _ => {}
        }
        match (before.2, along) {
            (Some(true), Some(false)) => a = corner(&before.1, &a),
            (Some(false), Some(true)) => a = corner(&a, &before.1),
            _ => {}
        }
        edge(a, b);
        if b != c {
            edge(b, c);
        }
    }
}

/// AE's vertex + relative-tangent form as a kurbo path (one closed sub-path).
pub fn to_bez_path(path: &BezierPath) -> BezPath {
    let mut out = BezPath::new();
    let n = path.vertices.len();
    if n == 0 {
        return out;
    }
    let point = |p: [f64; 2]| Point::new(bae_model::drawable(p[0]), bae_model::drawable(p[1]));
    let tangent = |list: &[[f64; 2]], k: usize| list.get(k).copied().unwrap_or([0.0, 0.0]);
    out.move_to(point(path.vertices[0]));
    let segments = if path.closed { n } else { n - 1 };
    for i in 0..segments {
        let j = (i + 1) % n;
        let (v0, v1) = (path.vertices[i], path.vertices[j]);
        let o = tangent(&path.out_tangents, i);
        let t = tangent(&path.in_tangents, j);
        if o == [0.0, 0.0] && t == [0.0, 0.0] {
            out.line_to(point(v1));
        } else {
            out.curve_to(
                point([v0[0] + o[0], v0[1] + o[1]]),
                point([v1[0] + t[0], v1[1] + t[1]]),
                point(v1),
            );
        }
    }
    if path.closed {
        out.close_path();
    }
    out
}

/// Plans one mask's raster for an output `region` (layer px) at `pixel_scale`.
/// The raster of `m` covering `region`, and whether it had to be reduced to
/// fit [`MAX_TEXELS`].
fn plan_raster(m: &RenderMask, region: IRect, pixel_scale: f64, unit: f64) -> (MaskRaster, bool) {
    if m.shape.feather.is_empty() {
        return make_raster(m, region, pixel_scale, unit);
    }
    let mut h = FxHasher::default();
    m.hash_shape_into(&mut h);
    region.hash(&mut h);
    [pixel_scale, unit].map(f64::to_bits).hash(&mut h);
    let key = h.finish();
    let kept = LAST_RASTERS.lock().get(key);
    let (mut raster, resized) = kept.unwrap_or_else(|| {
        let made = make_raster(m, region, pixel_scale, unit);
        LAST_RASTERS.lock().keep(key, &made);
        made
    });
    (raster.mode, raster.value) = (m.mode, mask_value(m));
    (raster, resized)
}

/// The last rasters of masks with feather points: their outlines take a while, and mostly they
/// are the same in the next frame.
static LAST_RASTERS: Mutex<LastRasters> = Mutex::new(LastRasters(VecDeque::new()));

/// By what they are made of, the one used last at the end.
struct LastRasters(VecDeque<(u64, (MaskRaster, bool))>);

impl LastRasters {
    /// So many of them at most, with so many edges (20 bytes each).
    const MOST: (usize, usize) = (64, 1 << 20);

    fn get(&mut self, key: u64) -> Option<(MaskRaster, bool)> {
        let i = self.0.iter().position(|(k, _)| *k == key)?;
        let found = self.0.remove(i)?;
        let raster = found.1.clone();
        self.0.push_back(found);
        Some(raster)
    }

    fn keep(&mut self, key: u64, made: &(MaskRaster, bool)) {
        self.0.push_back((key, made.clone()));
        let edges = |kept: &(u64, (MaskRaster, bool))| kept.1.0.edges.len();
        let mut all: usize = self.0.iter().map(edges).sum();
        while self.0.len() > Self::MOST.0 || all > Self::MOST.1 {
            all -= self.0.pop_front().as_ref().map_or(0, edges);
        }
    }
}

fn make_raster(m: &RenderMask, region: IRect, pixel_scale: f64, unit: f64) -> (MaskRaster, bool) {
    let sigma = sigma_px(m, unit);
    // Reduce each axis so its sigma keeps 3–6 texels: the blur costs at most
    // 37 taps per pass whatever the feather, on a buffer a fraction of the size.
    let mut reduce = sigma.map(|s| (s / pixel_scale / 3.0).floor().max(1.0));
    // Coverage needed: the output region plus the blur's reach, clipped to where
    // this mask can be non-zero.
    let support = geometry_support(m, unit);
    let rect_for = |reduce: [f64; 2]| {
        let mx = (3.0 * sigma[0] + 2.0 * pixel_scale * reduce[0]).ceil() as i32;
        let my = (3.0 * sigma[1] + 2.0 * pixel_scale * reduce[1]).ceil() as i32;
        let mut rect = IRect::new(
            region.x0 - mx,
            region.y0 - my,
            region.x1 + mx,
            region.y1 + my,
        );
        if let Some(s) = support {
            rect = rect.intersect(&s.round_out());
        }
        on_texels(rect, pixel_scale)
    };
    let mut rect = rect_for(reduce);
    let side = [
        f64::from(rect.width().max(1)),
        f64::from(rect.height().max(1)),
    ];
    let resized = (0..2).any(|i| side[i] / (pixel_scale * reduce[i]) > MAX_TEXELS);
    if resized {
        for i in 0..2 {
            reduce[i] = reduce[i].max((side[i] / (MAX_TEXELS * pixel_scale)).ceil());
        }
        rect = rect_for(reduce);
    }
    let empty = rect.is_empty();
    if empty {
        // Nothing to rasterise: a 1-texel buffer of zero coverage.
        rect = IRect::new(region.x0, region.y0, region.x0 + 1, region.y0 + 1);
    }
    let ps = [pixel_scale * reduce[0], pixel_scale * reduce[1]];
    let [tw, th] = texels_xy(rect, ps);
    let (ox, oy) = (f64::from(rect.x0), f64::from(rect.y0));
    let to_texel = |p: Point| [((p.x - ox) / ps[0]) as f32, ((p.y - oy) / ps[1]) as f32];

    let mut edges = Vec::new();
    let mut expansion_outline = Outline::default();
    let mut xmax = f32::NEG_INFINITY;
    // Motion blur: every sample's path at 1/N of the winding, so the coverage
    // is their average.
    let share = 1.0 / m.motion.len().max(1) as f32;
    // A fixed expansion still uses the single distance outline below, even
    // for a moving path. A varying one must be applied BEFORE averaging.
    // Keep the distance outline if the whole shutter stays in the same
    // 1/16-pixel coverage cell. Switching rasterizers there would flicker.
    let cell = |d: f32| (f64::from(d) * 16. / unit).round();
    let varying = m
        .motion
        .iter()
        .any(|s| s.expansion != m.expansion && cell(s.expansion) != cell(m.expansion));
    let reach = if varying {
        m.motion
            .iter()
            .map(|s| f64::from(s.expansion.abs()))
            .fold(0., f64::max)
    } else {
        0.
    };
    let fine = unit.max(ps[0].min(ps[1])).max(2e-3);
    let stationary = varying
        && m.shape.closed
        && m.shape.feather.is_empty()
        && m.motion.iter().all(|s| s.shape == m.shape);
    let convex = stationary
        .then(|| convex_offsets(&m.shape, fine, reach))
        .flatten();
    // At sharp or concave corners use the same nearest-segment distance
    // as a still mask. Compute it once, resolve each radius before blending.
    let distances =
        stationary && convex.is_none() && m.motion.iter().all(|s| s.expansion * m.expansion > 0.);
    let varying = varying && !distances;
    let mut cached = None;
    for (k, (shape, expansion)) in samples(m).enumerate() {
        if distances && k > 0 {
            break;
        }
        let shifted = varying && expansion != 0.;
        let mut contours = if empty {
            Vec::new()
        } else if shifted && shape.feather.is_empty() {
            if let Some(offsets) = &convex {
                vec![
                    offsets
                        .iter()
                        .map(|(p, v)| *p + *v * f64::from(expansion))
                        .collect(),
                ]
            } else {
                expanded(shape, f64::from(expansion), reach, &mut cached)
            }
        } else {
            feather_contours_of(m, shape, if shifted { f64::from(expansion) } else { 0. })
        };
        // A contraction can remove a sample entirely. Its share stays in
        // the denominator and it contributes no winding.
        if shifted && contours.is_empty() {
            continue;
        }
        let weight = if distances {
            1.
        } else if shape.feather.is_empty() || contours.is_empty() {
            share
        } else {
            share / FEATHER_STEPS as f32
        };
        if !empty {
            let path = to_bez_path(shape);
            edges.reserve(contours.iter().map(Vec::len).sum());
            let mut edge = |a: Point, b: Point| {
                let (p0, p1) = (to_texel(a), to_texel(b));
                if p0[1] == p1[1] {
                    return;
                }
                // Every edge counts for the right bound (edges right of the raster
                // still close the winding of the texels left of them).
                xmax = xmax.max(p0[0].max(p1[0]));
                let (ylo, yhi) = (p0[1].min(p1[1]), p0[1].max(p1[1]));
                if yhi <= 0.0 || ylo >= th as f32 || p0[0].min(p1[0]) >= tw as f32 {
                    return;
                }
                edges.push(MaskEdge { p0, p1, weight });
            };
            if contours.is_empty() {
                contours = polygons(&path, fine);
            } else {
                contours.iter_mut().for_each(close);
            }
            // (Fill closes every sub-path.)
            for points in contours.iter().filter(|points| points.len() > 1) {
                touched(points, unit, &mut edge);
            }
            // The expansion outline: of the frame's path only.
            if !varying && m.expansion.abs() > 1e-6 && k == 0 {
                let mut segments: Vec<[f64; 4]> = Vec::new();
                let (mut start, mut last) = (Point::ZERO, Point::ZERO);
                let mut segment = |a: Point, b: Point| {
                    if a != b {
                        segments.push([a.x - ox, a.y - oy, b.x - ox, b.y - oy]);
                    }
                };
                // In few lines: every texel near it looks for the nearest, and
                // AE's own outline is no closer to the curve (AE-CMP-044).
                let tolerance = (0.05 * ps[0].min(ps[1])).max(1e-4);
                flatten(path.iter(), tolerance, |el| match el {
                    PathEl::MoveTo(p) => {
                        segment(last, start);
                        (start, last) = (p, p);
                    }
                    PathEl::LineTo(p) => {
                        segment(last, p);
                        last = p;
                    }
                    PathEl::ClosePath => {
                        segment(last, start);
                        last = start;
                    }
                    PathEl::QuadTo(..) | PathEl::CurveTo(..) => {}
                });
                // The fill closes open sub-paths: so does the outline.
                segment(last, start);
                let shutter = if distances {
                    m.motion.iter().map(|s| s.expansion).collect()
                } else {
                    Vec::new()
                };
                expansion_outline = outline(
                    &segments,
                    f64::from(m.expansion.abs()),
                    shutter,
                    ps,
                    [tw, th],
                );
                if m.expansion < 0.0 {
                    // Taken away: its cells are the ones the rest leaves.
                    expansion_outline.distance *= -1.0;
                }
            }
        }
    }
    let expansion = if varying || empty || m.expansion.abs() <= 1e-6 {
        Expansion::None
    } else if m.expansion > 0.0 {
        Expansion::Grow
    } else {
        Expansion::Shrink
    };
    (
        MaskRaster {
            mode: m.mode,
            value: mask_value(m),
            expansion,
            outline: expansion_outline,
            edges,
            xmax: xmax.clamp(-1.0, tw as f32),
            rect,
            pixel_scale: ps,
            sigma: [(sigma[0] / ps[0]) as f32, (sigma[1] / ps[1]) as f32],
            window: [0, 0, tw, th],
        },
        resized,
    )
}

/// `rect` out to whole texels of `pixel_scale` pixels, counted from the
/// layer's corner: rasters then share their texels with the layer's picture
/// at a reduced resolution.
pub fn on_texels(rect: IRect, pixel_scale: f64) -> IRect {
    let texel = pixel_scale.round();
    if !(2.0..=4096.0).contains(&texel) || (pixel_scale - texel).abs() > 1e-6 || rect.is_empty() {
        return rect;
    }
    let texel = texel as i32;
    let down = |v: i32| v.div_euclid(texel) * texel;
    IRect::new(
        down(rect.x0),
        down(rect.y0),
        -down(-rect.x1),
        -down(-rect.y1),
    )
}

/// Texels covering `rect` (pixels) at `pixel_scale` pixels per texel per axis.
pub fn texels_xy(rect: IRect, pixel_scale: [f64; 2]) -> [u32; 2] {
    let n = |v: u32, s: f64| ((f64::from(v) / s.max(1e-9)) - 1e-9).ceil().max(0.0) as u32;
    [
        n(rect.width(), pixel_scale[0]),
        n(rect.height(), pixel_scale[1]),
    ]
}

/// Normalised Gaussian kernel radius (taps each side) for `sigma` texels.
pub fn kernel_radius(sigma: f32) -> u32 {
    if sigma < 0.05 {
        0
    } else {
        (3.0 * sigma).ceil() as u32
    }
}

/// `1 / Σ w(i)` for the shader's weights `w(i) = bell(i / 2σ)`, `|i| ≤ radius`.
pub fn kernel_norm(sigma: f32) -> f32 {
    let r = kernel_radius(sigma) as i32;
    if r == 0 {
        return 1.0;
    }
    let sum: f32 = (-r..=r).map(|i| bell(i as f32 / (2.0 * sigma))).sum();
    1.0 / sum
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect_path(x0: f64, y0: f64, x1: f64, y1: f64) -> BezierPath {
        BezierPath {
            vertices: vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]],
            in_tangents: vec![[0.0, 0.0]; 4],
            out_tangents: vec![[0.0, 0.0]; 4],
            closed: true,
            feather: Vec::new(),
        }
    }

    fn mask(mode: MaskMode, shape: BezierPath) -> RenderMask {
        RenderMask {
            path: PrimPath::new("/comps/c/layers/l/masks/m").unwrap(),
            shape,
            mode,
            inverted: false,
            opacity: 1.0,
            feather: [0.0, 0.0],
            expansion: 0.0,
            linear_falloff: false,
            motion: Vec::new(),
        }
    }

    /// Vertices of a damaged project, or out of an expression: a few lines,
    /// not more of them than there is memory for.
    #[test]
    fn a_path_to_nowhere_is_cut_into_few_lines() {
        let far = [1e200, f64::INFINITY];
        let path = BezierPath {
            vertices: vec![[0.0, 0.0], far, [f64::NAN, 5.0]],
            in_tangents: vec![[-1e300, 3.0]; 3],
            out_tangents: vec![[4.0, 1e300]; 3],
            closed: true,
            feather: Vec::new(),
        };
        let mut lines = 0;
        flatten(to_bez_path(&path).iter(), 0.05, |el| {
            if let PathEl::MoveTo(p) | PathEl::LineTo(p) = el {
                assert!(p.x.is_finite() && p.y.is_finite());
            }
            lines += 1;
        });
        assert!((4..200_000).contains(&lines), "{lines}");
    }

    /// The radius between feather points, along the top of a rectangle of 1800 by 600 (AE
    /// 26.2.1: its pictures' half-way line).
    #[test]
    fn feather_radii_go_as_after_effects() {
        let around = 4800.0;
        let on = |part: f64, radius: f64, tension: f64| Reach {
            at: part * 1800.0,
            radius,
            tension,
            hold: false,
        };
        let near = |points: &[Reach], ae: &[(f64, f64)], within: f64| {
            for &(part, radius) in ae {
                let got = Radii::new(points, around).at(part * 1800.0);
                assert!((got - radius).abs() < within, "{part}: {got}, not {radius}");
            }
        };
        let two = |tension| [on(0.3, 20.0, tension), on(0.7, 80.0, tension)];
        let ae = [
            (0.38, 23.2),
            (0.46, 37.9),
            (0.5, 49.5),
            (0.54, 61.1),
            (0.62, 75.9),
        ];
        near(&two(0.0), &ae, 0.8);
        let ae = [
            (0.34, 25.4),
            (0.42, 37.5),
            (0.5, 49.6),
            (0.58, 61.7),
            (0.66, 73.8),
        ];
        near(&two(1.0), &ae, 1.0);
        let three = [on(0.2, 40.0, 0.0), on(0.5, 100.0, 0.0), on(0.8, 60.0, 0.0)];
        let ae = [
            (0.211, 39.7),
            (0.345, 66.7),
            (0.478, 98.7),
            (0.611, 92.5),
            (0.745, 63.1),
        ];
        near(&three, &ae, 1.0);
        let four = [
            on(0.1, 40.0, 0.0),
            on(0.3, 100.0, 0.0),
            on(0.5, 60.0, 0.0),
            on(0.9, 120.0, 0.0),
        ];
        let ae = [
            (0.245, 89.3),
            (0.378, 89.1),
            (0.511, 59.8),
            (0.645, 77.3),
            (0.778, 111.7),
        ];
        near(&four, &ae, 1.0);
    }

    /// A closed path of `n` vertices around the middle of a picture of `size`, with a feather
    /// point on each `every`th side; `seed` says how it goes, `rough` (up to 1) how far in and out.
    fn some_path(
        n: usize,
        size: [f64; 2],
        every: usize,
        most: f64,
        rough: f64,
        seed: u64,
    ) -> BezierPath {
        let mut state = seed;
        let mut any = |low: f64, high: f64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            low + (high - low) * (state >> 33) as f64 / f64::from(1u32 << 31)
        };
        let way = std::f64::consts::TAU / n as f64;
        let mut path = BezierPath {
            closed: true,
            ..Default::default()
        };
        for i in 0..n {
            let far = 0.365 + rough * any(-0.115, 0.115);
            let (sin, cos) = (way * (i as f64 + any(-0.3, 0.3))).sin_cos();
            let at = [cos * far * size[0], sin * far * size[1]];
            let long = any(0.0, 0.5) * way;
            // (Some sides are straight, some corners sharp.)
            let along = match i % 3 {
                0 => [0.0; 2],
                _ => [-sin * long * far * size[0], cos * long * far * size[1]],
            };
            path.vertices.push(at);
            path.out_tangents.push(along);
            path.in_tangents.push(along.map(|v| -v * any(0.2, 1.0)));
            if i % every == 0 {
                path.feather.push(bae_model::FeatherPoint {
                    segment: i as u32,
                    t: any(0.0, 1.0),
                    radius: any(0.0, most),
                    tension: any(0.0, 1.0),
                    inner: any(0.0, 1.0) < 0.7,
                    ..Default::default()
                });
            }
        }
        path
    }

    /// Across 60 varied rough paths (sharp corners, large offsets, concave regions) and
    /// fractions from 0 to 1, `outlines_beside` produces only finite, non-degenerate loops whose
    /// areas stay bounded and crash-free.
    #[test]
    fn feather_outlines_are_as_if_the_whole_path_was_asked() {
        let mut total_loops = 0usize;
        let mut total_empty = 0usize;
        for seed in 0..60 {
            let size = [[1920.0, 1080.0], [300.0, 200.0], [90.0, 700.0]][seed as usize % 3];
            let most = [12.0, 60.0, 400.0, 1500.0][seed as usize % 4];
            let (n, every) = (3 + seed as usize % 9, 1 + seed as usize % 3);
            let path = some_path(n, size, every, most, 1.0, seed);
            let sampled = path_samples(&path);
            let far = |s: &Sample| {
                let wave = 0.5 + 0.5 * (s.way * 0.01).sin();
                [
                    most * wave,
                    most * (1.0 - wave) * f64::from(seed as u32 % 2),
                ]
            };
            let beside = Beside::new(&sampled, far);
            for f in [0.0, 0.2, 0.5, 0.8, 1.0] {
                let outlines = outlines_beside(&beside, f);
                if outlines.is_empty() {
                    total_empty += 1;
                }
                for loop_pts in &outlines {
                    assert!(loop_pts.len() >= 3, "path {seed} f={f}: short loop");
                    assert!(
                        loop_pts.iter().all(|p| p.x.is_finite() && p.y.is_finite()),
                        "path {seed} f={f}: non-finite vertex"
                    );
                    let pts2d: Vec<[f64; 2]> = loop_pts.iter().map(|p| [p.x, p.y]).collect();
                    assert!(
                        signed_area_2d(&pts2d).abs() > 1e-3,
                        "path {seed} f={f}: zero-area sliver"
                    );
                    total_loops += 1;
                }
            }
        }
        assert!(
            total_loops > 100 && total_empty > 0,
            "{total_loops} / {total_empty}"
        );
    }

    #[test]
    #[ignore = "benchmark"]
    fn animated_expansion_shutter_cost() {
        let circle = |x| crate::fixture::ellipse_path(520. - x, 100. - x, 1400. + x, 980. + x);
        let mut m = mask(MaskMode::Add, circle(0.));
        let region = IRect::new(0, 0, 1920, 1080);
        let [path, expansion] = [false, true].map(|expand| {
            let mut times = Vec::new();
            for frame in 0..100 {
                m.motion = (0..16)
                    .map(|i| {
                        let d = (frame % 25) as f64 + f64::from(i) / 2.;
                        crate::MaskSample {
                            shape: circle(if expand { 0. } else { d }),
                            expansion: if expand { d as f32 } else { 0. },
                        }
                    })
                    .collect();
                let start = std::time::Instant::now();
                std::hint::black_box(plan_raster(&m, region, 1., 1.));
                times.push(start.elapsed());
            }
            times.sort_unstable();
            eprintln!(
                "Expansion {expand}: median {:?}, P95 {:?}",
                times[50], times[94]
            );
            times[50].as_secs_f64()
        });
        eprintln!("Expansion / path: {:.3}", expansion / path);
        assert!(expansion <= 1.5 * path);
    }

    /// How long the outlines of one frame take. Run with
    /// `cargo test --release -p bae-render feather_outlines_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark"]
    fn feather_outlines_cost() {
        let fractions: Vec<f64> = (1..=FEATHER_STEPS).map(|k| k as f64 / 17.0).collect();
        for (name, n, every, rough) in [
            ("4 points", 4, 1, 1.0),
            ("100 points, as from Roto", 100, 1, 0.1),
            ("100 vertices, 10 points", 100, 10, 0.1),
            ("100 points, all thorns", 100, 1, 1.0),
        ] {
            let path = some_path(n, [3840.0, 2160.0], every, 320.0, rough, 7);
            let round = |_| {
                let begun = std::time::Instant::now();
                let points: usize = feather_offsets(&path, &fractions)
                    .iter()
                    .map(Vec::len)
                    .sum();
                (begun.elapsed().as_secs_f64() * 1000.0, points)
            };
            let mut rounds: Vec<(f64, usize)> = (0..41).map(round).collect();
            rounds.sort_by(|a, b| a.0.total_cmp(&b.0));
            let sampled = path_samples(&path);
            let far = |_: &Sample| [100.0, 320.0];
            let middle = |f: &dyn Fn()| {
                let mut rounds: Vec<f64> = (0..21)
                    .map(|_| {
                        let begun = std::time::Instant::now();
                        f();
                        begun.elapsed().as_secs_f64() * 1000.0
                    })
                    .collect();
                rounds.sort_by(f64::total_cmp);
                rounds[10]
            };
            let ready = middle(&|| drop(std::hint::black_box(Beside::new(&sampled, far))));
            let beside = Beside::new(&sampled, far);
            let one = middle(&|| drop(std::hint::black_box(outlines_beside(&beside, 0.3))));
            eprintln!("PERF   as wide everywhere: ready {ready:.3} ms, one outline {one:.3} ms");
            let alone = middle(&|| drop(std::hint::black_box(path_samples(&path))));
            let m = mask(MaskMode::Add, path.clone());
            let region = IRect::new(-2, -2, 3842, 2162);
            let whole = middle(&|| drop(std::hint::black_box(make_raster(&m, region, 1.0, 1.0))));
            let again = middle(&|| drop(std::hint::black_box(plan_raster(&m, region, 1.0, 1.0))));
            eprintln!("PERF   all of a frame {whole:.3} ms, the path unchanged {again:.3} ms");
            eprintln!(
                "PERF {name} at 4K: {:.3} ms, {} points, {} samples, those alone {alone:.3} ms",
                rounds[20].0,
                rounds[20].1,
                sampled.samples.len()
            );
        }
        // Interactive drag timing on a 16-segment baked Mocha X-Spline with 3 outer + 2 inner points.
        let mut xspline = bake_xspline_closed(&[
            ([500.0, 120.0], 0.5),
            ([680.0, 500.0], 0.5),
            ([280.0, 520.0], 0.5),
            ([340.0, 340.0], 0.5),
        ]);
        xspline.feather = vec![
            bae_model::FeatherPoint {
                segment: 1,
                t: 0.5,
                radius: 120.0,
                inner: false,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: 6,
                t: 0.5,
                radius: 150.0,
                inner: false,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: 13,
                t: 0.5,
                radius: 110.0,
                inner: false,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: 4,
                t: 0.7126,
                radius: 20.0,
                inner: true,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: 12,
                t: 0.3631,
                radius: 130.0,
                inner: true,
                ..Default::default()
            },
        ];
        let mut viewer_ms: Vec<f64> = (0..41)
            .map(|_| {
                let t = std::time::Instant::now();
                std::hint::black_box(feather_offsets(&xspline, &[0.0, 1.0]));
                t.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        viewer_ms.sort_by(f64::total_cmp);
        let m = mask(MaskMode::Add, xspline);
        let mut render_ms: Vec<f64> = (0..41)
            .map(|_| {
                let t = std::time::Instant::now();
                std::hint::black_box(feather_contours(&m));
                t.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        render_ms.sort_by(f64::total_cmp);
        eprintln!(
            "PERF 16-seg X-Spline (3 outer + 2 inner): viewer [0,1] {:.3} ms, renderer 16-step {:.3} ms",
            viewer_ms[20], render_ms[20]
        );
    }

    #[test]
    fn held_feather_stays_ten_pixels_wide_up_to_the_next_point() {
        let mut path = BezierPath {
            vertices: vec![[160., 140.], [480., 140.], [480., 310.], [160., 310.]],
            in_tangents: vec![[0.; 2]; 4],
            out_tangents: vec![[0.; 2]; 4],
            closed: true,
            feather: Vec::new(),
        };
        for (part, radius, hold) in [(0.25, 10., true), (0.75, 50., false)] {
            path.feather.push(bae_model::FeatherPoint {
                t: path.t_at_part(0, part),
                radius,
                hold,
                ..Default::default()
            });
        }
        let edge = |p: &BezierPath, x: f64| {
            let mut top = f64::INFINITY;
            for line in feather_offsets(p, &[1.]) {
                for (a, b) in line.iter().zip(line.iter().cycle().skip(1)) {
                    if (a.x <= x) != (b.x <= x) {
                        top = top.min(a.y + (b.y - a.y) * (x - a.x) / (b.x - a.x));
                    }
                }
            }
            top
        };
        for x in [280., 320., 360.] {
            assert!((edge(&path, x) - 130.).abs() < 0.5);
        }
        path.feather[0].corner_angle = 0.5;
        assert!((edge(&path, 320.) - 130.).abs() < 0.5);
        path.feather[0].hold = false;
        assert!(edge(&path, 320.) < 120.);
    }

    /// The outlines of a feather band end where they meet at a corner inside, and go around it
    /// outside (AE 26.2.1); where the band is wider than the shape there is none.
    #[test]
    fn feather_outlines_are_clean_at_corners() {
        let band = |radius: f64, f: f64| {
            let (w, h) = (300.0, 160.0);
            let path = BezierPath {
                vertices: vec![[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]],
                in_tangents: vec![[0.0; 2]; 4],
                out_tangents: vec![[0.0; 2]; 4],
                closed: true,
                feather: vec![bae_model::FeatherPoint {
                    segment: 0,
                    t: 0.5,
                    radius: radius.abs(),
                    tension: 0.0,
                    hold: false,
                    inner: radius < 0.0,
                    corner_angle: 0.0,
                }],
            };
            let area = |line: &Vec<Point>| {
                let next = line.iter().cycle().skip(1);
                let twice: f64 = line
                    .iter()
                    .zip(next)
                    .map(|(a, b)| a.x * b.y - b.x * a.y)
                    .sum();
                twice / 2.0
            };
            let outlines = feather_offsets(&path, &[f]);
            (outlines.len(), outlines.iter().map(area).sum::<f64>())
        };
        let near = |(parts, area): (usize, f64), expected: f64| {
            assert!(
                parts == 1 && (area / expected - 1.0).abs() < 2e-3,
                "{parts}: {area}"
            );
        };
        near(band(-40.0, 0.5), 260.0 * 120.0);
        near(band(-40.0, 0.0), 220.0 * 80.0);
        near(
            band(40.0, 1.0),
            300.0 * 160.0 + 920.0 * 40.0 + std::f64::consts::PI * 1600.0,
        );
        assert_eq!(band(-100.0, 0.0).0, 0);
        assert_eq!(band(-200.0, 0.0).0, 0);
    }

    // Minimal self-contained spline bakers for deterministic regression tests in `bae-render`.
    fn bake_bspline_closed(pts: &[([f64; 2], f64)]) -> BezierPath {
        let n = pts.len();
        let mut vertices = Vec::with_capacity(n);
        let mut in_tangents = Vec::with_capacity(n);
        let mut out_tangents = Vec::with_capacity(n);
        for i in 0..n {
            let (p, w) = pts[i];
            let prev = pts[(i + n - 1) % n].0;
            let next = pts[(i + 1) % n].0;
            let qm = [
                p[0] + (prev[0] - p[0]) * (w / 3.0),
                p[1] + (prev[1] - p[1]) * (w / 3.0),
            ];
            let qp = [
                p[0] + (next[0] - p[0]) * (w / 3.0),
                p[1] + (next[1] - p[1]) * (w / 3.0),
            ];
            let v = [0.5 * (qm[0] + qp[0]), 0.5 * (qm[1] + qp[1])];
            vertices.push(v);
            in_tangents.push([qm[0] - v[0], qm[1] - v[1]]);
            out_tangents.push([qp[0] - v[0], qp[1] - v[1]]);
        }
        BezierPath {
            vertices,
            in_tangents,
            out_tangents,
            closed: true,
            feather: Vec::new(),
        }
    }

    fn bake_xspline_closed(pts: &[([f64; 2], f64)]) -> BezierPath {
        fn fb(x: f64, p: f64) -> (f64, f64) {
            (
                x * x * x * ((10.0 - p) + (2.0 * p - 15.0) * x + (6.0 - p) * x * x),
                x * x * (3.0 * (10.0 - p) + 4.0 * (2.0 * p - 15.0) * x + 5.0 * (6.0 - p) * x * x),
            )
        }
        fn eval_span(
            p0: [f64; 2],
            p1: [f64; 2],
            p2: [f64; 2],
            p3: [f64; 2],
            s0: f64,
            s1: f64,
            u: f64,
        ) -> ([f64; 2], [f64; 2]) {
            let p0v = 2.0 * (1.0 + s0) * (1.0 + s0);
            let p1v = 2.0 * (1.0 + s1) * (1.0 + s1);
            let (a0, da0) = if s0 > 0.0 && u < s0 {
                let (v, dv) = fb((s0 - u) / (1.0 + s0), p0v);
                (v, -dv / (1.0 + s0))
            } else {
                (0.0, 0.0)
            };
            let (v1, dv1) = fb((1.0 + s1 - u) / (1.0 + s1), p1v);
            let (a1, da1) = (v1, -dv1 / (1.0 + s1));
            let (v2, dv2) = fb((u + s0) / (1.0 + s0), p0v);
            let (a2, da2) = (v2, dv2 / (1.0 + s0));
            let (a3, da3) = if s1 > 0.0 && u > 1.0 - s1 {
                let (v, dv) = fb((u + s1 - 1.0) / (1.0 + s1), p1v);
                (v, dv / (1.0 + s1))
            } else {
                (0.0, 0.0)
            };
            let den = a0 + a1 + a2 + a3;
            let dden = da0 + da1 + da2 + da3;
            let pos = [
                (a0 * p0[0] + a1 * p1[0] + a2 * p2[0] + a3 * p3[0]) / den,
                (a0 * p0[1] + a1 * p1[1] + a2 * p2[1] + a3 * p3[1]) / den,
            ];
            let der = [
                (da0 * p0[0] + da1 * p1[0] + da2 * p2[0] + da3 * p3[0] - pos[0] * dden) / den,
                (da0 * p0[1] + da1 * p1[1] + da2 * p2[1] + da3 * p3[1] - pos[1] * dden) / den,
            ];
            (pos, der)
        }
        fn fit(
            ev: &impl Fn(f64) -> ([f64; 2], [f64; 2]),
            a: f64,
            b: f64,
            depth: usize,
            out: &mut Vec<[[f64; 2]; 4]>,
        ) {
            let h = b - a;
            let (q0, d0) = ev(a);
            let (q3, d3) = ev(b);
            let b1 = [q0[0] + (h / 3.0) * d0[0], q0[1] + (h / 3.0) * d0[1]];
            let b2 = [q3[0] - (h / 3.0) * d3[0], q3[1] - (h / 3.0) * d3[1]];
            if depth < 3 {
                let err = [1.0 / 6.0, 1.0 / 3.0, 0.5, 2.0 / 3.0, 5.0 / 6.0]
                    .into_iter()
                    .map(|t| {
                        let m = 1.0 - t;
                        let c = [
                            m * m * m * q0[0]
                                + 3.0 * m * m * t * b1[0]
                                + 3.0 * m * t * t * b2[0]
                                + t * t * t * q3[0],
                            m * m * m * q0[1]
                                + 3.0 * m * m * t * b1[1]
                                + 3.0 * m * t * t * b2[1]
                                + t * t * t * q3[1],
                        ];
                        far2(c, ev(a + h * t).0)
                    })
                    .fold(0.0_f64, f64::max);
                if err > 0.15 {
                    let mid = 0.5 * (a + b);
                    fit(ev, a, mid, depth + 1, out);
                    fit(ev, mid, b, depth + 1, out);
                    return;
                }
            }
            out.push([q0, b1, b2, q3]);
        }
        let n = pts.len();
        let mut segs = Vec::new();
        for k in 0..n {
            let (p0, _) = pts[(k + n - 1) % n];
            let (p1, s0) = pts[k];
            let (p2, s1) = pts[(k + 1) % n];
            let (p3, _) = pts[(k + 2) % n];
            fit(
                &|u| eval_span(p0, p1, p2, p3, s0, s1, u),
                0.0,
                1.0,
                0,
                &mut segs,
            );
        }
        let mut vertices = vec![segs[0][0]];
        let mut in_tangents = vec![[0.0; 2]];
        let mut out_tangents = vec![[0.0; 2]];
        for [_, b1, b2, b3] in &segs {
            let last = vertices.len() - 1;
            out_tangents[last] = [b1[0] - vertices[last][0], b1[1] - vertices[last][1]];
            vertices.push(*b3);
            in_tangents.push([b2[0] - b3[0], b2[1] - b3[1]]);
            out_tangents.push([0.0; 2]);
        }
        in_tangents[0] = in_tangents.pop().unwrap();
        out_tangents.pop();
        vertices.pop();
        BezierPath {
            vertices,
            in_tangents,
            out_tangents,
            closed: true,
            feather: Vec::new(),
        }
    }

    fn max_chord(outlines: &[Vec<Point>]) -> f64 {
        outlines
            .iter()
            .flat_map(|o| {
                let n = o.len();
                (0..n).map(move |i| {
                    let (a, b) = (o[i], o[(i + 1) % n]);
                    (a.x - b.x).hypot(a.y - b.y)
                })
            })
            .fold(0.0_f64, f64::max)
    }

    fn total_signed_area(outlines: &[Vec<Point>]) -> f64 {
        outlines
            .iter()
            .map(|o| {
                let pts: Vec<[f64; 2]> = o.iter().map(|p| [p.x, p.y]).collect();
                signed_area_2d(&pts)
            })
            .sum()
    }

    /// Repro A (duplicate-junction island self-loop) & Repro B (variable inner D-loop collapse):
    /// neither uniform nor strongly asymmetric variable inner feathers emit straight chords.
    #[test]
    fn xspline_repro_a_and_repro_b_have_no_straight_chord_collapses() {
        let ctrl = [
            ([500.0, 120.0], 0.5),
            ([680.0, 500.0], 0.5),
            ([280.0, 520.0], 0.5),
            ([340.0, 340.0], 0.5),
        ];
        let base = bake_xspline_closed(&ctrl);
        assert_eq!(base.vertices.len(), 16);

        // Repro A: uniform inner r = 68, 70, 72 (previously r = 70 split into two half-loops
        // with 181 px straight chords due to a duplicate-junction self-loop).
        let mut prev_area = f64::INFINITY;
        for r in [68.0, 70.0, 72.0] {
            let mut path = base.clone();
            path.feather = vec![bae_model::FeatherPoint {
                segment: 4,
                t: 0.7126,
                radius: r,
                inner: true,
                ..Default::default()
            }];
            let ols = feather_offsets(&path, &[0.0]);
            assert_eq!(ols.len(), 1, "r={r}: expected 1 smooth loop");
            let chord = max_chord(&ols);
            assert!(chord < 10.0, "r={r}: unexpected straight chord {chord:.1}");
            let area = total_signed_area(&ols);
            assert!(area > 10_000.0 && area < prev_area, "r={r}: area={area}");
            prev_area = area;
        }

        // Repro B: variable inner feather (3 o'clock r=20, 9 o'clock r swept 1..300;
        // previously r=130 collapsed into a D-loop with 117 px & 102 px straight chords).
        let mut prev_var_area = f64::INFINITY;
        for r2 in [1.0, 20.0, 60.0, 90.0, 110.0, 130.0, 140.0, 200.0, 300.0] {
            let mut path = base.clone();
            path.feather = vec![
                bae_model::FeatherPoint {
                    segment: 4,
                    t: 0.7126,
                    radius: 20.0,
                    inner: true,
                    ..Default::default()
                },
                bae_model::FeatherPoint {
                    segment: 12,
                    t: 0.3631,
                    radius: r2,
                    inner: true,
                    ..Default::default()
                },
            ];
            let ols = feather_offsets(&path, &[0.0]);
            let chord = max_chord(&ols);
            let area = total_signed_area(&ols);
            if r2 <= 200.0 {
                assert_eq!(ols.len(), 1, "r2={r2}: expected 1 loop");
                assert!(chord < 10.0, "r2={r2}: straight chord {chord:.1}");
                assert!(
                    area > 0.0 && area < prev_var_area,
                    "r2={r2}: area {area} not strictly decreasing from {prev_var_area}"
                );
                prev_var_area = area;
            } else {
                assert!(
                    ols.is_empty(),
                    "r2={r2}: punch-through should collapse cleanly"
                );
            }
        }
    }

    /// 60-spline stress sweep (30 X-Splines + 30 B-Splines) across uniform & variable inner
    /// feathers: zero straight-chord collapses anywhere.
    #[test]
    fn sixty_splines_stress_sweep_has_zero_straight_chord_collapses() {
        for is_xspline in [true, false] {
            let w = if is_xspline { 0.5 } else { 1.0 };
            for seed in 0..30usize {
                let ang = seed as f64 * 0.21;
                let ctrl = [
                    ([400.0 + 180.0 * ang.cos(), 300.0 + 180.0 * ang.sin()], w),
                    (
                        [
                            400.0 + 200.0 * (ang + 1.8).cos(),
                            300.0 + 160.0 * (ang + 1.8).sin(),
                        ],
                        w,
                    ),
                    (
                        [
                            400.0 + 170.0 * (ang + 3.6).cos(),
                            300.0 + 190.0 * (ang + 3.6).sin(),
                        ],
                        w,
                    ),
                    (
                        [
                            400.0 + (90.0 + (seed % 5) as f64 * 20.0) * (ang + 5.0).cos(),
                            300.0 + (90.0 + (seed % 4) as f64 * 20.0) * (ang + 5.0).sin(),
                        ],
                        w,
                    ),
                ];
                let base = if is_xspline {
                    bake_xspline_closed(&ctrl)
                } else {
                    bake_bspline_closed(&ctrl)
                };
                let n_segs = base.vertices.len() as u32;
                // Uniform inner sweep.
                for r in [25.0, 45.0, 65.0, 85.0, 105.0] {
                    let mut p = base.clone();
                    p.feather = vec![bae_model::FeatherPoint {
                        segment: 0,
                        t: 0.5,
                        radius: r,
                        inner: true,
                        ..Default::default()
                    }];
                    let ols = feather_offsets(&p, &[0.0]);
                    let chord = max_chord(&ols);
                    assert!(
                        chord < 14.0,
                        "xspline={is_xspline} seed={seed} unif r={r}: chord={chord:.1}"
                    );
                }
                // Variable inner sweep.
                let mut p = base.clone();
                p.feather = vec![
                    bae_model::FeatherPoint {
                        segment: 0,
                        t: 0.5,
                        radius: 15.0,
                        inner: true,
                        ..Default::default()
                    },
                    bae_model::FeatherPoint {
                        segment: n_segs / 2,
                        t: 0.5,
                        radius: 110.0,
                        inner: true,
                        ..Default::default()
                    },
                ];
                let ols = feather_offsets(&p, &[0.0]);
                let chord = max_chord(&ols);
                assert!(
                    chord < 14.0,
                    "xspline={is_xspline} seed={seed} var: chord={chord:.1}"
                );
            }
        }
    }

    /// Dumbbell pinch-off splits cleanly into two positive lobes and discards the inverted waist;
    /// huge inward offsets past full width collapse completely to empty.
    #[test]
    fn dumbbell_pinch_off_and_huge_inward_collapse() {
        let dumb = [
            ([100.0, 100.0], 0.5),
            ([250.0, 100.0], 0.5),
            ([320.0, 175.0], 0.5),
            ([400.0, 100.0], 0.5),
            ([550.0, 100.0], 0.5),
            ([550.0, 250.0], 0.5),
            ([400.0, 250.0], 0.5),
            ([320.0, 195.0], 0.5),
            ([250.0, 250.0], 0.5),
            ([100.0, 250.0], 0.5),
        ];
        let mut path = bake_xspline_closed(&dumb);
        path.feather = vec![bae_model::FeatherPoint {
            segment: 0,
            t: 0.5,
            radius: 35.0,
            inner: true,
            ..Default::default()
        }];
        let ols = feather_offsets(&path, &[0.0]);
        assert_eq!(ols.len(), 2, "expected dumbbell to split into 2 lobes");
        assert!(max_chord(&ols) < 12.0);
        for o in &ols {
            let pts: Vec<[f64; 2]> = o.iter().map(|p| [p.x, p.y]).collect();
            assert!(
                signed_area_2d(&pts) > 5_000.0,
                "each lobe must stay positive"
            );
        }

        // Circle R=50 shrunk by 20 (valid R=30), 60 (empty), and 120 (doubly inverted -> empty).
        let n = 64usize;
        let circle = BezierPath {
            vertices: (0..n)
                .map(|k| {
                    let a = std::f64::consts::TAU * k as f64 / n as f64;
                    [50.0 * a.cos(), 50.0 * a.sin()]
                })
                .collect(),
            in_tangents: vec![[0.0; 2]; n],
            out_tangents: vec![[0.0; 2]; n],
            closed: true,
            feather: Vec::new(),
        };
        for (r, expect_some) in [(20.0, true), (60.0, false), (120.0, false)] {
            let mut p = circle.clone();
            p.feather = vec![bae_model::FeatherPoint {
                segment: 0,
                t: 0.5,
                radius: r,
                inner: true,
                ..Default::default()
            }];
            let ols = feather_offsets(&p, &[0.0]);
            if expect_some {
                assert_eq!(ols.len(), 1);
                let area = total_signed_area(&ols);
                let want = std::f64::consts::PI * 900.0;
                assert!((area / want - 1.0).abs() < 0.02, "{area} vs {want}");
            } else {
                assert!(ols.is_empty(), "circle r={r} should collapse to empty");
            }
        }
    }

    /// Outward feather on a C-shape whose tips merge encloses a clean hole with opposite winding.
    #[test]
    fn concave_c_shape_outward_encloses_clean_hole() {
        let mut verts = Vec::new();
        for k in 0..=32 {
            let a = 0.25 + (std::f64::consts::TAU - 0.5) * k as f64 / 32.0;
            verts.push([100.0 * a.cos(), 100.0 * a.sin()]);
        }
        for k in 0..=32 {
            let a =
                (std::f64::consts::TAU - 0.25) - (std::f64::consts::TAU - 0.5) * k as f64 / 32.0;
            verts.push([70.0 * a.cos(), 70.0 * a.sin()]);
        }
        let n = verts.len();
        let path = BezierPath {
            vertices: verts,
            in_tangents: vec![[0.0; 2]; n],
            out_tangents: vec![[0.0; 2]; n],
            closed: true,
            feather: vec![bae_model::FeatherPoint {
                segment: 0,
                t: 0.5,
                radius: 35.0,
                inner: false,
                ..Default::default()
            }],
        };
        let ols = feather_offsets(&path, &[1.0]);
        assert_eq!(
            ols.len(),
            2,
            "expected outer boundary + enclosed inner hole"
        );
        let mut areas: Vec<f64> = ols
            .iter()
            .map(|o| {
                let pts: Vec<[f64; 2]> = o.iter().map(|p| [p.x, p.y]).collect();
                signed_area_2d(&pts)
            })
            .collect();
        areas.sort_by(f64::total_cmp);
        assert!(
            areas[0] < -3_000.0 && areas[0] > -4_500.0,
            "hole area {:?}",
            areas
        );
        assert!(
            areas[1] > 54_000.0 && areas[1] < 59_000.0,
            "outer area {:?}",
            areas
        );
    }

    /// Zero-radius pin points stay pinned to 0 on their own side (no silent dropout jump when
    /// crossing 0 during drag), and `Radii` never undershoots below 0 or overshoots wildly.
    #[test]
    fn zero_radius_pin_continuity_and_radii_bounds() {
        // Radii bounds check: no negative undershoot, overshoot strictly <= 1.05 * max_r.
        let r_ov = Radii::new(
            &[
                Reach {
                    at: 100.0,
                    radius: 50.0,
                    tension: 0.0,
                    hold: false,
                },
                Reach {
                    at: 500.0,
                    radius: 50.0,
                    tension: 0.0,
                    hold: false,
                },
                Reach {
                    at: 800.0,
                    radius: 0.0,
                    tension: 0.0,
                    hold: false,
                },
            ],
            1000.0,
        );
        let r_un = Radii::new(
            &[
                Reach {
                    at: 100.0,
                    radius: 0.0,
                    tension: 0.0,
                    hold: false,
                },
                Reach {
                    at: 500.0,
                    radius: 0.0,
                    tension: 0.0,
                    hold: false,
                },
                Reach {
                    at: 800.0,
                    radius: 100.0,
                    tension: 0.0,
                    hold: false,
                },
            ],
            1000.0,
        );
        for s in (0..1000).step_by(5) {
            let v_ov = r_ov.at(f64::from(s));
            assert!((0.0..=52.5).contains(&v_ov), "overshoot at {s}: {v_ov}");
            let v_un = r_un.at(f64::from(s));
            assert!((0.0..=105.0).contains(&v_un), "undershoot at {s}: {v_un}");
        }

        // Continuity across r -> 0.0 for an outer pin point alongside a 40 px outer point.
        let area_for = |r0: f64| {
            let mut p = rect_path(0.0, 0.0, 200.0, 100.0);
            p.feather = vec![
                bae_model::FeatherPoint {
                    segment: 0,
                    t: 0.5,
                    radius: 40.0,
                    inner: false,
                    ..Default::default()
                },
                bae_model::FeatherPoint {
                    segment: 2,
                    t: 0.5,
                    radius: r0,
                    inner: false,
                    ..Default::default()
                },
            ];
            total_signed_area(&feather_offsets(&p, &[1.0]))
        };
        let a_eps = area_for(0.01);
        let a_zero = area_for(0.0);
        assert!(
            (a_zero - a_eps).abs() < 20.0,
            "discontinuous jump at r=0: a(0.01)={a_eps}, a(0.0)={a_zero}"
        );
        // Same for inner pin point at r = 0.0 alongside a 30 px inner point.
        let inner_area_for = |r0: f64| {
            let mut p = rect_path(0.0, 0.0, 200.0, 100.0);
            p.feather = vec![
                bae_model::FeatherPoint {
                    segment: 0,
                    t: 0.5,
                    radius: 30.0,
                    inner: true,
                    ..Default::default()
                },
                bae_model::FeatherPoint {
                    segment: 2,
                    t: 0.5,
                    radius: r0,
                    inner: true,
                    ..Default::default()
                },
            ];
            total_signed_area(&feather_offsets(&p, &[0.0]))
        };
        let ia_eps = inner_area_for(0.01);
        let ia_zero = inner_area_for(0.0);
        assert!(
            (ia_zero - ia_eps).abs() < 20.0,
            "inner discontinuous jump at r=0: a(0.01)={ia_eps}, a(0.0)={ia_zero}"
        );
    }

    /// Adaptive curvature-offset sampling keeps large outer feathers smooth around tight corners
    /// (previously emitted 45–63 px flat chords on concave/tight X-Splines).
    #[test]
    fn tight_corner_large_outer_feather_stays_smooth() {
        let ctrl = [
            ([400.0, 100.0], 0.5),
            ([650.0, 480.0], 0.5),
            ([150.0, 480.0], 0.5),
            ([400.0, 380.0], 0.5),
        ];
        let mut path = bake_xspline_closed(&ctrl);
        let n = path.vertices.len() as u32;
        path.feather = vec![
            bae_model::FeatherPoint {
                segment: 0,
                t: 0.5,
                radius: 140.0,
                inner: false,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: n / 2,
                t: 0.5,
                radius: 10.0,
                inner: false,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: (3 * n) / 4,
                t: 0.5,
                radius: 140.0,
                inner: false,
                ..Default::default()
            },
        ];
        let ols = feather_offsets(&path, &[1.0]);
        assert_eq!(ols.len(), 1);
        let chord = max_chord(&ols);
        assert!(
            chord < 14.0,
            "tight corner outer chord too coarse: {chord:.1}"
        );
    }

    /// 16-step `feather_contours_of` produces smooth, monotonically nested contours across mixed
    /// outer + variable inner feathers (both viewer and GPU renderer use this path).
    #[test]
    fn sixteen_step_feather_contours_nest_monotonically_without_chords() {
        let ctrl = [
            ([500.0, 120.0], 0.5),
            ([680.0, 500.0], 0.5),
            ([280.0, 520.0], 0.5),
            ([340.0, 340.0], 0.5),
        ];
        let mut path = bake_xspline_closed(&ctrl);
        path.feather = vec![
            bae_model::FeatherPoint {
                segment: 1,
                t: 0.5,
                radius: 120.0,
                inner: false,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: 6,
                t: 0.5,
                radius: 150.0,
                inner: false,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: 13,
                t: 0.5,
                radius: 110.0,
                inner: false,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: 4,
                t: 0.7126,
                radius: 20.0,
                inner: true,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: 12,
                t: 0.3631,
                radius: 130.0,
                inner: true,
                ..Default::default()
            },
        ];
        let m = mask(MaskMode::Add, path.clone());
        let contours = feather_contours(&m);
        assert_eq!(contours.len(), FEATHER_STEPS);
        let mut prev_area = 0.0_f64;
        for (idx, c) in contours.iter().enumerate() {
            let chord = max_chord(std::slice::from_ref(c));
            assert!(chord < 14.0, "step {idx}: straight chord {chord:.1}");
            let pts: Vec<[f64; 2]> = c.iter().map(|p| [p.x, p.y]).collect();
            let area = signed_area_2d(&pts);
            assert!(
                area > prev_area,
                "step {idx}: area {area} not strictly greater than {prev_area}"
            );
            prev_area = area;
        }

        // Open path returns empty; degenerate duplicate-vertex segment emits no bogus normal.
        let mut open = path.clone();
        open.closed = false;
        assert!(feather_offsets(&open, &[0.0, 1.0]).is_empty());

        let mut degen = rect_path(0.0, 0.0, 200.0, 100.0);
        degen.vertices.insert(1, [200.0, 0.0]);
        degen.in_tangents.insert(1, [0.0, 0.0]);
        degen.out_tangents.insert(1, [0.0, 0.0]);
        degen.feather = vec![bae_model::FeatherPoint {
            segment: 0,
            t: 0.5,
            radius: 20.0,
            inner: true,
            ..Default::default()
        }];
        let ols = feather_offsets(&degen, &[0.0]);
        assert_eq!(ols.len(), 1);
        let area = total_signed_area(&ols);
        assert!((area - 160.0 * 60.0).abs() < 50.0, "degen area={area}");
    }

    /// Extreme radii (`1e15`), non-finite feather fields (`NaN`/`Inf`), non-finite fractions, and
    /// damaged expression paths never panic (including debug integer overflow) or leak non-finite
    /// coordinates out of `feather_offsets`.
    #[test]
    fn feather_offsets_handles_extreme_and_non_finite_inputs() {
        let check_finite = |ols: &[Vec<Point>], label: &str| {
            for (li, l) in ols.iter().enumerate() {
                for p in l {
                    assert!(
                        p.x.is_finite() && p.y.is_finite(),
                        "{label} loop {li} leaked non-finite point {p:?}"
                    );
                }
            }
        };

        // Huge inward/outward radius 1e15 previously overflowed `kx + dx` in `get_vert`.
        for (inner, frac) in [(true, 0.0), (false, 1.0)] {
            let mut p = rect_path(0.0, 0.0, 100.0, 100.0);
            p.feather = vec![bae_model::FeatherPoint {
                segment: 0,
                t: 0.5,
                radius: 1e15,
                inner,
                ..Default::default()
            }];
            let ols = feather_offsets(&p, &[frac]);
            check_finite(
                &ols,
                if inner {
                    "r=1e15 inner"
                } else {
                    "r=1e15 outer"
                },
            );
            if inner {
                assert!(ols.is_empty(), "huge inward collapse should be empty");
            } else {
                assert_eq!(ols.len(), 1, "huge outward should yield one outer loop");
            }
        }

        // Single and paired non-finite radius / t / tension never leak NaN or Inf.
        for fp in [
            bae_model::FeatherPoint {
                segment: 0,
                t: 0.5,
                radius: f64::NAN,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: 0,
                t: 0.5,
                radius: f64::INFINITY,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: 0,
                t: 0.5,
                radius: f64::NEG_INFINITY,
                inner: true,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: 0,
                t: f64::NAN,
                radius: 20.0,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: 0,
                t: 0.5,
                radius: 20.0,
                tension: f64::NAN,
                ..Default::default()
            },
        ] {
            let mut p = rect_path(0.0, 0.0, 100.0, 100.0);
            p.feather = vec![fp];
            let ols = feather_offsets(&p, &[0.0, 0.5, 1.0, f64::NAN, f64::INFINITY]);
            check_finite(&ols, "non-finite feather point");
            if fp.radius.is_finite() && fp.t.is_finite() {
                assert!(!ols.is_empty(), "NaN tension should fall back cleanly to 0");
            } else {
                assert!(ols.is_empty(), "non-finite radius/t should be skipped");
            }
        }

        // Damaged expression path with 1e200 / Inf / NaN vertices and huge tangents.
        let damaged = BezierPath {
            vertices: vec![[0.0, 0.0], [1e200, f64::INFINITY], [f64::NAN, 5.0]],
            in_tangents: vec![[-1e300, 3.0]; 3],
            out_tangents: vec![[4.0, 1e300]; 3],
            closed: true,
            feather: vec![bae_model::FeatherPoint {
                segment: 0,
                t: 0.5,
                radius: 25.0,
                ..Default::default()
            }],
        };
        let ols = feather_offsets(&damaged, &[0.0, 1.0]);
        check_finite(&ols, "damaged path");
        assert!(ols.is_empty());
    }

    /// Tiny `1x1` masks, huge `r = 10000` feathers, and figure-8 self-intersecting base masks
    /// stay finite, panic-free, and geometrically sound.
    #[test]
    fn feather_offsets_handles_tiny_huge_and_figure_eight_masks() {
        let check_finite = |ols: &[Vec<Point>], label: &str| {
            for (li, l) in ols.iter().enumerate() {
                assert!(l.len() >= 3, "{label} loop {li} degenerate");
                for p in l {
                    assert!(
                        p.x.is_finite() && p.y.is_finite(),
                        "{label} loop {li} non-finite {p:?}"
                    );
                }
            }
        };

        // Tiny 1x1 mask: partial inward shrink, deep inward collapse, and large outward growth.
        let mut tiny = rect_path(0.0, 0.0, 1.0, 1.0);
        tiny.feather = vec![
            bae_model::FeatherPoint {
                segment: 0,
                t: 0.5,
                radius: 0.2,
                inner: true,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: 2,
                t: 0.5,
                radius: 10.0,
                inner: false,
                ..Default::default()
            },
        ];
        let tiny_in = feather_offsets(&tiny, &[0.0]);
        check_finite(&tiny_in, "tiny 1x1 inner");
        assert_eq!(tiny_in.len(), 1);
        let tiny_in_area = total_signed_area(&tiny_in);
        assert!(
            (tiny_in_area - 0.36).abs() < 0.05,
            "tiny 1x1 inner area expected ~0.36, got {tiny_in_area}"
        );
        let tiny_out = feather_offsets(&tiny, &[1.0]);
        check_finite(&tiny_out, "tiny 1x1 outer");
        assert_eq!(tiny_out.len(), 1);
        let tiny_out_area = total_signed_area(&tiny_out);
        let want_out = 1.0 + 4.0 * 10.0 + std::f64::consts::PI * 100.0;
        assert!(
            (tiny_out_area - want_out).abs() < 5.0,
            "tiny 1x1 outer area expected ~{want_out:.1}, got {tiny_out_area:.1}"
        );

        // Huge r = 10000 on both a rectangle and a curved 4-point X-Spline.
        let mut huge_rect = rect_path(0.0, 0.0, 100.0, 100.0);
        huge_rect.feather = vec![
            bae_model::FeatherPoint {
                segment: 0,
                t: 0.5,
                radius: 10_000.0,
                inner: false,
                ..Default::default()
            },
            bae_model::FeatherPoint {
                segment: 2,
                t: 0.5,
                radius: 10_000.0,
                inner: true,
                ..Default::default()
            },
        ];
        let huge_out = feather_offsets(&huge_rect, &[1.0]);
        check_finite(&huge_out, "huge r=10000 rect outer");
        assert_eq!(huge_out.len(), 1);
        let want_huge = 100.0 * 100.0 + 4.0 * 100.0 * 10_000.0 + std::f64::consts::PI * 1e8;
        let got_huge = total_signed_area(&huge_out);
        assert!(
            (got_huge - want_huge).abs() / want_huge < 0.01,
            "huge rect outer area {got_huge} vs {want_huge}"
        );
        assert!(feather_offsets(&huge_rect, &[0.0]).is_empty());

        let mut huge_spline = bake_xspline_closed(&[
            ([400.0, 100.0], 0.5),
            ([650.0, 480.0], 0.5),
            ([150.0, 480.0], 0.5),
            ([400.0, 380.0], 0.5),
        ]);
        huge_spline.feather = vec![bae_model::FeatherPoint {
            segment: 0,
            t: 0.5,
            radius: 10_000.0,
            inner: false,
            ..Default::default()
        }];
        let huge_sp_out = feather_offsets(&huge_spline, &[1.0]);
        check_finite(&huge_sp_out, "huge r=10000 xspline outer");
        assert_eq!(huge_sp_out.len(), 1);

        // Figure-8 self-intersecting base mask across inner, intermediate, and outer fractions.
        let mut fig8 = BezierPath {
            vertices: vec![[0.0, 0.0], [100.0, 100.0], [100.0, 0.0], [0.0, 100.0]],
            in_tangents: vec![[0.0, 0.0]; 4],
            out_tangents: vec![[0.0, 0.0]; 4],
            closed: true,
            feather: vec![
                bae_model::FeatherPoint {
                    segment: 0,
                    t: 0.5,
                    radius: 15.0,
                    inner: false,
                    ..Default::default()
                },
                bae_model::FeatherPoint {
                    segment: 2,
                    t: 0.5,
                    radius: 10.0,
                    inner: true,
                    ..Default::default()
                },
            ],
        };
        for f in [0.0, 0.25, 0.5, 0.75, 1.0] {
            let ols = feather_offsets(&fig8, &[f]);
            check_finite(&ols, &format!("figure-8 f={f}"));
        }
        fig8.feather.push(bae_model::FeatherPoint {
            segment: 1,
            t: 0.25,
            radius: 40.0,
            inner: false,
            ..Default::default()
        });
        let ols = feather_offsets(&fig8, &[0.0, 0.5, 1.0]);
        check_finite(&ols, "figure-8 variable");
        assert!(!ols.is_empty());
    }

    /// The raster kept from the last frame is the one that would be made, whatever changed.
    #[test]
    fn a_kept_feather_raster_follows_its_mask() {
        let region = IRect::new(-2, -2, 302, 202);
        let mut m = mask(MaskMode::Add, some_path(5, [300.0, 200.0], 1, 30.0, 0.5, 3));
        let same = |m: &RenderMask, region: IRect, pixel_scale: f64| {
            for _ in 0..2 {
                let (kept, resized) = plan_raster(m, region, pixel_scale, 1.0);
                let (made, too) = make_raster(m, region, pixel_scale, 1.0);
                assert_eq!(resized, too);
                assert_eq!(format!("{kept:?}"), format!("{made:?}"));
            }
        };
        same(&m, region, 1.0);
        same(&m, region, 0.5);
        same(&m, IRect::new(20, 10, 150, 120), 1.0);
        (m.opacity, m.inverted, m.mode) = (0.4, true, MaskMode::Subtract);
        same(&m, region, 1.0);
        m.feather = [6.0, 2.0];
        same(&m, region, 1.0);
        m.expansion = -3.0;
        same(&m, region, 1.0);
        m.linear_falloff = true;
        same(&m, region, 1.0);
        m.shape.feather[1].radius += 1.0;
        same(&m, region, 1.0);
        m.shape.vertices[2][0] += 0.25;
        same(&m, region, 1.0);
        m.motion = [
            m.shape.clone(),
            some_path(5, [300.0, 200.0], 1, 30.0, 0.5, 4),
        ]
        .into_iter()
        .map(|shape| crate::MaskSample {
            shape,
            expansion: m.expansion,
        })
        .collect();
        same(&m, region, 1.0);
        m.motion[1].expansion = 8.0;
        same(&m, region, 1.0);
    }

    /// Only so many are kept, the ones used last.
    #[test]
    fn only_the_last_feather_rasters_are_kept() {
        let m = mask(MaskMode::Add, rect_path(0.0, 0.0, 100.0, 100.0));
        let made = make_raster(&m, IRect::new(0, 0, 120, 120), 1.0, 1.0);
        let mut last = LastRasters(VecDeque::new());
        for key in 0..100 {
            last.keep(key, &made);
            assert!(last.get(0).is_some(), "{key}");
        }
        assert_eq!(last.0.len(), LastRasters::MOST.0);
        assert!(last.get(1).is_none() && last.get(99).is_some());
        let mut large = made.clone();
        large.0.edges = vec![made.0.edges[0]; LastRasters::MOST.1 / 2 + 1];
        last.keep(200, &large);
        last.keep(201, &large);
        assert!(last.get(200).is_none() && last.get(201).is_some());
    }

    #[test]
    fn feather_points_make_nested_contours_out_to_their_radius() {
        let mut m = mask(MaskMode::Add, rect_path(0.0, 0.0, 100.0, 100.0));
        m.shape.feather = vec![bae_model::FeatherPoint {
            segment: 0,
            t: 0.5,
            radius: 20.0,
            ..Default::default()
        }];
        // Smooth (the default) spaces the contours closer in the middle of the
        // band (smoothstep's steep part), sparser at both ends.
        let smooth = feather_contours(&m);
        m.linear_falloff = true;
        let contours = feather_contours(&m);
        assert_eq!(contours.len(), FEATHER_STEPS);
        // One outward point: a constant radius; the outermost contour sits just
        // inside it, the innermost just outside the path.
        let reach = |c: &[Point]| {
            c.iter()
                .map(|p| (-p.y).max(p.x - 100.0))
                .fold(f64::MIN, f64::max)
        };
        let step = 20.0 / FEATHER_STEPS as f64;
        assert!((reach(&contours[FEATHER_STEPS - 1]) - (20.0 - step / 2.0)).abs() < 0.5);
        assert!((reach(&contours[0]) - step / 2.0).abs() < 0.5);
        assert!(reach(&smooth[0]) > reach(&contours[0]));
        assert!(reach(&smooth[FEATHER_STEPS - 1]) < reach(&contours[FEATHER_STEPS - 1]));
        // The raster draws them at 1/N winding each.
        let (r, _) = plan_raster(&m, IRect::new(-40, -40, 140, 140), 1.0, 1.0);
        assert!(
            r.edges
                .iter()
                .all(|e| (e.weight - 1.0 / FEATHER_STEPS as f32).abs() < 1e-6)
        );
        assert!(r.sigma[0] > 0.0);
    }

    #[test]
    fn only_closed_masks_with_a_mode_count() {
        let mut open = rect_path(0.0, 0.0, 10.0, 10.0);
        open.closed = false;
        let masks = [
            mask(MaskMode::None, rect_path(0.0, 0.0, 10.0, 10.0)),
            mask(MaskMode::Add, open),
        ];
        assert!(MaskStack::new(&masks).is_none());
    }

    #[test]
    fn start_value_and_single_mask_value() {
        let r = rect_path(0.0, 0.0, 10.0, 10.0);
        for (mode, init, value) in [
            (MaskMode::Add, 0.0, [0.0, 1.0]),
            // As an inverted mask that adds.
            (MaskMode::Subtract, 0.0, [1.0, -1.0]),
            (MaskMode::Intersect, 1.0, [0.0, 1.0]),
            (MaskMode::Lighten, 0.0, [0.0, 1.0]),
            (MaskMode::Darken, 1.0, [0.0, 1.0]),
            (MaskMode::Difference, 0.0, [0.0, 1.0]),
        ] {
            let masks = [mask(mode, r.clone())];
            let s = MaskStack::new(&masks).unwrap();
            assert_eq!(s.init, init, "{mode:?}");
            assert_eq!(s.output_value(), value, "{mode:?}");
        }
        let mut inv = mask(MaskMode::Add, r);
        inv.inverted = true;
        inv.opacity = 0.5;
        let masks = [inv];
        assert_eq!(MaskStack::new(&masks).unwrap().output_value(), [0.5, -0.5]);
        let mut first = masks[0].clone();
        first.mode = MaskMode::Subtract;
        let masks = [first];
        assert_eq!(MaskStack::new(&masks).unwrap().output_value(), [0.0, 0.5]);
    }

    #[test]
    fn support_bounds_follow_the_modes() {
        let a = mask(MaskMode::Add, rect_path(0.0, 0.0, 10.0, 10.0));
        let b = mask(MaskMode::Add, rect_path(20.0, 0.0, 30.0, 10.0));
        let masks = [a.clone(), b.clone()];
        let s = MaskStack::new(&masks).unwrap().support(1.0).unwrap();
        assert_eq!((s.x0, s.x1), (-1.0, 31.0));

        let mut i = b.clone();
        i.mode = MaskMode::Intersect;
        let masks = [a.clone(), i];
        assert!(
            MaskStack::new(&masks)
                .unwrap()
                .support(1.0)
                .unwrap()
                .is_empty()
        );

        let mut sub = a.clone();
        sub.mode = MaskMode::Subtract;
        let masks = [sub];
        assert!(MaskStack::new(&masks).unwrap().support(1.0).is_none());

        let mut inv = a.clone();
        inv.inverted = true;
        let masks = [inv];
        assert!(MaskStack::new(&masks).unwrap().support(1.0).is_none());

        let mut f = a;
        f.feather = [10.0, 0.0];
        f.expansion = 5.0;
        let masks = [f];
        let s = MaskStack::new(&masks).unwrap().support(1.0).unwrap();
        let grow = 5.0 + 1.0 + 3.0 * feather_sigma(10.0);
        assert!((s.x0 + grow).abs() < 1e-6 && (s.y0 + 6.0).abs() < 1e-6);
    }

    /// More feather than there are pixels: the mask still covers the layer.
    #[test]
    fn a_feather_of_any_size_has_a_raster() {
        let region = IRect::new(-50, -50, 1970, 1130);
        for feather in [1e6, 1e12, f32::MAX, f32::INFINITY, f32::NAN] {
            let mut m = mask(MaskMode::Add, rect_path(0.0, 0.0, 1920.0, 1080.0));
            m.feather = [feather, 20.0];
            let (raster, _) = plan_raster(&m, region, 1.0, 1.0);
            let (r, scale) = (raster.rect, raster.pixel_scale);
            let texels = [
                f64::from(r.width()) / scale[0],
                f64::from(r.height()) / scale[1],
            ];
            assert!(r.x0 <= 0 && r.x1 >= 1920, "{feather}: {r:?}");
            let fits = |t: f64| (1.0..=MAX_TEXELS + 1.0).contains(&t);
            assert!(texels.into_iter().all(fits), "{feather}: {texels:?}");
        }
    }

    #[test]
    fn raster_edges_are_in_texels_and_reduced_for_large_feathers() {
        let masks = [mask(MaskMode::Add, rect_path(10.0, 10.0, 90.0, 90.0))];
        let stack = MaskStack::new(&masks).unwrap();
        let node = stack.plan(
            &PrimPath::new("/c/l").unwrap(),
            IRect::new(0, 0, 100, 100),
            IRect::new(0, 0, 100, 100),
            1.0,
            1.0,
        );
        let r = &node.rasters[0];
        assert_eq!(r.pixel_scale, [1.0, 1.0]);
        assert_eq!(r.rect.x0, 9, "clipped to the mask's support");
        // Two vertical edges (the horizontal ones add nothing).
        assert_eq!(r.edges.len(), 2);
        assert_eq!(r.edges[0].p0, [81.0, 1.0]);

        let mut big = mask(MaskMode::Add, rect_path(10.0, 10.0, 90.0, 90.0));
        big.feather = [100.0, 100.0];
        let masks = [big];
        let node = MaskStack::new(&masks).unwrap().plan(
            &PrimPath::new("/c/l").unwrap(),
            IRect::new(0, 0, 100, 100),
            IRect::new(0, 0, 100, 100),
            1.0,
            1.0,
        );
        let r = &node.rasters[0];
        assert_eq!(r.pixel_scale, [12.0, 12.0]);
        assert!(r.sigma[0] >= 3.0 && r.sigma[0] < 6.0, "{:?}", r.sigma);

        // Different feathers reduce each axis on its own.
        let mut wide = mask(MaskMode::Add, rect_path(10.0, 10.0, 90.0, 90.0));
        wide.feather = [100.0, 4.0];
        let masks = [wide];
        let node = MaskStack::new(&masks).unwrap().plan(
            &PrimPath::new("/c/l").unwrap(),
            IRect::new(0, 0, 100, 100),
            IRect::new(0, 0, 100, 100),
            1.0,
            1.0,
        );
        assert_eq!(node.rasters[0].pixel_scale, [12.0, 1.0]);
    }

    #[test]
    fn expansion_adds_a_round_joined_outline() {
        let mut m = mask(MaskMode::Add, rect_path(10.0, 10.0, 30.0, 30.0));
        m.expansion = 4.0;
        let masks = [m];
        let node = MaskStack::new(&masks).unwrap().plan(
            &PrimPath::new("/c/l").unwrap(),
            IRect::new(0, 0, 40, 40),
            IRect::new(0, 0, 40, 40),
            1.0,
            1.0,
        );
        let r = &node.rasters[0];
        assert_eq!(r.expansion, Expansion::Grow);
        assert!(r.outline.tiles.len() > 1);
        assert_eq!(r.outline.distance, 4.0);
        // Out to 4 px from the edges, rounded at the corners.
        let at = |x: f64, y: f64| outline_at(r, [x, y]);
        assert_eq!(at(6.5, 20.5), 1.0);
        assert_eq!(at(5.5, 20.5), 0.0);
        assert_eq!(
            at(20.5, 20.5),
            0.0,
            "the middle is the fill's, beyond reach"
        );
        assert_eq!(at(8.5, 8.5), 1.0);
        assert_eq!(at(6.5, 6.5), 0.0, "rounded corner");
    }

    /// The outline's coverage of the texel at layer pixel `p`, as `mask.wgsl`
    /// computes it.
    fn outline_at(r: &MaskRaster, p: [f64; 2]) -> f64 {
        let o = [f64::from(r.rect.x0), f64::from(r.rect.y0)];
        let t = [0, 1].map(|i| ((p[i] - o[i]) / r.pixel_scale[i]).floor() as u32);
        r.outline
            .tiles
            .iter()
            .find(|tile| {
                (tile.texels[0]..tile.texels[2]).contains(&t[0])
                    && (tile.texels[1]..tile.texels[3]).contains(&t[1])
            })
            .map_or(0.0, |tile| {
                let [first, n] = tile.segments.map(|v| v as usize);
                let segments: Vec<[f64; 4]> = r.outline.segments[first..first + n]
                    .iter()
                    .map(|s| s.map(f64::from))
                    .collect();
                outline_cov(
                    &segments,
                    f64::from(r.outline.distance),
                    r.pixel_scale,
                    t,
                    n == 0,
                )
            })
    }

    /// `outline_cov` of `mask.wgsl`.
    fn outline_cov(
        segments: &[[f64; 4]],
        distance: f64,
        ps: [f64; 2],
        texel: [u32; 2],
        full: bool,
    ) -> f64 {
        if full {
            return 1.0;
        }
        let q = [0, 1].map(|i| (f64::from(texel[i]) + 0.5) * ps[i]);
        let (d, s) = segments
            .iter()
            .map(|s| (point_segment(q, s), s))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap();
        let (dx, dy) = (s[2] - s[0], s[3] - s[1]);
        let len2 = (dx * dx + dy * dy).max(1e-20);
        let t = (((q[0] - s[0]) * dx + (q[1] - s[1]) * dy) / len2).clamp(0.0, 1.0);
        let v = [q[0] - s[0] - t * dx, q[1] - s[1] - t * dy];
        let step = if d > 1e-6 {
            (ps[0] * v[0]).hypot(ps[1] * v[1]) / d
        } else {
            ps[0].max(ps[1])
        };
        let grown = distance > 0.0;
        let c = ((distance.abs() - d) / step + 0.5).clamp(0.0, 1.0);
        let n = v.map(|v| if d > 1e-6 { v.abs() / d } else { 0.0 });
        if n[0].min(n[1]) < 1e-4 {
            return if grown {
                (c * 16.0 - 1e-3).ceil() / 16.0
            } else {
                (c * 16.0 + 1e-3).floor() / 16.0
            };
        }
        let cells = if c > 0.0 && c < 1.0 {
            (n[0] + n[1]) / 32.0
        } else {
            0.0
        };
        (if grown { c + cells } else { c - cells }).clamp(0.0, 1.0)
    }

    /// A closed polygon's segments.
    fn polygon(points: &[[f64; 2]]) -> Vec<[f64; 4]> {
        (0..points.len())
            .map(|i| {
                let (a, b) = (points[i], points[(i + 1) % points.len()]);
                [a[0], a[1], b[0], b[1]]
            })
            .collect()
    }

    #[test]
    fn outline_tiles_cover_what_lies_within_the_distance() {
        // A concave star: its outward offset folds in the notches, its inward
        // one past the arms' width.
        let star: Vec<[f64; 2]> = (0..10)
            .map(|i| {
                let a = std::f64::consts::PI * f64::from(i) / 5.0;
                let r = if i % 2 == 0 { 70.0 } else { 25.0 };
                [100.0 + r * a.cos(), 90.0 + r * a.sin()]
            })
            .collect();
        let segments = polygon(&star);
        for (distance, ps) in [
            (0.4, [1.0, 1.0]),
            (6.0, [1.0, 1.0]),
            (30.0, [1.0, 1.0]),
            (30.0, [2.0, 1.0]),
            (60.0, [1.0, 1.0]),
        ] {
            let texels = [(200.0 / ps[0]) as u32, (180.0 / ps[1]) as u32];
            let o = outline(&segments, distance, vec![], ps, texels);
            let r = MaskRaster {
                mode: MaskMode::Add,
                value: [0.0, 1.0],
                expansion: Expansion::Grow,
                outline: o,
                edges: Vec::new(),
                xmax: 0.0,
                rect: IRect::new(0, 0, 200, 180),
                pixel_scale: ps,
                sigma: [0.0, 0.0],
                window: [0, 0, texels[0], texels[1]],
            };
            let mut partial = 0;
            for y in 0..texels[1] {
                for x in 0..texels[0] {
                    let p = [(f64::from(x) + 0.5) * ps[0], (f64::from(y) + 0.5) * ps[1]];
                    let want = outline_cov(&segments, distance, ps, [x, y], false);
                    let got = outline_at(&r, p);
                    assert!(
                        (got - want).abs() < 1e-4,
                        "distance {distance}, scale {ps:?}, texel ({x}, {y}): {got} vs {want}"
                    );
                    partial += usize::from(want > 0.0 && want < 1.0);
                }
            }
            // Only the boundary tiles test segments.
            let tested: u32 = r
                .outline
                .tiles
                .iter()
                .filter(|t| t.segments[1] > 0)
                .map(|t| (t.texels[2] - t.texels[0]) * (t.texels[3] - t.texels[1]))
                .sum();
            assert!(partial > 0);
            assert!(
                (tested as usize) < 40 * partial.max(texels[0] as usize),
                "distance {distance}: {tested} texels tested"
            );
        }
        // Far past a small circle every texel is within reach: one covered tile.
        let circle: Vec<[f64; 2]> = (0..64)
            .map(|i| {
                let a = std::f64::consts::TAU * f64::from(i) / 64.0;
                [961.0 + 129.0 * a.cos(), 540.0 + 129.0 * a.sin()]
            })
            .collect();
        let o = outline(&polygon(&circle), 2000.0, vec![], [1.0, 1.0], [1920, 1080]);
        assert_eq!(o.tiles.len(), 1);
        assert_eq!(o.tiles[0].segments, [0, 0]);
        assert!(o.segments.is_empty());
    }

    #[test]
    fn kernel_weights_sum_to_one() {
        for sigma in [0.5f32, 1.0, 3.3, 7.9] {
            let r = kernel_radius(sigma) as i32;
            let n = kernel_norm(sigma);
            let sum: f32 = (-r..=r).map(|i| bell(i as f32 / (2.0 * sigma)) * n).sum();
            assert!((sum - 1.0).abs() < 1e-5);
        }
        assert_eq!(kernel_radius(0.0), 0);
    }
}
