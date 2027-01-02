//! Keyframes outside of frames: read, set and removed through BAE's scripting, in idle time
//! and while the user works with the plug-in. What After Effects 26.2.1 answers was asked
//! with the examiner (`examples/examiner/library.rs`).

// SDK constants are u32 on macOS and i32 on Windows: casts are uniform.
#![allow(clippy::unnecessary_cast)]

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use after_effects_sys as ae;
use serde_json::Value as Json;

use super::streams::{self, MARKER, StreamRef};
use super::{Stub, bad, draws, fresh, idle, idle_effects, in_comp, locked, ok};
use crate::host::running;

type E = ae::A_Err;
type Stream = ae::AEGP_StreamRefH;
type Index = ae::AEGP_KeyframeIndex;
type Value = ae::AEGP_StreamValue2;
type Ease = ae::AEGP_KeyframeEase;
type Kind = ae::AEGP_KeyframeInterpolationType;
type Many = ae::AEGP_AddKeyframesInfoH;

/// What AE answers where something is asked of a property that is no place.
const NO_PLACE: E = 7434;
/// What it answers where the value of a keyframe there is none of is asked for.
const NO_KEY: E = 4358;

/// The stream, if its keyframes are asked for from the project itself.
///
/// # Safety
/// Called on the plug-in's handles, in a command or an idle hook.
pub(super) unsafe fn here(h: Stream) -> Option<StreamRef> {
    if draws() {
        return None;
    }
    // SAFETY: as the caller accepts.
    let s = unsafe { streams::stream(h) }?;
    let known = match s {
        StreamRef::Layer { which, .. } => which != MARKER,
        StreamRef::Param(i) => i > 0,
        StreamRef::Of { .. } | StreamRef::Tree { .. } => true,
        _ => false,
    };
    known.then_some(s)
}

/// Runs the ExtendScript `body` with `p` the property stream `s` is, `l` its layer: what it
/// returns.
fn on(s: StreamRef, body: &str) -> Result<String, E> {
    match s {
        StreamRef::Param(i) => {
            // SAFETY: called while the plug-in runs a command.
            let frame = unsafe { running() }.and_then(|c| c.frame.as_ref());
            let frame = frame.ok_or_else(bad)?;
            let place = frame.place.ok_or_else(bad)? + 1;
            idle::run(&format!(
                "(function () {{ {} var l = app.project.layerByID({}), p = \
                 l.property('ADBE Effect Parade').property({place}).property({i}); {body} }})()",
                idle::TO_JSON,
                frame.when.layer.id
            ))
        }
        StreamRef::CompMarkers { comp } => idle::run(&format!(
            "(function () {{ {} var l = {{ startTime: 0, stretch: 100 }}, p = {}.markerProperty; {body} }})()",
            idle::TO_JSON,
            idle::comp_expr(comp)
        )),
        StreamRef::Layer {
            layer,
            which: MARKER,
        } => idle::run(&format!(
            "(function () {{ {} var l = app.project.layerByID({layer}), p = l.property('ADBE Marker'); {body} }})()",
            idle::TO_JSON
        )),
        _ => streams::on_stream(s, body),
    }
}

/// [`on`] for what changes the project: refused while a frame is drawn.
fn change(s: Option<StreamRef>, body: &str) -> Result<String, E> {
    if draws() {
        return Err(locked());
    }
    on(s.ok_or_else(bad)?, body)
}

/// [`change`] for pure keyframe edits: if `node` is outside Effect Parade,
/// keeps cached scene tree layouts valid across the resulting stamp bump.
fn change_keys(s: StreamRef, node: Option<u32>, body: &str) -> Result<String, E> {
    let safe = node
        .filter(|&n| super::scene::is_non_effect_node(n))
        .is_some();
    let before = safe
        .then(super::script::idle_stamp)
        .flatten()
        .map(|st| st.now);
    let out = change(Some(s), body)?;
    if let (Some(before), Some(after)) = (before, super::script::idle_stamp().map(|st| st.now)) {
        super::scene::note_key_mutation(before, after);
    }
    Ok(out)
}

fn done(result: Result<String, E>) -> E {
    result.map_or_else(|e| e, |_| ok())
}

fn json<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, E> {
    serde_json::from_str(text).map_err(|_| crate::gaps::refused(ae::A_Err_GENERIC as E))
}

/// A stream's type.
fn kind(s: StreamRef) -> Result<i64, E> {
    Ok(match s {
        StreamRef::Layer { which, .. } => streams::layer_stream_type(which) as i64,
        StreamRef::Of { effect, param } => idle_effects::stream_type(effect, param)? as i64,
        StreamRef::Param(i) => {
            // SAFETY: called while the plug-in runs a command.
            let frame = unsafe { running() }.and_then(|c| c.frame.as_ref());
            let def = frame.and_then(|f| f.defs.get(i)).ok_or_else(bad)?;
            streams::param_stream_type(def) as i64
        }
        StreamRef::CompMarkers { .. } => ae::AEGP_StreamType_MARKER as i64,
        StreamRef::Tree { layer, .. } => {
            // SAFETY: called while the plug-in runs a command or an idle hook.
            let frame = unsafe { super::scene::frame_of(layer) }.ok_or_else(bad)?;
            streams::stream_type_of(frame, s).ok_or_else(bad)? as i64
        }
        StreamRef::Mask { .. } => return Err(bad()),
    })
}

/// A stream's type, reusing the cached type on tree stream handles so
/// keyframe writes do not reload the comp scene just to inspect stream kind.
fn kind_of(h: Stream, s: StreamRef) -> Result<i64, E> {
    if matches!(s, StreamRef::Tree { .. }) {
        if let Some(cached) = streams::cached_type(h) {
            return Ok(cached as i64);
        }
        let resolved = kind(s)?;
        streams::cache_type(h, resolved as ae::AEGP_StreamType);
        return Ok(resolved);
    }
    kind(s)
}

/// Whether `s`, a property of a layer's tree, may have keyframes.
fn varies(s: StreamRef) -> bool {
    let StreamRef::Tree { layer, index } = s else {
        return false;
    };
    // SAFETY: called while the plug-in runs a command or an idle hook.
    let frame = unsafe { super::scene::frame_of(layer) };
    let entry = frame.and_then(|f| super::dynamic::entry(f, layer, index));
    entry.is_some_and(|e| e.varies)
}

fn is_place(kind: i64) -> bool {
    kind == ae::AEGP_StreamType_TwoD_SPATIAL as i64
        || kind == ae::AEGP_StreamType_ThreeD_SPATIAL as i64
}

/// A value of a stream of type `kind` as a script has it. (`old`: an AEGP_StreamVal, whose
/// markers have another shape.)
///
/// # Safety
/// `v` is one of a stream of that type.
unsafe fn literal(kind: i64, v: &ae::AEGP_StreamVal2, old: bool) -> Option<String> {
    let of = |t: i64| t == kind;
    // SAFETY: the union member of the stream's type.
    Some(unsafe {
        if of(ae::AEGP_StreamType_ThreeD_SPATIAL as i64) || of(ae::AEGP_StreamType_ThreeD as i64) {
            format!("[{}, {}, {}]", v.three_d.x, v.three_d.y, v.three_d.z)
        } else if of(ae::AEGP_StreamType_TwoD_SPATIAL as i64) || of(ae::AEGP_StreamType_TwoD as i64)
        {
            format!("[{}, {}]", v.two_d.x, v.two_d.y)
        } else if of(ae::AEGP_StreamType_OneD as i64) {
            v.one_d.to_string()
        } else if of(ae::AEGP_StreamType_COLOR as i64) {
            let c = v.color;
            format!("[{}, {}, {}, {}]", c.redF, c.greenF, c.blueF, c.alphaF)
        } else if of(ae::AEGP_StreamType_LAYER_ID as i64) {
            let id = v.layer_id;
            format!("({id} ? app.project.layerByID({id}).index : 0)")
        } else if of(ae::AEGP_StreamType_MASK_ID as i64) {
            v.mask_id.to_string()
        } else if of(ae::AEGP_StreamType_MARKER as i64) {
            match old {
                true => marker(&super::markers::of_old(v.markerP.cast())?),
                false => marker(super::markers::marker(v.markerP)?),
            }
        } else if of(ae::AEGP_StreamType_MASK as i64) {
            super::scene::shape(super::masks::outline(v.mask)?)
        } else if of(ae::AEGP_StreamType_TEXT_DOCUMENT as i64) {
            // (All else of it stays: a plug-in is given the text only.)
            let text = super::text::document(v.text_documentH)?;
            format!(
                "(function () {{ var d = p.value; d.text = {}; return d; }})()",
                idle::quoted(text)
            )
        } else {
            return None;
        }
    })
}

/// [`literal`] of a value of `s`, reusing the stream handle's cached type.
///
/// # Safety
/// `v` is one of that stream.
pub(super) unsafe fn literal_of_handle(
    h: Stream,
    s: Option<StreamRef>,
    v: &ae::AEGP_StreamVal2,
    old: bool,
) -> Option<String> {
    // SAFETY: as the caller accepts.
    unsafe { literal(kind_of(h, s?).ok()?, v, old) }
}

/// A marker as a script makes one.
fn marker(m: &bae_aex_host::ipc::Marker) -> String {
    let q = |i: usize| idle::quoted(&m.texts[i]);
    let named: Vec<String> = (m.parameters.iter())
        .map(|(name, value)| format!("o[{}] = {};", idle::quoted(name), idle::quoted(value)))
        .collect();
    let [value, scale] = m.duration;
    format!(
        "(function () {{ var m = new MarkerValue({}), o = {{}}; m.chapter = {}; m.url = {}; m.frameTarget = {}; \
         m.cuePointName = {}; m.duration = {}; m.label = {}; m.eventCuePoint = {}; m.protectedRegion = {}; \
         {} m.setParameters(o); return m; }})()",
        q(0),
        q(1),
        q(2),
        q(3),
        q(4),
        value as f64 / scale.max(1) as f64,
        m.label.clamp(0, 16),
        !m.navigation,
        m.protected,
        named.join(" ")
    )
}

/// Numbers of a script as the value of a stream of type `kind`.
fn value_of(kind: i64, v: &[f64]) -> ae::AEGP_StreamVal2 {
    let v = |i: usize| v.get(i).copied().unwrap_or(0.0);
    let of = |t: i64| t == kind;
    if of(ae::AEGP_StreamType_COLOR as i64) {
        let color = ae::AEGP_ColorVal {
            alphaF: if v(3) == 0.0 { 1.0 } else { v(3) },
            redF: v(0),
            greenF: v(1),
            blueF: v(2),
        };
        ae::AEGP_StreamVal2 { color }
    } else if of(ae::AEGP_StreamType_LAYER_ID as i64) {
        ae::AEGP_StreamVal2 {
            layer_id: v(0) as _,
        }
    } else if of(ae::AEGP_StreamType_MASK_ID as i64) {
        ae::AEGP_StreamVal2 { mask_id: v(0) as _ }
    } else {
        // (One, two and three numbers begin at the same place.)
        let three_d = ae::AEGP_ThreeDVal {
            x: v(0),
            y: v(1),
            z: v(2),
        };
        ae::AEGP_StreamVal2 { three_d }
    }
}

/// `value` as the property takes it: AE's functions for plug-ins cut what is too much, its
/// scripts refuse it.
pub(super) fn within(value: &str) -> String {
    format!(
        "(function (v) {{ if (typeof v !== 'number') return v; \
         if (p.hasMax && v > p.maxValue) v = p.maxValue; if (p.hasMin && v < p.minValue) v = p.minValue; \
         return v; }})({value})"
    )
}

/// A keyframe as a script says it.
struct Key {
    /// Seconds of the layer, of the comp.
    times: [f64; 2],
    value: Vec<f64>,
    /// AEGP_KeyInterp, before it and after it.
    kinds: [i32; 2],
    /// Speed and influence of each dimension, before and after.
    eases: [Vec<[f64; 2]>; 2],
    tangents: [Vec<f64>; 2],
    flags: u32,
    label: i32,
}

/// Keyframe `at` (0 the first) of `s`.
fn key(s: StreamRef, at: Index) -> Result<Key, E> {
    let layers = kind(s)? == ae::AEGP_StreamType_LAYER_ID as i64;
    // As AE (26.2.1) says them: the way between two linear keys is as long as the path; after
    // a hold and at the first key nothing comes in; the path goes on straight where it does.
    let body = format!(
        "var i = {}; if (i < 1 || i > p.numKeys) return ''; \
         function way(a) {{ var s = 0, n, k, t, u, d, m, q = p.keyValue(a), v = p.keyValue(a + 1), o = p.keyOutSpatialTangent(a), e = p.keyInSpatialTangent(a + 1), was = q; \
         for (n = 1; n <= 125; n++) {{ t = n / 125; u = 1 - t; d = 0; m = []; for (k = 0; k < q.length; k++) {{ \
         m[k] = u * u * u * q[k] + 3 * u * u * t * (q[k] + o[k]) + 3 * u * t * t * (v[k] + e[k]) + t * t * t * v[k]; d += (m[k] - was[k]) * (m[k] - was[k]); }} \
         s += Math.sqrt(d); was = m; }} return s / (p.keyTime(a + 1) - p.keyTime(a)); }} \
         function straight(a) {{ var x = p.keyInSpatialTangent(a), y = p.keyOutSpatialTangent(a), xx = 0, yy = 0, xy = 0, k; \
         for (k = 0; k < x.length; k++) {{ xx += x[k] * x[k]; yy += y[k] * y[k]; xy += x[k] * y[k]; }} return xy <= 0 && xy * xy >= xx * yy * 0.9999; }} \
         function linear(k) {{ return k === KeyframeInterpolationType.LINEAR; }} \
         function kind(k) {{ return k === KeyframeInterpolationType.HOLD ? 3 : (k === KeyframeInterpolationType.BEZIER ? 2 : 1); }} \
         function ease(e) {{ var o = []; for (var n = 0; n < e.length; n++) o.push([e[n].speed, e[n].influence]); return o; }} \
         var t = p.keyTime(i), v = [].concat(p.keyValue(i)), place = p.isSpatial === true, moves = p.isInterpolationTypeValid(KeyframeInterpolationType.BEZIER); \
         var before = moves ? ease(p.keyInTemporalEase(i)) : [], after = moves ? ease(p.keyOutTemporalEase(i)) : []; \
         if (i === 1 || p.keyOutInterpolationType(i - 1) === KeyframeInterpolationType.HOLD) for (var n = 0; n < before.length; n++) before[n][0] = 0; \
         else if (place && before.length && linear(p.keyInInterpolationType(i))) before[0][0] = way(i - 1); \
         if (place && after.length && i < p.numKeys && linear(p.keyOutInterpolationType(i))) after[0][0] = way(i); \
         {} return j([(t - l.startTime) * 100 / l.stretch, t, v, kind(p.keyInInterpolationType(i)), kind(p.keyOutInterpolationType(i)), before, after, \
         place ? p.keyInSpatialTangent(i) : [], place ? p.keyOutSpatialTangent(i) : [], \
         (moves && p.keyTemporalContinuous(i) ? 1 : 0) + (moves && p.keyTemporalAutoBezier(i) ? 2 : 0) + (place && (p.keySpatialContinuous(i) || straight(i)) ? 4 : 0) + \
         (place && p.keySpatialAutoBezier(i) ? 8 : 0) + (place && p.keyRoving(i) ? 16 : 0), p.keyLabel ? p.keyLabel(i) : 0]);",
        i64::from(at) + 1,
        if layers {
            "v = [v[0] > 0 ? l.containingComp.layer(v[0]).id : 0];"
        } else {
            ""
        },
    );
    let said = on(s, &body)?;
    if said.is_empty() {
        return Err(bad());
    }
    let f: Vec<Json> = json(&said)?;
    let number = |i: usize| f.get(i).and_then(Json::as_f64).unwrap_or(0.0);
    let numbers = |v: Option<&Json>| -> Vec<f64> {
        let all = v.and_then(Json::as_array).into_iter().flatten();
        all.filter_map(Json::as_f64).collect()
    };
    let eases = |i: usize| -> Vec<[f64; 2]> {
        let all = f.get(i).and_then(Json::as_array).into_iter().flatten();
        all.filter_map(|e| numbers(Some(e)).try_into().ok())
            .collect()
    };
    Ok(Key {
        times: [number(0), number(1)],
        value: numbers(f.get(2)),
        kinds: [number(3) as i32, number(4) as i32],
        eases: [eases(5), eases(6)],
        tangents: [numbers(f.get(7)), numbers(f.get(8))],
        flags: number(9) as u32,
        label: number(10) as i32,
    })
}

/// The units of time of the layer's comp.
fn scale(s: StreamRef) -> u32 {
    // SAFETY: called while the plug-in runs a command or an idle hook.
    if let Some(frame) = unsafe { running() }.and_then(|c| c.frame.as_ref()) {
        return frame.when.at.scale;
    }
    let rate = on(s, "return String(l.containingComp.frameRate);");
    let rate = rate.ok().and_then(|r| r.trim().parse().ok());
    idle::ratio(rate.unwrap_or(30.0))[0]
}

/// AEGP_GetStreamNumKFs.
pub(super) fn count(s: StreamRef, out: &mut ae::A_long) -> E {
    let kind = match kind(s) {
        Ok(kind) => kind,
        Err(e) => return e,
    };
    if kind == ae::AEGP_StreamType_NO_DATA as i64 {
        // (One that may have keyframes has none.)
        *out = if varies(s) { 0 } else { -1 };
        return ok();
    }
    match on(s, "return String(p.numKeys);").and_then(|n| json::<ae::A_long>(n.trim())) {
        Ok(n) => {
            *out = n;
            ok()
        }
        Err(e) => e,
    }
}

/// AEGP_GetKeyframeTime.
pub(super) fn time(s: StreamRef, at: Index, mode: ae::AEGP_LTimeMode, out: &mut ae::A_Time) -> E {
    let [layer, comp] = match key(s, at) {
        Ok(k) => k.times,
        Err(e) => return e,
    };
    let scale = scale(s);
    let seconds = if in_comp(mode) { comp } else { layer };
    *out = ae::A_Time {
        value: (seconds * f64::from(scale)).round() as ae::A_long,
        scale: scale as ae::A_u_long,
    };
    ok()
}

/// AEGP_GetNewKeyframeValue.
pub(super) fn value(s: StreamRef, h: Stream, at: Index, out: &mut Value) -> E {
    let there = |_| crate::gaps::refused(NO_KEY);
    match kind_of(h, s).and_then(|kind| Ok((kind, key(s, at).map_err(there)?))) {
        // A path or a text is no numbers: it is what the property is then.
        Ok((kind, k))
            if [ae::AEGP_StreamType_MASK, ae::AEGP_StreamType_TEXT_DOCUMENT]
                .map(|t| t as i64)
                .contains(&kind) =>
        {
            const UNITS: u32 = 100_000;
            let t = ae::A_Time {
                value: (k.times[1] * f64::from(UNITS)).round() as ae::A_long,
                scale: UNITS as ae::A_u_long,
            };
            let StreamRef::Tree { layer, .. } = s else {
                return bad();
            };
            let mode = ae::AEGP_LTimeMode_CompTime as ae::AEGP_LTimeMode;
            // SAFETY: called while the plug-in runs a command or an idle hook.
            let frame = unsafe { super::scene::frame_of(layer) };
            match frame.and_then(|f| streams::value_at(f, s, mode, &t, true).ok()) {
                Some(val) => {
                    *out = Value { streamH: h, val };
                    ok()
                }
                None => bad(),
            }
        }
        Ok((kind, k)) => {
            *out = Value {
                streamH: h,
                val: value_of(kind, &k.value),
            };
            ok()
        }
        Err(e) => e,
    }
}

/// AEGP_GetKeyframeInterpolation.
pub(super) fn interpolation(s: StreamRef, at: Index) -> Result<[Kind; 2], E> {
    key(s, at).map(|k| k.kinds.map(|k| k as Kind))
}

/// When it is as a script says it.
fn at_time(mode: ae::AEGP_LTimeMode, t: &ae::A_Time) -> String {
    let seconds = f64::from(t.value) / f64::from(t.scale.max(1));
    match in_comp(mode) {
        true => seconds.to_string(),
        false => format!("(l.startTime + {seconds} * l.stretch / 100)"),
    }
}

/// What puts a keyframe at `when` that changes nothing, and says its place.
fn insertion(s: StreamRef, when: &str) -> String {
    let marks = matches!(
        s,
        StreamRef::CompMarkers { .. } | StreamRef::Layer { which: MARKER, .. }
    );
    let add = match marks {
        true => "p.setValueAtTime(t, new MarkerValue(''));",
        false => "p.setValueAtTime(t, p.valueAtTime(t, true));",
    };
    format!(
        "var t = {when}, k = 0; try {{ k = p.nearestKeyIndex(t); }} \
         catch (e) {{ if (String(e && e.message).indexOf('no keyframes') < 0) throw e; }} \
         if (!(k && Math.abs(p.keyTime(k) - t) < 0.0001)) {{ {add} k = p.nearestKeyIndex(t); }} \
         return String(k - 1);"
    )
}

/// AEGP_InsertKeyframe.
unsafe extern "C" fn insert(
    h: Stream,
    mode: ae::AEGP_LTimeMode,
    t: *const ae::A_Time,
    out: *mut Index,
) -> E {
    // SAFETY: the plug-in's handle, time and out value.
    let (s, node, t, out) =
        unsafe { (streams::stream(h), streams::node(h), t.as_ref(), fresh(out)) };
    let (Some(s), Some(t)) = (s, t) else {
        return bad();
    };
    let made = change_keys(s, node, &insertion(s, &at_time(mode, t)));
    match made.and_then(|n| json::<Index>(n.trim())) {
        Ok(n) => {
            if let Some(out) = out {
                *out = n;
            }
            ok()
        }
        Err(e) => e,
    }
}

/// A change to keyframe `at` of resolved stream `s`: `body` has it as `i`.
fn change_key_on(s: StreamRef, node: Option<u32>, at: Index, body: &str) -> E {
    let i = i64::from(at) + 1;
    let body = format!(
        "var i = {i}; if (i < 1 || i > p.numKeys) throw new Error('no such keyframe'); {body}"
    );
    done(change_keys(s, node, &body))
}

/// A change to keyframe `at` of stream `h`: `body` has it as `i`.
///
/// # Safety
/// `h` is the plug-in's handle.
unsafe fn change_key(h: Stream, at: Index, body: &str) -> E {
    // SAFETY: as the caller accepts.
    let (Some(s), node) = (unsafe { streams::stream(h) }, unsafe { streams::node(h) }) else {
        return bad();
    };
    change_key_on(s, node, at, body)
}

/// AEGP_DeleteKeyframe.
unsafe extern "C" fn delete(h: Stream, at: Index) -> E {
    // SAFETY: the plug-in's handle.
    unsafe { change_key(h, at, "p.removeKey(i);") }
}

/// AEGP_SetKeyframeValue.
unsafe extern "C" fn set_value<const OLD: bool>(h: Stream, at: Index, v: *const Value) -> E {
    // SAFETY: the plug-in's handle and value.
    let (s, node, v) = unsafe { (streams::stream(h), streams::node(h), v.as_ref()) };
    let (Some(s), Some(v)) = (s, v) else {
        return bad();
    };
    // SAFETY: a value of that stream.
    match kind_of(h, s).map(|kind| unsafe { literal(kind, &v.val, OLD) }) {
        Ok(Some(value)) => change_key_on(
            s,
            node,
            at,
            &format!("p.setValueAtKey(i, {});", within(&value)),
        ),
        Ok(None) => bad(),
        Err(e) => e,
    }
}

/// AEGP_GetNewKeyframeSpatialTangents.
unsafe extern "C" fn tangents(
    _: ae::AEGP_PluginID,
    h: Stream,
    at: Index,
    before: *mut Value,
    after: *mut Value,
) -> E {
    // SAFETY: the plug-in's handle.
    let Some(s) = (unsafe { here(h) }) else {
        return bad();
    };
    let k = match kind_of(h, s).map(is_place) {
        Ok(true) => key(s, at),
        Ok(false) => return crate::gaps::refused(NO_PLACE),
        Err(e) => Err(e),
    };
    let k = match k {
        Ok(k) => k,
        Err(e) => return e,
    };
    let three = ae::AEGP_StreamType_ThreeD_SPATIAL as i64;
    for (out, v) in [before, after].into_iter().zip(&k.tangents) {
        // SAFETY: the plug-in's out values, or null.
        if let Some(out) = unsafe { out.as_mut() } {
            *out = Value {
                streamH: h,
                val: value_of(three, v),
            };
        }
    }
    ok()
}

/// AEGP_SetKeyframeSpatialTangents.
unsafe extern "C" fn set_tangents(
    h: Stream,
    at: Index,
    before: *const Value,
    after: *const Value,
) -> E {
    // SAFETY: the plug-in's handle and values.
    let (s, node, before, after) = unsafe {
        (
            streams::stream(h),
            streams::node(h),
            before.as_ref(),
            after.as_ref(),
        )
    };
    let Some(s) = s else { return bad() };
    let kind = match kind_of(h, s) {
        Ok(kind) if is_place(kind) => kind,
        Ok(_) => return crate::gaps::refused(NO_PLACE),
        Err(e) => return e,
    };
    let one = |v: Option<&Value>, now: &str| match v {
        // SAFETY: a value of that stream.
        Some(v) => unsafe { literal(kind, &v.val, false) }.unwrap_or_else(|| now.into()),
        None => now.to_owned(),
    };
    let body = format!(
        "p.setSpatialTangentsAtKey(i, {}, {});",
        one(before, "p.keyInSpatialTangent(i)"),
        one(after, "p.keyOutSpatialTangent(i)")
    );
    change_key_on(s, node, at, &body)
}

/// AEGP_GetKeyframeTemporalEase: influences are parts of one here, of a hundred in scripts.
unsafe extern "C" fn ease(
    h: Stream,
    at: Index,
    dimension: ae::A_long,
    before: *mut Ease,
    after: *mut Ease,
) -> E {
    // SAFETY: the plug-in's handle.
    let Some(s) = (unsafe { here(h) }) else {
        return bad();
    };
    let k = match key(s, at) {
        Ok(k) => k,
        Err(e) => return e,
    };
    for (out, all) in [before, after].into_iter().zip(&k.eases) {
        let one = usize::try_from(dimension).ok().and_then(|d| all.get(d));
        let Some([speed, influence]) = one else {
            return bad();
        };
        // SAFETY: the plug-in's out values, or null.
        if let Some(out) = unsafe { fresh(out) } {
            *out = Ease {
                speedF: *speed,
                influenceF: influence / 100.0,
            };
        }
    }
    ok()
}

/// AEGP_SetKeyframeTemporalEase.
unsafe extern "C" fn set_ease(
    h: Stream,
    at: Index,
    dimension: ae::A_long,
    before: *const Ease,
    after: *const Ease,
) -> E {
    // SAFETY: the plug-in's values, or null.
    let [before, after] = [before, after].map(|e| unsafe { e.as_ref() });
    let one = |e: Option<&Ease>, name: &str| {
        e.map_or(String::new(), |e| {
            let influence = (e.influenceF * 100.0).clamp(0.1, 100.0);
            format!(
                "{name}[{dimension}] = new KeyframeEase({}, {influence});",
                e.speedF
            )
        })
    };
    let body = format!(
        "var a = p.keyInTemporalEase(i), b = p.keyOutTemporalEase(i); \
         if (!({dimension} in a)) throw new Error('no such dimension'); {} {} p.setTemporalEaseAtKey(i, a, b);",
        one(before, "a"),
        one(after, "b")
    );
    // SAFETY: the plug-in's handle.
    unsafe { change_key(h, at, &body) }
}

/// AEGP_GetKeyframeFlags.
unsafe extern "C" fn flags(h: Stream, at: Index, out: *mut ae::AEGP_KeyframeFlags) -> E {
    // SAFETY: the plug-in's handle and out value.
    match unsafe { (here(h), fresh(out)) } {
        (Some(s), Some(out)) => match key(s, at) {
            Ok(k) => {
                *out = k.flags as ae::AEGP_KeyframeFlags;
                ok()
            }
            Err(e) => e,
        },
        _ => bad(),
    }
}

/// AEGP_SetKeyframeFlag.
unsafe extern "C" fn set_flag(
    h: Stream,
    at: Index,
    flag: ae::AEGP_KeyframeFlags,
    on: ae::A_Boolean,
) -> E {
    let name = match flag as u32 {
        1 => "setTemporalContinuousAtKey",
        2 => "setTemporalAutoBezierAtKey",
        4 => "setSpatialContinuousAtKey",
        8 => "setSpatialAutoBezierAtKey",
        16 => "setRovingAtKey",
        _ => return bad(),
    };
    // SAFETY: the plug-in's handle.
    unsafe { change_key(h, at, &format!("p.{name}(i, {});", on != 0)) }
}

/// AEGP_SetKeyframeInterpolation.
unsafe extern "C" fn set_interpolation(h: Stream, at: Index, before: Kind, after: Kind) -> E {
    let name = |k: Kind| match k as u32 {
        k if k == ae::AEGP_KeyInterp_LINEAR as u32 => Some("LINEAR"),
        k if k == ae::AEGP_KeyInterp_BEZIER as u32 => Some("BEZIER"),
        k if k == ae::AEGP_KeyInterp_HOLD as u32 => Some("HOLD"),
        _ => None,
    };
    let (Some(before), Some(after)) = (name(before), name(after)) else {
        return bad();
    };
    let kind = "KeyframeInterpolationType";
    let body = format!("p.setInterpolationTypeAtKey(i, {kind}.{before}, {kind}.{after});");
    // SAFETY: the plug-in's handle.
    unsafe { change_key(h, at, &body) }
}

/// AEGP_GetKeyframeLabelColorIndex.
unsafe extern "C" fn label(h: Stream, at: Index, out: *mut ae::A_long) -> E {
    // SAFETY: the plug-in's handle and out value.
    match unsafe { (here(h), fresh(out)) } {
        (Some(s), Some(out)) => match key(s, at) {
            Ok(k) => {
                *out = k.label as ae::A_long;
                ok()
            }
            Err(e) => e,
        },
        _ => bad(),
    }
}

/// AEGP_SetKeyframeLabelColorIndex.
unsafe extern "C" fn set_label(h: Stream, at: Index, to: ae::A_long) -> E {
    // SAFETY: the plug-in's handle.
    unsafe { change_key(h, at, &format!("p.setLabelAtKey(i, {to});")) }
}

fn layer_to_comp_time(start_time: f64, stretch: f64, seconds: f64) -> f64 {
    start_time + seconds * stretch / 100.0
}

/// Keyframes that are all added at once.
struct Adding {
    stream: StreamRef,
    node: Option<u32>,
    kind: i64,
    start_time: f64,
    stretch: f64,
    /// The times of the comp there are keyframes at, those to come among them.
    times: Vec<f64>,
    /// When, and what as a script has it: nothing yet.
    new: Vec<(f64, Option<String>)>,
}

static ADDING: Mutex<Option<HashMap<usize, Adding>>> = Mutex::new(None);

fn adding<T>(h: Many, f: impl FnOnce(&mut Adding) -> Result<T, E>) -> Result<T, E> {
    let mut all = ADDING.lock().unwrap_or_else(PoisonError::into_inner);
    let one = all.as_mut().and_then(|a| a.get_mut(&(h as usize)));
    f(one.ok_or_else(bad)?)
}

/// AEGP_StartAddKeyframes.
unsafe extern "C" fn start(h: Stream, out: *mut Many) -> E {
    // SAFETY: the plug-in's handle and out value.
    let (Some(s), node, Some(out)) = (
        unsafe { streams::stream(h) },
        unsafe { streams::node(h) },
        unsafe { fresh(out) },
    ) else {
        return bad();
    };
    let kind = match kind_of(h, s) {
        Ok(k) => k,
        Err(e) => return e,
    };
    let body = "var t = []; for (var i = 1; i <= p.numKeys; i++) t.push(p.keyTime(i)); \
                return j([l.startTime, l.stretch, t]);";
    let (start_time, stretch, times): (f64, f64, Vec<f64>) =
        match change(Some(s), body).and_then(|t| json(&t)) {
            Ok(data) => data,
            Err(e) => return e,
        };
    // (Any place of its own is a handle.)
    let made = Box::into_raw(Box::new(0u8)) as usize;
    let mut all = ADDING.lock().unwrap_or_else(PoisonError::into_inner);
    let one = Adding {
        stream: s,
        node,
        kind,
        start_time,
        stretch,
        times,
        new: Vec::new(),
    };
    all.get_or_insert_default().insert(made, one);
    *out = made as Many;
    ok()
}

/// AEGP_AddKeyframes: where it will be among all of them.
unsafe extern "C" fn add(
    h: Many,
    mode: ae::AEGP_LTimeMode,
    t: *const ae::A_Time,
    out: *mut ae::A_long,
) -> E {
    // SAFETY: the plug-in's time and out value.
    let (Some(t), out) = (unsafe { (t.as_ref(), fresh(out)) }) else {
        return bad();
    };
    let place = adding(h, |a| {
        let seconds = f64::from(t.value) / f64::from(t.scale.max(1));
        let seconds = match in_comp(mode) {
            true => seconds,
            false => layer_to_comp_time(a.start_time, a.stretch, seconds),
        };
        let place = a.times.partition_point(|at| *at < seconds - 1e-4);
        if a.times
            .get(place)
            .is_none_or(|at| (at - seconds).abs() > 1e-4)
        {
            a.times.insert(place, seconds);
        }
        a.new.push((seconds, None));
        Ok(place)
    });
    match place {
        Ok(place) => {
            if let Some(out) = out {
                *out = place as ae::A_long;
            }
            ok()
        }
        Err(e) => e,
    }
}

/// AEGP_SetAddKeyframe.
unsafe extern "C" fn set_added<const OLD: bool>(h: Many, at: ae::A_long, v: *const Value) -> E {
    // SAFETY: the plug-in's value.
    let Some(v) = (unsafe { v.as_ref() }) else {
        return bad();
    };
    let set = adding(h, |a| {
        // SAFETY: a value of that stream.
        let value = unsafe { literal(a.kind, &v.val, OLD) }.ok_or_else(bad)?;
        let when = usize::try_from(at).ok().and_then(|i| a.times.get(i));
        let when = *when.ok_or_else(bad)?;
        let mut new = a.new.iter_mut();
        let one = new.find(|(t, _)| (t - when).abs() < 1e-4);
        one.ok_or_else(bad)?.1 = Some(value);
        Ok(())
    });
    set.map_or_else(|e| e, |()| ok())
}

/// AEGP_EndAddKeyframes.
unsafe extern "C" fn end(really: ae::A_Boolean, h: Many) -> E {
    let mut all = ADDING.lock().unwrap_or_else(PoisonError::into_inner);
    let one = all.as_mut().and_then(|a| a.remove(&(h as usize)));
    drop(all);
    let Some(a) = one else { return bad() };
    // SAFETY: made by `start`, and no longer known.
    drop(unsafe { Box::from_raw(h.cast::<u8>()) });
    if really == 0 || a.new.is_empty() {
        return ok();
    }
    let all: Vec<String> = (a.new.iter())
        .map(|(t, v)| {
            let v = v.clone();
            let v = v.unwrap_or_else(|| format!("p.valueAtTime({t}, true)"));
            format!("p.setValueAtTime({t}, {});", within(&v))
        })
        .collect();
    done(change_keys(a.stream, a.node, &all.concat()))
}

/// The functions of the Keyframe suite that are here.
pub(super) fn given(version: i32) -> Vec<(&'static str, Stub)> {
    type Long = ae::A_long;
    type Is = ae::A_Boolean;
    type Mode = ae::AEGP_LTimeMode;
    type Time = ae::A_Time;
    type Flags = ae::AEGP_KeyframeFlags;
    macro_rules! f {
        ($name:literal, $f:expr $(, $t:ty)*) => {
            ($name, slot!($f, unsafe extern "C" fn($($t),*) -> E))
        };
    }
    #[rustfmt::skip]
    let mut fns = vec![
        f!("AEGP_InsertKeyframe", insert, Stream, Mode, *const Time, *mut Index),
        f!("AEGP_DeleteKeyframe", delete, Stream, Index),
        f!("AEGP_GetKeyframeTemporalEase", ease, Stream, Index, Long, *mut Ease, *mut Ease),
        f!("AEGP_SetKeyframeTemporalEase", set_ease, Stream, Index, Long, *const Ease, *const Ease),
        f!("AEGP_GetKeyframeFlags", flags, Stream, Index, *mut Flags),
        f!("AEGP_SetKeyframeFlag", set_flag, Stream, Index, Flags, Is),
        f!("AEGP_SetKeyframeInterpolation", set_interpolation, Stream, Index, Kind, Kind),
        f!("AEGP_StartAddKeyframes", start, Stream, *mut Many),
        f!("AEGP_AddKeyframes", add, Many, Mode, *const Time, *mut Long),
        f!("AEGP_EndAddKeyframes", end, Is, Many),
        f!("AEGP_GetKeyframeLabelColorIndex", label, Stream, Index, *mut Long),
        f!("AEGP_SetKeyframeLabelColorIndex", set_label, Stream, Index, Long),
        f!("AEGP_GetNewKeyframeSpatialTangents", tangents, ae::AEGP_PluginID, Stream, Index, *mut Value, *mut Value),
        f!("AEGP_SetKeyframeSpatialTangents", set_tangents, Stream, Index, *const Value, *const Value),
    ];
    #[rustfmt::skip]
    fns.extend(match version < ae::kAEGPKeyframeSuiteVersion4 as i32 {
        true => [
            f!("AEGP_SetKeyframeValue", set_value::<true>, Stream, Index, *const Value),
            f!("AEGP_SetAddKeyframe", set_added::<true>, Many, Long, *const Value),
        ],
        false => [
            f!("AEGP_SetKeyframeValue", set_value::<false>, Stream, Index, *const Value),
            f!("AEGP_SetAddKeyframe", set_added::<false>, Many, Long, *const Value),
        ],
    });
    fns
}

#[cfg(test)]
mod tests {
    use after_effects_sys as ae;
    use bae_aex_host::ipc::{CompInfo, MaskPath, Scene, SceneMask, StreamGroup, StreamKind};

    use super::super::dynamic::tests::{layer, node};
    use super::super::{idle, with_idle};
    use super::*;

    fn mask_scene() -> Scene {
        let mut path = bae_aex_host::ipc::StreamNode {
            kind: StreamKind::Path,
            value: [0.0; 4],
            ..node("ADBE Mask Shape", StreamGroup::Leaf, Vec::new())
        };
        path.path = Some(MaskPath {
            id: 1,
            name: String::new(),
            closed: true,
            inverted: false,
            mode: 1,
            vertices: vec![[10.0, 20.0, 0.0, 0.0, 0.0, 0.0]],
            opacity: 100.0,
            feather: [0.0; 2],
            expansion: 0.0,
            linear_falloff: false,
            feathers: Vec::new(),
        });
        let opacity = bae_aex_host::ipc::StreamNode {
            kind: StreamKind::OneD,
            value: [100.0, 0.0, 0.0, 0.0],
            ..node("ADBE Mask Opacity", StreamGroup::Leaf, Vec::new())
        };
        let mask = node("ADBE Mask Atom", StreamGroup::Named, vec![path, opacity]);
        let parade = node("ADBE Mask Parade", StreamGroup::Indexed, vec![mask]);
        let root = node("ADBE AV Layer", StreamGroup::Named, vec![parade]);
        Scene {
            comp: CompInfo {
                id: 9,
                width: 100,
                height: 100,
                pixel_aspect: 1.0,
                frame_rate: [25, 1],
                duration: 10.0,
                ..CompInfo::default()
            },
            time: 0.0,
            layers: vec![layer(77, Some(root))],
            masks: vec![(
                77,
                vec![SceneMask {
                    name: "Mask 1".into(),
                    mode: 1,
                    ..Default::default()
                }],
            )],
        }
    }

    #[test]
    fn layer_to_comp_time_matches_extendscript_math() {
        assert_eq!(layer_to_comp_time(2.0, 100.0, 1.5), 3.5);
        assert_eq!(layer_to_comp_time(2.0, 50.0, 3.0), 3.5);
        assert_eq!(layer_to_comp_time(2.0, -100.0, 1.5), 0.5);
        assert_eq!(layer_to_comp_time(2.0, 0.0, 5.0), 2.0);
        assert_eq!(layer_to_comp_time(0.0, 100.0, 4.25), 4.25);
    }

    #[test]
    fn mask_insert_and_set_reuse_cached_type_and_tree_without_reloading_scene() {
        let scene_calls = std::cell::Cell::new(0usize);
        let stamp = std::cell::Cell::new(100u64);
        let mut script = |source: &str| {
            if source.contains(super::super::scene::ASKS) {
                scene_calls.set(scene_calls.get() + 1);
                return Ok(serde_json::to_string(&mask_scene()).unwrap());
            }
            if source.contains("instanceof CameraLayer") {
                return Ok(
                    "[77,9,1,0,0,10,100,false,false,100,100,\"av\",0,25,[0,0,0],true,false,false,false,false,false,4212,1]"
                        .into(),
                );
            }
            if source.contains("nearestKeyIndex") {
                stamp.set(stamp.get() + 1);
                super::super::script::set_idle_stamp(stamp.get());
                return Ok("0".into());
            }
            if source.contains("setValueAtKey") {
                stamp.set(stamp.get() + 1);
                super::super::script::set_idle_stamp(stamp.get());
                return Ok(String::new());
            }
            Ok(String::new())
        };
        let _one = crate::host::ONE_CALL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mask_suite =
            super::super::masks::mask_suite(ae::kAEGPMaskSuiteVersion6 as i32).unwrap();
        let stream_suite =
            super::super::streams::suite(ae::kAEGPStreamSuiteVersion5 as i32).unwrap();
        // SAFETY: suite pointers match requested versions; all out pointers are locals.
        let mask_suite = unsafe { &*mask_suite.cast::<ae::AEGP_MaskSuite6>() };
        // SAFETY: `stream_suite` matches `kAEGPStreamSuiteVersion5`.
        let stream_suite = unsafe { &*stream_suite.cast::<ae::AEGP_StreamSuite5>() };
        let mut key_value = 0.0f64;
        // SAFETY: suite functions are called inside `with_idle` using handles returned by them.
        with_idle(None, stamp.get(), &mut script, || unsafe {
            let layer = idle::layer_handle(None, "app.project.layerByID(77)").unwrap();
            let mut mask = std::ptr::null_mut();
            assert_eq!(
                mask_suite.AEGP_GetLayerMaskByIndex.unwrap()(layer, 0, &mut mask),
                ok()
            );
            let mut stream = std::ptr::null_mut();
            assert_eq!(
                stream_suite.AEGP_GetNewMaskStream.unwrap()(
                    0,
                    mask,
                    ae::AEGP_MaskStream_OPACITY as ae::AEGP_MaskStream,
                    &mut stream
                ),
                ok()
            );
            assert_eq!(
                streams::cached_type(stream),
                Some(ae::AEGP_StreamType_OneD as ae::AEGP_StreamType)
            );
            let before_loops = scene_calls.get();
            let comp_mode = ae::AEGP_LTimeMode_CompTime as ae::AEGP_LTimeMode;
            for frame in 0..3 {
                let t = ae::A_Time {
                    value: frame,
                    scale: 25,
                };
                let mut idx = -1;
                assert_eq!(insert(stream, comp_mode, &t, &mut idx), ok());
                assert_eq!(idx, 0);
                key_value = 50.0 + f64::from(frame);
                let val = Value {
                    streamH: stream,
                    val: ae::AEGP_StreamVal2 { one_d: key_value },
                };
                assert_eq!(set_value::<false>(stream, idx, &val), ok());
            }
            assert_eq!(
                scene_calls.get(),
                before_loops,
                "insert/set_value must not reload __scene on each keyframe"
            );
            // External script stamp bump (without note_key_mutation) still reloads __scene.
            stamp.set(stamp.get() + 10);
            super::super::script::set_idle_stamp(stamp.get());
            assert!(streams::stream(stream).is_some());
            assert_eq!(scene_calls.get(), before_loops + 1);
            assert_eq!(stream_suite.AEGP_DisposeStream.unwrap()(stream), ok());
            assert_eq!(mask_suite.AEGP_DisposeMask.unwrap()(mask), ok());
        });
        assert_eq!(key_value, 52.0);
    }

    #[test]
    fn start_add_set_end_computes_layer_time_without_per_key_ipc() {
        let calls = std::cell::RefCell::new(Vec::<String>::new());
        let mut script = |source: &str| {
            calls.borrow_mut().push(source.to_owned());
            if source.contains(super::super::scene::ASKS) {
                return Ok(serde_json::to_string(&mask_scene()).unwrap());
            }
            if source.contains("instanceof CameraLayer") {
                return Ok(
                    "[77,9,1,2,0,10,50,false,false,100,100,\"av\",0,25,[0,0,0],true,false,false,false,false,false,4212,1]"
                        .into(),
                );
            }
            if source.contains("l.startTime, l.stretch") {
                return Ok("[2.0, 50.0, [1.0, 5.0]]".into());
            }
            Ok(String::new())
        };
        let _one = crate::host::ONE_CALL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mask_suite =
            super::super::masks::mask_suite(ae::kAEGPMaskSuiteVersion6 as i32).unwrap();
        let stream_suite =
            super::super::streams::suite(ae::kAEGPStreamSuiteVersion5 as i32).unwrap();
        // SAFETY: `mask_suite` matches `kAEGPMaskSuiteVersion6`.
        let mask_suite = unsafe { &*mask_suite.cast::<ae::AEGP_MaskSuite6>() };
        // SAFETY: `stream_suite` matches `kAEGPStreamSuiteVersion5`.
        let stream_suite = unsafe { &*stream_suite.cast::<ae::AEGP_StreamSuite5>() };
        // SAFETY: suite functions are called inside `with_idle` using handles returned by them.
        with_idle(None, 200, &mut script, || unsafe {
            let layer = idle::layer_handle(None, "app.project.layerByID(77)").unwrap();
            let mut mask = std::ptr::null_mut();
            assert_eq!(
                mask_suite.AEGP_GetLayerMaskByIndex.unwrap()(layer, 0, &mut mask),
                ok()
            );
            let mut stream = std::ptr::null_mut();
            assert_eq!(
                stream_suite.AEGP_GetNewMaskStream.unwrap()(
                    0,
                    mask,
                    ae::AEGP_MaskStream_OPACITY as ae::AEGP_MaskStream,
                    &mut stream
                ),
                ok()
            );
            let mut many = std::ptr::null_mut();
            assert_eq!(start(stream, &mut many), ok());
            let calls_after_start = calls.borrow().len();
            let layer_mode = ae::AEGP_LTimeMode_LayerTime as ae::AEGP_LTimeMode;
            let mut at0 = -1;
            let mut at1 = -1;
            // LayerTime 2s at startTime=2, stretch=50% -> comp 3s (between 1s and 5s -> index 1)
            assert_eq!(
                add(
                    many,
                    layer_mode,
                    &ae::A_Time { value: 2, scale: 1 },
                    &mut at0
                ),
                ok()
            );
            assert_eq!(at0, 1);
            // LayerTime 8s -> comp 6s (after 5s -> index 3)
            assert_eq!(
                add(
                    many,
                    layer_mode,
                    &ae::A_Time { value: 8, scale: 1 },
                    &mut at1
                ),
                ok()
            );
            assert_eq!(at1, 3);
            let v0 = Value {
                streamH: stream,
                val: ae::AEGP_StreamVal2 { one_d: 25.0 },
            };
            let v1 = Value {
                streamH: stream,
                val: ae::AEGP_StreamVal2 { one_d: 75.0 },
            };
            assert_eq!(set_added::<false>(many, at0, &v0), ok());
            assert_eq!(set_added::<false>(many, at1, &v1), ok());
            assert_eq!(
                calls.borrow().len(),
                calls_after_start,
                "add and set_added must make zero script IPC calls"
            );
            assert_eq!(end(1, many), ok());
            assert_eq!(calls.borrow().len(), calls_after_start + 1);
            let end_script = calls.borrow().last().unwrap().clone();
            assert!(end_script.contains("p.setValueAtTime(3,"), "{end_script}");
            assert!(end_script.contains("p.setValueAtTime(6,"), "{end_script}");
            assert_eq!(stream_suite.AEGP_DisposeStream.unwrap()(stream), ok());
            assert_eq!(mask_suite.AEGP_DisposeMask.unwrap()(mask), ok());
        });
    }

    #[test]
    fn insertion_script_skips_num_keys_property_fetch() {
        let s = StreamRef::Tree { layer: 1, index: 2 };
        let body = insertion(s, "1.5");
        assert!(!body.contains("p.numKeys"), "{body}");
        assert!(body.contains("p.nearestKeyIndex(t)"), "{body}");
        assert!(body.contains("p.keyTime(k)"), "{body}");
    }
}
