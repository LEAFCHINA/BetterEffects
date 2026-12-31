//! LUT file readers: `.cube` (Iridas / Resolve, 1D, 3D or shaper + 3D),
//! `.spi1d`, `.spi3d` (Sony Pictures Imageworks), and unencrypted `.itx` (`ITX3`).

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use crate::ColorError;
use crate::lut::{Interpolation, Lut1d, Lut3d};
use crate::transform::{ColorOp, ColorTransform};

/// Bumped whenever configured Adobe/user LUT folders change so prior misses are retried.
static CAMERA_GEN: AtomicU64 = AtomicU64::new(1);

struct PresetLut {
    name: &'static str,
    read: fn(&str) -> Option<Vec<u8>>,
    data: OnceLock<Vec<u8>>,
    missed_gen: AtomicU64,
}

#[derive(Default)]
struct PresetTable {
    entries: OnceLock<Vec<PresetLut>>,
}

impl PresetTable {
    fn register(&self, names: &'static [&'static str], read: fn(&str) -> Option<Vec<u8>>) {
        self.entries.get_or_init(|| {
            names
                .iter()
                .map(|&name| PresetLut {
                    name,
                    read,
                    data: OnceLock::new(),
                    missed_gen: AtomicU64::new(0),
                })
                .collect()
        });
    }

    fn find(&self, name: &str) -> Option<&PresetLut> {
        self.entries.get()?.iter().find(|lut| lut.name == name)
    }

    fn get(&self, name: &str) -> Option<&[u8]> {
        let lut = self.find(name)?;
        if let Some(bytes) = lut.data.get() {
            return Some(bytes.as_slice());
        }
        let generation = CAMERA_GEN.load(Ordering::Acquire);
        if lut.missed_gen.load(Ordering::Acquire) == generation {
            return None;
        }
        match (lut.read)(lut.name) {
            Some(bytes) => {
                let _ = lut.data.set(bytes);
                lut.data.get().map(Vec::as_slice)
            }
            None => {
                lut.missed_gen.store(generation, Ordering::Release);
                None
            }
        }
    }

    fn missing(&self, name: &str) -> bool {
        self.find(name).is_none_or(|lut| {
            lut.data.get().is_none()
                && lut.missed_gen.load(Ordering::Acquire) == CAMERA_GEN.load(Ordering::Acquire)
        })
    }
}

static CAMERA: PresetTable = PresetTable {
    entries: OnceLock::new(),
};
static LOOK: PresetTable = PresetTable {
    entries: OnceLock::new(),
};

/// Only the fixed Input LUT menu is eligible for local lookup. Neither
/// project-supplied paths nor arbitrary names can enter this cache.
pub fn register_camera_luts(names: &'static [&'static str], read: fn(&str) -> Option<Vec<u8>>) {
    CAMERA.register(names, read);
}

/// Only the fixed Creative Look menu is eligible for local lookup.
pub fn register_look_luts(names: &'static [&'static str], read: fn(&str) -> Option<Vec<u8>>) {
    LOOK.register(names, read);
}

/// Forces preset LUT lookups that previously missed to retry after folder settings change.
pub fn invalidate_camera_luts() {
    CAMERA_GEN.fetch_add(1, Ordering::AcqRel);
}

/// Called on import or render. The bytes stay local, outside the project.
pub fn camera_lut(name: &str) -> Option<&'static [u8]> {
    CAMERA.get(name)
}

/// For the controls. Never read or wait for a file on the UI thread.
pub fn camera_lut_missing(name: &str) -> bool {
    CAMERA.missing(name)
}

/// Called on import or render. The bytes stay local, outside the project.
pub fn look_lut(name: &str) -> Option<&'static [u8]> {
    LOOK.get(name)
}

/// For the controls. Never read or wait for a file on the UI thread.
pub fn look_lut_missing(name: &str) -> bool {
    LOOK.missing(name)
}

fn perr(file: &str, line: usize, msg: impl Into<String>) -> ColorError {
    ColorError::Parse {
        what: file.to_string(),
        message: format!("line {line}: {}", msg.into()),
    }
}

fn floats(s: &str) -> Option<Vec<f32>> {
    s.split_whitespace()
        .map(|t| t.parse::<f32>().ok())
        .collect()
}

fn is_itx_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("itx"))
}

/// Reads a LUT file into a transform (3D LUTs use `interpolation`).
pub fn load(path: &Path, interpolation: Interpolation) -> Result<ColorTransform, ColorError> {
    if is_itx_path(path) {
        let bytes =
            std::fs::read(path).map_err(|e| ColorError::Io(format!("{}: {e}", path.display())))?;
        return parse_itx3(&bytes, interpolation);
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| ColorError::Io(format!("{}: {e}", path.display())))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    parse(name, &text, interpolation)
}

/// Embeds the display filename and validated LUT payload so a project survives a moved file.
pub fn embed(path: &Path) -> Result<Vec<u8>, ColorError> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if is_itx_path(path) {
        let body =
            std::fs::read(path).map_err(|e| ColorError::Io(format!("{}: {e}", path.display())))?;
        parse_itx3(&body, Interpolation::Linear)?;
        let mut out = Vec::with_capacity(name.len() + 1 + body.len());
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        out.extend_from_slice(&body);
        return Ok(out);
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| ColorError::Io(format!("{}: {e}", path.display())))?;
    parse(&name, &text, Interpolation::Linear)?;
    Ok(format!("{name}\0{text}").into_bytes())
}

/// Returns the filename for display without decoding the LUT body.
pub fn embedded_name(data: &[u8]) -> Option<&str> {
    let end = data.iter().position(|&b| b == 0)?;
    std::str::from_utf8(&data[..end]).ok()
}

/// Parses the self-contained value produced by [`embed`], or a raw unencrypted `ITX3` blob.
pub fn from_embedded(data: &[u8]) -> Result<ColorTransform, ColorError> {
    if is_valid_itx3(data) {
        return parse_itx3(data, Interpolation::Linear);
    }
    let name = embedded_name(data).ok_or_else(|| perr("embedded LUT", 1, "missing filename"))?;
    let body = &data[name.len() + 1..];
    if name
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("itx"))
    {
        return parse_itx3(body, Interpolation::Linear);
    }
    let text = std::str::from_utf8(body).map_err(|_| perr(name, 1, "expected UTF-8 LUT text"))?;
    parse(name, text, Interpolation::Linear)
}

/// Parses LUT text; the format is chosen by the file name's extension.
pub fn parse(
    name: &str,
    text: &str,
    interpolation: Interpolation,
) -> Result<ColorTransform, ColorError> {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "cube" => parse_cube(name, text, interpolation),
        "spi1d" => {
            parse_spi1d(name, text).map(|l| ColorTransform::from_ops([ColorOp::Lut1d(Arc::new(l))]))
        }
        "spi3d" => parse_spi3d(name, text, interpolation)
            .map(|l| ColorTransform::from_ops([ColorOp::Lut3d(Arc::new(l))])),
        _ => Err(ColorError::Unsupported(format!(
            "LUT format `.{ext}` ({name})"
        ))),
    }
}

/// Entries of the largest 1D LUT and along a side of the largest 3D LUT that
/// is read (Resolve writes 65536 and 129 at most): a damaged file can claim
/// more than there is memory for.
const MOST_1D: usize = 1 << 20;
const MOST_3D: usize = 256;
const ITX3_HEADER: usize = 40;

fn read_u32_le(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn read_f32_le(bytes: &[u8], at: usize) -> Option<f32> {
    Some(f32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn check_itx3_header(bytes: &[u8]) -> Result<(usize, [f32; 3], [f32; 3]), ColorError> {
    if bytes.len() < ITX3_HEADER || !bytes.starts_with(b"ITX3") {
        return Err(perr("ITX3", 1, "invalid ITX3 header"));
    }
    let size = read_u32_le(bytes, 4).unwrap_or(0) as usize;
    let channels = read_u32_le(bytes, 8).unwrap_or(0);
    let flags = read_u32_le(bytes, 12).unwrap_or(0);
    if !(2..=MOST_3D).contains(&size) {
        return Err(perr("ITX3", 1, format!("unsupported grid size {size}")));
    }
    if channels != 3 {
        return Err(perr(
            "ITX3",
            1,
            format!("expected 3 channels, got {channels}"),
        ));
    }
    // AE Creative `.itx` files with `flags != 0` carry encrypted payloads.
    if flags != 0 {
        return Err(ColorError::Unsupported(format!(
            "encrypted or flagged ITX3 LUT (flags={flags})"
        )));
    }
    let entries = size
        .checked_mul(size)
        .and_then(|n| n.checked_mul(size))
        .ok_or_else(|| perr("ITX3", 1, "grid size overflow"))?;
    let expected = entries
        .checked_mul(12)
        .and_then(|n| ITX3_HEADER.checked_add(n))
        .ok_or_else(|| perr("ITX3", 1, "payload size overflow"))?;
    if bytes.len() != expected {
        return Err(perr(
            "ITX3",
            1,
            format!("expected {expected} bytes, found {}", bytes.len()),
        ));
    }
    let domain_min = [
        read_f32_le(bytes, 16).unwrap_or(f32::NAN),
        read_f32_le(bytes, 20).unwrap_or(f32::NAN),
        read_f32_le(bytes, 24).unwrap_or(f32::NAN),
    ];
    let domain_max = [
        read_f32_le(bytes, 28).unwrap_or(f32::NAN),
        read_f32_le(bytes, 32).unwrap_or(f32::NAN),
        read_f32_le(bytes, 36).unwrap_or(f32::NAN),
    ];
    for i in 0..3 {
        if !domain_min[i].is_finite()
            || !domain_max[i].is_finite()
            || domain_max[i] <= domain_min[i]
        {
            return Err(perr("ITX3", 1, "invalid ITX3 domain range"));
        }
    }
    Ok((size, domain_min, domain_max))
}

/// Returns whether `data` has a valid, unencrypted `ITX3` header and exact payload length.
/// Per-entry finiteness is verified in [`parse_itx3`] when decoding once into the LUT cache.
pub fn is_valid_itx3(data: &[u8]) -> bool {
    check_itx3_header(data).is_ok()
}

/// Parses an unencrypted `ITX3` 3D LUT (`size³` little-endian RGB triplets, R-fastest).
pub fn parse_itx3(data: &[u8], interpolation: Interpolation) -> Result<ColorTransform, ColorError> {
    let (size, domain_min, domain_max) = check_itx3_header(data)?;
    let entries = size * size * size;
    let mut table = Vec::with_capacity(entries);
    for chunk in data[ITX3_HEADER..].as_chunks::<12>().0 {
        let r = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let g = f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        let b = f32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]);
        if !r.is_finite() || !g.is_finite() || !b.is_finite() {
            return Err(perr("ITX3", 1, "non-finite LUT value"));
        }
        table.push([r, g, b]);
    }
    Ok(ColorTransform::from_ops([ColorOp::Lut3d(Arc::new(
        Lut3d {
            size,
            data: table,
            domain_min,
            domain_max,
            interpolation,
        },
    ))]))
}

/// Splits After Effects Lumetri `param:0098` (`Embedded LUTs`) into positional `ITX3` entries.
/// Unusable entries (such as `flags != 0`) yield `None` in-place to preserve slot alignment;
/// corrupt framing returns an empty list.
pub fn ae_embedded_luts(raw: &[u8]) -> Vec<Option<&[u8]>> {
    if raw.is_empty() || raw == [0xfe, 0xfe] {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset < raw.len() {
        let Some(rem) = read_u32_le(raw, offset + 16).map(|n| n as usize) else {
            return Vec::new();
        };
        if rem < ITX3_HEADER {
            return Vec::new();
        }
        let Some(start) = offset.checked_add(20) else {
            return Vec::new();
        };
        let Some(end) = start.checked_add(rem) else {
            return Vec::new();
        };
        let Some(payload) = raw.get(start..end) else {
            return Vec::new();
        };
        if !payload.starts_with(b"ITX3") {
            return Vec::new();
        }
        out.push(is_valid_itx3(payload).then_some(payload));
        offset = end;
    }
    out
}

/// `.cube`: `LUT_1D_SIZE` and / or `LUT_3D_SIZE`, `DOMAIN_MIN/MAX` or
/// Resolve's `LUT_1D_INPUT_RANGE` / `LUT_3D_INPUT_RANGE`. A file with both
/// sizes is a 1D shaper followed by a 3D LUT.
pub fn parse_cube(
    name: &str,
    text: &str,
    interpolation: Interpolation,
) -> Result<ColorTransform, ColorError> {
    let mut size1 = 0usize;
    let mut size3 = 0usize;
    let mut dmin = [0.0f32; 3];
    let mut dmax = [1.0f32; 3];
    let mut range1: Option<[f32; 2]> = None;
    let mut range3: Option<[f32; 2]> = None;
    let mut data: Vec<[f32; 3]> = Vec::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut it = line.split_whitespace();
        let key = it.next().unwrap_or("");
        let rest: Vec<&str> = it.collect();
        let num = |i: usize| -> Result<f32, ColorError> {
            rest.get(i)
                .and_then(|t| t.parse().ok())
                .ok_or_else(|| perr(name, n + 1, format!("bad `{key}`")))
        };
        match key {
            "TITLE" => {}
            "LUT_1D_SIZE" => size1 = num(0)? as usize,
            "LUT_3D_SIZE" => size3 = num(0)? as usize,
            "DOMAIN_MIN" => dmin = [num(0)?, num(1)?, num(2)?],
            "DOMAIN_MAX" => dmax = [num(0)?, num(1)?, num(2)?],
            "LUT_1D_INPUT_RANGE" => range1 = Some([num(0)?, num(1)?]),
            "LUT_3D_INPUT_RANGE" => range3 = Some([num(0)?, num(1)?]),
            k if k
                .starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '+' || c == '.') =>
            {
                let v = floats(line)
                    .filter(|v| v.len() == 3)
                    .ok_or_else(|| perr(name, n + 1, "expected 3 numbers"))?;
                data.push([v[0], v[1], v[2]]);
            }
            // Unknown keywords (LUT_IN_VIDEO_RANGE …) are ignored, as Resolve does.
            _ => {}
        }
    }
    if size1 == 0 && size3 == 0 {
        return Err(perr(name, 0, "no LUT_1D_SIZE or LUT_3D_SIZE"));
    }
    if size1 > MOST_1D || size3 > MOST_3D {
        return Err(perr(name, 0, "the LUT is too large"));
    }
    let expected = size1 + size3 * size3 * size3;
    if data.len() != expected {
        return Err(perr(
            name,
            0,
            format!("expected {expected} entries, found {}", data.len()),
        ));
    }
    let mut ops = Vec::new();
    if size1 > 0 {
        let (lo, hi) = match range1 {
            Some(r) => ([r[0]; 3], [r[1]; 3]),
            None => (dmin, dmax),
        };
        ops.push(ColorOp::Lut1d(Arc::new(Lut1d {
            entries: data[..size1].to_vec(),
            domain_min: lo,
            domain_max: hi,
        })));
    }
    if size3 > 0 {
        if size3 < 2 {
            return Err(perr(name, 0, "LUT_3D_SIZE must be at least 2"));
        }
        let (lo, hi) = match range3 {
            Some(r) => ([r[0]; 3], [r[1]; 3]),
            // A shaper + 3D file applies DOMAIN_* to the shaper only.
            None if size1 > 0 => ([0.0; 3], [1.0; 3]),
            None => (dmin, dmax),
        };
        ops.push(ColorOp::Lut3d(Arc::new(Lut3d {
            size: size3,
            data: data[size1..].to_vec(),
            domain_min: lo,
            domain_max: hi,
            interpolation,
        })));
    }
    Ok(ColorTransform::from_ops(ops))
}

/// `.spi1d`: `Version 1`, `From lo hi`, `Length n`, `Components 1|3`, then the
/// values between `{` and `}`.
pub fn parse_spi1d(name: &str, text: &str) -> Result<Lut1d, ColorError> {
    let mut from = [0.0f32, 1.0];
    let mut length = 0usize;
    let mut components = 1usize;
    let mut entries: Vec<[f32; 3]> = Vec::new();
    let mut in_data = false;
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if in_data {
            if line.starts_with('}') {
                in_data = false;
                continue;
            }
            let v = floats(line).ok_or_else(|| perr(name, n + 1, "bad value"))?;
            match (components, v.len()) {
                (1, 1) => entries.push([v[0]; 3]),
                (2, 2) => entries.push([v[0], v[1], v[1]]),
                (3, 3) => entries.push([v[0], v[1], v[2]]),
                _ => {
                    return Err(perr(
                        name,
                        n + 1,
                        format!("expected {components} components"),
                    ));
                }
            }
            continue;
        }
        let mut it = line.split_whitespace();
        match it.next() {
            Some("Version") => {}
            Some("From") => {
                let v: Vec<f32> = it.filter_map(|t| t.parse().ok()).collect();
                if v.len() != 2 {
                    return Err(perr(name, n + 1, "bad From"));
                }
                from = [v[0], v[1]];
            }
            Some("Length") => {
                length = it
                    .next()
                    .and_then(|t| t.parse().ok())
                    .ok_or_else(|| perr(name, n + 1, "bad Length"))?
            }
            Some("Components") => {
                components = it
                    .next()
                    .and_then(|t| t.parse().ok())
                    .ok_or_else(|| perr(name, n + 1, "bad Components"))?
            }
            Some("{") => in_data = true,
            Some(other) => return Err(perr(name, n + 1, format!("unexpected `{other}`"))),
            None => {}
        }
    }
    if entries.len() != length || length < 2 {
        return Err(perr(
            name,
            0,
            format!("Length {length} but {} values", entries.len()),
        ));
    }
    Ok(Lut1d {
        entries,
        domain_min: [from[0]; 3],
        domain_max: [from[1]; 3],
    })
}

/// `.spi3d`: `SPILUT 1.0`, `3 3`, `n n n`, then `i j k r g b` lines.
pub fn parse_spi3d(
    name: &str,
    text: &str,
    interpolation: Interpolation,
) -> Result<Lut3d, ColorError> {
    let mut lines = text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty() && !l.trim().starts_with('#'));
    let header = lines.next().map(|(_, l)| l.trim()).unwrap_or("");
    if !header.starts_with("SPILUT") {
        return Err(perr(name, 1, "missing SPILUT header"));
    }
    lines.next();
    let (sn, sizes) = lines.next().ok_or_else(|| perr(name, 3, "missing sizes"))?;
    let s: Vec<usize> = sizes
        .split_whitespace()
        .filter_map(|t| t.parse().ok())
        .collect();
    if s.len() != 3 || s[0] != s[1] || s[1] != s[2] || s[0] < 2 {
        return Err(perr(name, sn + 1, "expected equal sizes ≥ 2"));
    }
    if s[0] > MOST_3D {
        return Err(perr(name, 0, "the LUT is too large"));
    }
    let n = s[0];
    let mut data = vec![[f32::NAN; 3]; n * n * n];
    for (ln, l) in lines {
        let v = floats(l)
            .filter(|v| v.len() == 6)
            .ok_or_else(|| perr(name, ln + 1, "expected `i j k r g b`"))?;
        let (i, j, k) = (v[0] as usize, v[1] as usize, v[2] as usize);
        if i >= n || j >= n || k >= n {
            return Err(perr(name, ln + 1, "index out of range"));
        }
        data[i + j * n + k * n * n] = [v[3], v[4], v[5]];
    }
    if data.iter().any(|e| e[0].is_nan()) {
        return Err(perr(name, 0, "missing entries"));
    }
    Ok(Lut3d {
        size: n,
        data,
        domain_min: [0.0; 3],
        domain_max: [1.0; 3],
        interpolation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sizes no file has are refused before memory is taken for them.
    #[test]
    fn claimed_sizes_are_limited() {
        for text in [
            "LUT_3D_SIZE 4294967295\n0 0 0\n",
            "LUT_3D_SIZE 2642246\n0 0 0\n",
            "LUT_1D_SIZE 99999999999999999999\n0 0 0\n",
            "LUT_1D_SIZE 1e999\n",
        ] {
            assert!(parse("a.cube", text, Interpolation::Linear).is_err());
        }
        let spi = "SPILUT 1.0\n3 3\n65536 65536 65536\n0 0 0 0 0 0\n";
        assert!(parse("a.spi3d", spi, Interpolation::Linear).is_err());
    }

    #[test]
    fn display_name_reads_only_the_embedded_header() {
        assert_eq!(embedded_name(&[]), None);
        assert_eq!(embedded_name(b"look.cube"), None);
        assert_eq!(embedded_name(b"look.cube\0\xff"), Some("look.cube"));
    }

    #[test]
    fn cube_1d_3d_and_shaper() {
        let t = parse(
            "a.cube",
            "TITLE \"x\"\nLUT_1D_SIZE 3\nDOMAIN_MAX 2 2 2\n0 0 0\n0.25 0.25 0.25\n1 1 1\n",
            Interpolation::Linear,
        )
        .unwrap();
        let o = t.apply_f64([1.0, 1.0, 2.0]);
        assert!((o[0] - 0.25).abs() < 1e-7 && (o[2] - 1.0).abs() < 1e-7);

        let mut body = String::new();
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    body.push_str(&format!("{} {} {}\n", r as f32 * 0.5, g as f32, b as f32));
                }
            }
        }
        let t = parse(
            "b.cube",
            &format!("# comment\nLUT_3D_SIZE 2\n{body}"),
            Interpolation::Tetrahedral,
        )
        .unwrap();
        let o = t.apply_f64([0.5, 0.5, 0.5]);
        assert!((o[0] - 0.25).abs() < 1e-7 && (o[1] - 0.5).abs() < 1e-7);

        let shaper =
            format!("LUT_1D_SIZE 2\nLUT_3D_SIZE 2\nLUT_1D_INPUT_RANGE 0 4\n0 0 0\n1 1 1\n{body}");
        let t = parse("c.cube", &shaper, Interpolation::Linear).unwrap();
        assert_eq!(t.ops().len(), 2);
        let o = t.apply_f64([2.0, 2.0, 2.0]);
        assert!((o[0] - 0.25).abs() < 1e-7, "{o:?}");
        assert!(parse("d.cube", "LUT_3D_SIZE 2\n0 0 0\n", Interpolation::Linear).is_err());
    }

    #[test]
    fn spi_formats() {
        let l = parse_spi1d(
            "a.spi1d",
            "Version 1\nFrom -0.5 1.5\nLength 3\nComponents 1\n{\n0\n0.5\n2\n}\n",
        )
        .unwrap();
        assert_eq!(l.domain_min, [-0.5; 3]);
        assert!((l.eval_channel(1, 0.5) - 0.5).abs() < 1e-7);
        let mut s = String::from("SPILUT 1.0\n3 3\n2 2 2\n");
        for i in 0..2 {
            for j in 0..2 {
                for k in 0..2 {
                    s.push_str(&format!(
                        "{i} {j} {k} {} {} {}\n",
                        i as f32,
                        j as f32 * 0.5,
                        k as f32
                    ));
                }
            }
        }
        let l = parse_spi3d("b.spi3d", &s, Interpolation::Linear).unwrap();
        let o = l.eval([1.0, 1.0, 0.0]);
        assert!((o[1] - 0.5).abs() < 1e-7);
    }

    fn make_itx3(size: u32, channels: u32, flags: u32, entries: &[[f32; 3]]) -> Vec<u8> {
        let mut out = Vec::with_capacity(ITX3_HEADER + entries.len() * 12);
        out.extend_from_slice(b"ITX3");
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        for v in [0.0f32, 0.0, 0.0, 1.0, 1.0, 1.0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for rgb in entries {
            for v in rgb {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        out
    }

    fn sample_entries(scale_r: f32) -> Vec<[f32; 3]> {
        let mut entries = Vec::with_capacity(8);
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    entries.push([r as f32 * scale_r, g as f32 * 0.5, b as f32 * 0.25]);
                }
            }
        }
        entries
    }

    fn wrap_ae_record(id: u8, payload: &[u8]) -> Vec<u8> {
        let mut rec = vec![id; 16];
        rec.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        rec.extend_from_slice(payload);
        rec
    }

    #[test]
    fn itx3_parses_rgb_in_r_fastest_order_and_validates_inputs() {
        let good = make_itx3(2, 3, 0, &sample_entries(1.0));
        assert!(is_valid_itx3(&good));
        let tx = parse_itx3(&good, Interpolation::Linear).unwrap();
        // R-fastest check: index (r=1, g=0, b=0) -> [1.0, 0.0, 0.0].
        let o = tx.apply_f64([1.0, 0.0, 0.0]);
        assert!((o[0] - 1.0).abs() < 1e-6 && o[1].abs() < 1e-6 && o[2].abs() < 1e-6);
        let o = tx.apply_f64([0.0, 1.0, 0.0]);
        assert!(o[0].abs() < 1e-6 && (o[1] - 0.5).abs() < 1e-6 && o[2].abs() < 1e-6);

        let encrypted = make_itx3(2, 3, 1, &sample_entries(1.0));
        assert!(!is_valid_itx3(&encrypted));
        assert!(matches!(
            parse_itx3(&encrypted, Interpolation::Linear),
            Err(ColorError::Unsupported(_))
        ));

        let bad_ch = make_itx3(2, 4, 0, &sample_entries(1.0));
        assert!(!is_valid_itx3(&bad_ch));
        assert!(parse_itx3(&bad_ch, Interpolation::Linear).is_err());

        let mut bad_len = good.clone();
        bad_len.truncate(bad_len.len() - 4);
        assert!(!is_valid_itx3(&bad_len));
        assert!(parse_itx3(&bad_len, Interpolation::Linear).is_err());

        let mut bad_entries = sample_entries(1.0);
        bad_entries[3][0] = f32::NAN;
        let nan_itx = make_itx3(2, 3, 0, &bad_entries);
        // Header check stays O(1); `parse_itx3` rejects non-finite entries on decode.
        assert!(parse_itx3(&nan_itx, Interpolation::Linear).is_err());
    }

    #[test]
    fn ae_embedded_luts_preserves_slot_alignment_and_rejects_corrupt_framing() {
        assert!(ae_embedded_luts(&[]).is_empty());
        assert!(ae_embedded_luts(&[0xfe, 0xfe]).is_empty());

        let first = make_itx3(2, 3, 0, &sample_entries(1.0));
        let second = make_itx3(2, 3, 0, &sample_entries(0.5));
        let flagged = make_itx3(2, 3, 1, &sample_entries(1.0));

        let one = wrap_ae_record(1, &first);
        let parsed = ae_embedded_luts(&one);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0], Some(first.as_slice()));

        let mut two = wrap_ae_record(1, &first);
        two.extend_from_slice(&wrap_ae_record(2, &second));
        let parsed = ae_embedded_luts(&two);
        assert_eq!(
            parsed,
            vec![Some(first.as_slice()), Some(second.as_slice())]
        );

        let mut mixed = wrap_ae_record(1, &flagged);
        mixed.extend_from_slice(&wrap_ae_record(2, &second));
        let parsed = ae_embedded_luts(&mixed);
        assert_eq!(parsed, vec![None, Some(second.as_slice())]);

        let mut corrupt = two.clone();
        corrupt.truncate(corrupt.len() - 8);
        assert!(ae_embedded_luts(&corrupt).is_empty());
    }

    #[test]
    fn from_embedded_reads_raw_itx3_and_named_itx() {
        let raw = make_itx3(2, 3, 0, &sample_entries(0.75));
        let o = from_embedded(&raw).unwrap().apply_f64([1.0, 0.0, 0.0]);
        assert!((o[0] - 0.75).abs() < 1e-6);

        let mut named = b"look.ITX\0".to_vec();
        named.extend_from_slice(&raw);
        assert_eq!(embedded_name(&named), Some("look.ITX"));
        let o = from_embedded(&named).unwrap().apply_f64([1.0, 0.0, 0.0]);
        assert!((o[0] - 0.75).abs() < 1e-6);
    }

    #[test]
    fn preset_table_retries_miss_after_invalidation() {
        use std::sync::atomic::AtomicBool;
        static PRESENT: AtomicBool = AtomicBool::new(false);
        fn read(_: &str) -> Option<Vec<u8>> {
            PRESENT.load(Ordering::Acquire).then(|| b"lut".to_vec())
        }
        static NAMES: &[&str] = &["Test"];
        let table = PresetTable::default();
        table.register(NAMES, read);
        assert_eq!(table.get("Test"), None);
        assert!(table.missing("Test"));
        PRESENT.store(true, Ordering::Release);
        // Cached miss stays until invalidated.
        assert_eq!(table.get("Test"), None);
        invalidate_camera_luts();
        assert!(!table.missing("Test"));
        assert_eq!(table.get("Test"), Some(&b"lut"[..]));
    }
}
