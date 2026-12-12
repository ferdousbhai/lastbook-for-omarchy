// SPDX-License-Identifier: MIT
//! Mapbox Vector Tiles (https://github.com/mapbox/vector-tile-spec, v2): the protocol buffer decoded by hand, since the
//! format needs only varints, length-delimited fields and two fixed-width floats.

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Str(String),
    Num(f64),
    Bool(bool),
}

impl Val {
    pub fn as_str(&self) -> Option<&str> {
        if let Val::Str(s) = self { Some(s) } else { None }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Val::Num(n) => Some(*n),
            Val::Bool(b) => Some(f64::from(u8::from(*b))),
            Val::Str(s) => s.parse().ok(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Geom {
    Point,
    Line,
    Polygon,
    Unknown,
}

#[derive(Clone, Copy, Debug)]
pub struct Feature {
    pub geom: Geom,
    tags_start: u32,
    tags_len: u32,
    parts_start: u32,
    parts_len: u32,
}

/// One decoded layer: all features' tags and geometry live in flat buffers on the layer, avoiding per-feature maps and
/// string clones.
#[derive(Clone, Debug)]
pub struct Layer {
    pub name: String,
    pub extent: f32,
    keys: Vec<String>,
    vals: Vec<Val>,
    tags: Vec<(u32, u32)>,
    points: Vec<(f32, f32)>,
    parts: Vec<(u32, u32)>,
    pub features: Vec<Feature>,
}

impl Layer {
    pub fn key_index(&self, k: &str) -> Option<u32> {
        self.keys.iter().position(|s| s == k).map(|i| i as u32)
    }

    pub fn val_at(&self, f: &Feature, ki: u32) -> Option<&Val> {
        let start = f.tags_start as usize;
        let end = start + f.tags_len as usize;
        self.tags[start..end].iter().rev().find(|&&(k, _)| k == ki).and_then(|&(_, v)| self.vals.get(v as usize))
    }

    pub fn str_at(&self, f: &Feature, ki: Option<u32>) -> Option<&str> {
        self.val_at(f, ki?).and_then(Val::as_str)
    }

    pub fn num_at(&self, f: &Feature, ki: Option<u32>) -> Option<f64> {
        self.val_at(f, ki?).and_then(Val::as_f64)
    }

    #[cfg(test)]
    pub fn str(&self, f: &Feature, k: &str) -> Option<&str> {
        self.str_at(f, self.key_index(k))
    }

    pub fn parts(&self, f: &Feature) -> impl Iterator<Item = &[(f32, f32)]> {
        let start = f.parts_start as usize;
        let end = start + f.parts_len as usize;
        self.parts[start..end].iter().map(|&(ps, pe)| &self.points[ps as usize..pe as usize])
    }

    pub fn first_point(&self, f: &Feature) -> Option<(f32, f32)> {
        if f.parts_len == 0 {
            return None;
        }
        let &(ps, pe) = self.parts.get(f.parts_start as usize)?;
        (ps < pe).then(|| self.points[ps as usize])
    }
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, p: 0 }
    }
    fn done(&self) -> bool {
        self.p >= self.b.len()
    }
    #[inline]
    fn varint(&mut self) -> Option<u64> {
        let first = *self.b.get(self.p)?;
        self.p += 1;
        if first < 0x80 {
            return Some(u64::from(first));
        }
        let mut out = u64::from(first & 0x7f);
        for shift in (7..64).step_by(7) {
            let byte = *self.b.get(self.p)?;
            self.p += 1;
            out |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(out);
            }
        }
        None
    }
    #[inline]
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.varint()? as usize;
        self.fixed(n)
    }
    #[inline]
    fn fixed(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.p..self.p.checked_add(n)?)?;
        self.p += n;
        Some(s)
    }
    /// The next (field, wire type).
    #[inline]
    fn key(&mut self) -> Option<(u64, u8)> {
        let k = self.varint()?;
        Some((k >> 3, (k & 7) as u8))
    }
    fn skip(&mut self, wire: u8) -> Option<()> {
        match wire {
            0 => {
                self.varint()?;
            }
            1 => {
                self.fixed(8)?;
            }
            2 => {
                self.bytes()?;
            }
            5 => {
                self.fixed(4)?;
            }
            _ => return None,
        }
        Some(())
    }
}

#[inline]
fn zigzag(n: u64) -> i64 {
    ((n >> 1) as i64) ^ -((n & 1) as i64)
}

fn value(b: &[u8]) -> Option<Val> {
    let mut r = Reader::new(b);
    let mut v = None;
    while !r.done() {
        let (f, w) = r.key()?;
        v = Some(match (f, w) {
            (1, 2) => Val::Str(String::from_utf8_lossy(r.bytes()?).into_owned()),
            (2, 5) => Val::Num(f64::from(f32::from_le_bytes(r.fixed(4)?.try_into().ok()?))),
            (3, 1) => Val::Num(f64::from_le_bytes(r.fixed(8)?.try_into().ok()?)),
            (4, 0) => Val::Num(r.varint()? as i64 as f64),
            (5, 0) => Val::Num(r.varint()? as f64),
            (6, 0) => Val::Num(zigzag(r.varint()?) as f64),
            (7, 0) => Val::Bool(r.varint()? != 0),
            _ => {
                r.skip(w)?;
                continue;
            }
        });
    }
    v
}

/// Decodes a feature's geometry directly into the layer's flat `points` and `parts` buffers, returning `(parts_start, parts_len)`.
fn decode_geometry(b: &[u8], points: &mut Vec<(f32, f32)>, parts: &mut Vec<(u32, u32)>) -> Option<(u32, u32)> {
    let mut r = Reader::new(b);
    let parts_start = parts.len() as u32;
    let mut cur_start = points.len() as u32;
    let (mut x, mut y) = (0i64, 0i64);
    while !r.done() {
        let header = r.varint()?;
        let (cmd, count) = (header & 7, (header >> 3) as usize);
        match cmd {
            1 | 2 => {
                points.reserve(count.min(b.len() / 2));
                for _ in 0..count {
                    let Some(dx) = r.varint() else { break };
                    let Some(dy) = r.varint() else { break };
                    x += zigzag(dx);
                    y += zigzag(dy);
                    let len = points.len() as u32;
                    if cmd == 1 && len > cur_start {
                        parts.push((cur_start, len));
                        cur_start = len;
                    }
                    points.push((x as f32, y as f32));
                }
            }
            7 => {
                let len = points.len() as u32;
                if len > cur_start {
                    let first = points[cur_start as usize];
                    points.push(first);
                }
            }
            _ => break,
        }
    }
    let len = points.len() as u32;
    if len > cur_start {
        parts.push((cur_start, len));
    }
    Some((parts_start, parts.len() as u32 - parts_start))
}

fn layer(b: &[u8]) -> Option<Layer> {
    let mut r = Reader::new(b);
    let (mut name, mut extent) = (String::new(), 4096.0f32);
    let (mut keys, mut vals, mut raw_features) = (Vec::new(), Vec::new(), Vec::new());
    while !r.done() {
        let (f, w) = r.key()?;
        match (f, w) {
            (1, 2) => name = String::from_utf8_lossy(r.bytes()?).into_owned(),
            (2, 2) => raw_features.push(r.bytes()?),
            (3, 2) => keys.push(String::from_utf8_lossy(r.bytes()?).into_owned()),
            (4, 2) => vals.push(value(r.bytes()?).unwrap_or(Val::Bool(false))),
            (5, 0) => {
                let e = r.varint()?;
                if e == 0 {
                    return None;
                }
                extent = e as f32;
            }
            _ => r.skip(w)?,
        }
    }
    let n_keys = keys.len();
    let n_vals = vals.len();
    let mut features = Vec::with_capacity(raw_features.len());
    let mut tags = Vec::with_capacity(raw_features.len().saturating_mul(3));
    let mut parts = Vec::with_capacity(raw_features.len());
    let mut points = Vec::with_capacity(raw_features.len().saturating_mul(4));
    for fb in raw_features {
        let mut r = Reader::new(fb);
        let (mut raw_tags, mut raw_geom, mut kind) = (&[][..], &[][..], Geom::Unknown);
        while !r.done() {
            let (f, w) = r.key()?;
            match (f, w) {
                (2, 2) => raw_tags = r.bytes()?,
                (3, 0) => {
                    kind = match r.varint()? {
                        1 => Geom::Point,
                        2 => Geom::Line,
                        3 => Geom::Polygon,
                        _ => Geom::Unknown,
                    }
                }
                (4, 2) => raw_geom = r.bytes()?,
                _ => r.skip(w)?,
            }
        }
        let tags_start = tags.len() as u32;
        if !raw_tags.is_empty() {
            let mut tr = Reader::new(raw_tags);
            while !tr.done() {
                let k = tr.varint()?;
                if tr.done() {
                    break;
                }
                let v = tr.varint()?;
                if (k as usize) < n_keys && (v as usize) < n_vals {
                    tags.push((k as u32, v as u32));
                }
            }
        }
        let tags_len = tags.len() as u32 - tags_start;
        let (parts_start, parts_len) = if raw_geom.is_empty() {
            (parts.len() as u32, 0)
        } else {
            decode_geometry(raw_geom, &mut points, &mut parts)?
        };
        features.push(Feature { geom: kind, tags_start, tags_len, parts_start, parts_len });
    }
    Some(Layer { name, extent, keys, vals, tags, points, parts, features })
}

/// Largest uncompressed vector tile decoded (matches engine/map_pois.py's MAX_TILE).
const MAX_TILE: usize = 64 * 1024 * 1024;

fn gunzip(data: &[u8], limit: usize) -> Option<Vec<u8>> {
    use gtk::gio::{self, prelude::InputStreamExtManual};
    let mem = gio::MemoryInputStream::from_bytes(&gtk::glib::Bytes::from(data));
    let stream = gio::ConverterInputStream::new(&mem, &gio::ZlibDecompressor::new(gio::ZlibCompressorFormat::Gzip));
    let mut out = Vec::with_capacity(data.len().saturating_mul(4).min(limit));
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = stream.read(&mut buf, gio::Cancellable::NONE).ok()?;
        if n == 0 {
            return Some(out);
        }
        if out.len().saturating_add(n) > limit {
            return None;
        }
        out.extend_from_slice(&buf[..n]);
    }
}

/// Decodes a tile (gzip-compressed or not).
pub fn decode(data: &[u8]) -> Vec<Layer> {
    let raw;
    let data = if data.starts_with(&[0x1f, 0x8b]) {
        let Some(out) = gunzip(data, MAX_TILE) else {
            return Vec::new();
        };
        raw = out;
        &raw[..]
    } else {
        data
    };
    let mut r = Reader::new(data);
    let mut layers = Vec::new();
    while !r.done() {
        let Some((f, w)) = r.key() else { break };
        if f == 3 && w == 2 {
            if let Some(b) = r.bytes()
                && let Some(l) = layer(b)
            {
                layers.push(l);
            }
        } else if r.skip(w).is_none() {
            break;
        }
    }
    layers
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(mut n: u64, out: &mut Vec<u8>) {
        loop {
            let b = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                out.push(b);
                break;
            }
            out.push(b | 0x80);
        }
    }
    fn field(f: u64, bytes: &[u8], out: &mut Vec<u8>) {
        varint(f << 3 | 2, out);
        varint(bytes.len() as u64, out);
        out.extend_from_slice(bytes);
    }
    fn zz(n: i64) -> u64 {
        ((n << 1) ^ (n >> 63)) as u64
    }

    #[test]
    fn decodes_a_square_with_tags() {
        // One layer "water" with one polygon (0,0)-(10,0)-(10,10) closed, tagged kind=ocean.
        let mut geom = Vec::new();
        for v in [9, zz(0), zz(0), 2 << 3 | 2, zz(10), zz(0), zz(0), zz(10), 7 | 1 << 3] {
            varint(v, &mut geom);
        }
        let mut feat = Vec::new();
        let mut tags = Vec::new();
        varint(0, &mut tags);
        varint(0, &mut tags);
        field(2, &tags, &mut feat);
        varint(3 << 3, &mut feat);
        varint(3, &mut feat);
        field(4, &geom, &mut feat);
        let mut val = Vec::new();
        field(1, b"ocean", &mut val);
        let mut lay = Vec::new();
        field(1, b"water", &mut lay);
        field(2, &feat, &mut lay);
        field(3, b"kind", &mut lay);
        field(4, &val, &mut lay);
        varint(5 << 3, &mut lay);
        varint(4096, &mut lay);
        let mut tile = Vec::new();
        field(3, &lay, &mut tile);
        let layers = decode(&tile);
        assert_eq!(layers.len(), 1);
        assert_eq!((layers[0].name.as_str(), layers[0].extent), ("water", 4096.0));
        let f = &layers[0].features[0];
        assert_eq!(f.geom, Geom::Polygon);
        assert_eq!(layers[0].str(f, "kind"), Some("ocean"));
        let parts: Vec<Vec<(f32, f32)>> = layers[0].parts(f).map(|p| p.to_vec()).collect();
        assert_eq!(parts, vec![vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 0.0)]]);
        // Gzipped tile decodes identically; corrupt or oversized gzipped tiles are refused.
        use gtk::gio::{self, prelude::InputStreamExtManual};
        let mem = gio::MemoryInputStream::from_bytes(&gtk::glib::Bytes::from(&tile));
        let comp = gio::ConverterInputStream::new(&mem, &gio::ZlibCompressor::new(gio::ZlibCompressorFormat::Gzip, 6));
        let mut gz = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(n) = comp.read(&mut buf, gio::Cancellable::NONE) {
            if n == 0 {
                break;
            }
            gz.extend_from_slice(&buf[..n]);
        }
        assert!(gz.starts_with(&[0x1f, 0x8b]));
        assert_eq!(decode(&gz).len(), 1);
        assert!(decode(b"\x1f\x8bnot-gzip").is_empty());
        assert!(gunzip(&gz, 4).is_none());
        // A layer declaring extent=0 must be dropped instead of producing NaN/Inf on draw.
        let mut zero_lay = Vec::new();
        field(1, b"bad", &mut zero_lay);
        varint(5 << 3, &mut zero_lay);
        varint(0, &mut zero_lay);
        let mut zero_tile = Vec::new();
        field(3, &zero_lay, &mut zero_tile);
        assert!(decode(&zero_tile).is_empty());
    }
}
