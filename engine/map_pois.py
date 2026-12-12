"""Help points (hospitals, pharmacies, police…) read from the street-level map files the window draws.

    derived/geo/regions-<id>.mbtiles   OpenStreetMap vector tiles in Protomaps' basemap schema (engine/setup/maps.py makes them)

`lastbook place --nearby` (near() in server.py) asks here for the points of some kinds in a box around a place. They are in
the tiles' `pois` layer: every point at the file's deepest zoom (15), fewer and larger ones (the main hospitals, not the
pharmacies) at each zoom above it. So the search reads the deepest zoom close to the place and one zoom coarser each time
the box doubles beyond FULL_KM, which keeps a step to a few thousand small reads however far it has to look. A box is
measured in km on the ground (wider in degrees of longitude away from the equator) and goes on across the antimeridian.

The tiles are Mapbox Vector Tiles (https://github.com/mapbox/vector-tile-spec, v2), gzip-compressed. The protocol buffer is
decoded by hand, as native/src/mvt.rs does for the window: only the `pois` layer, and of it only `kind`, `name` and the point.
"""
from collections import OrderedDict
import math
import os
import sqlite3
import threading
import zlib
from pathlib import Path

_TILE_CACHE = OrderedDict()
_TILE_CACHE_LOCK = threading.Lock()
_TILE_CACHE_MAX = 16384
_TILE_POOL = None
_TILE_POOL_LOCK = threading.Lock()


def _get_tile_pool():
    global _TILE_POOL
    if _TILE_POOL is None:
        with _TILE_POOL_LOCK:
            if _TILE_POOL is None:
                from concurrent.futures import ThreadPoolExecutor
                _TILE_POOL = ThreadPoolExecutor(max_workers=min(8, os.cpu_count() or 1), thread_name_prefix='lb-pois')
    return _TILE_POOL


def ro_uri(path):
    """As engine/paths.py has it, without importing that module, which fixes the library's folder when first imported."""
    return Path(path).resolve().as_uri() + '?mode=ro'

# What `--nearby` calls a kind (HELP in server.py) -> the `kind` values of the pois layer, where they differ. A kind's value
# is the OpenStreetMap tag value (amenity=hospital, shop=supermarket…). native/src/map.rs `help_kind` marks the same points.
KINDS = {'drinking_water': ('drinking_water', 'water_point'), 'toilet': ('toilets',), 'town_hall': ('townhall',),
         'bicycle_shop': ('bicycle',)}
FULL_KM = 35.0               # km each way read at the deepest zoom; each doubling beyond it reads one zoom coarser
EARTH_KM = 6371.0
MAX_TILE = 64 * 1024 * 1024  # a tile unpacks to well under 1 MB; a damaged one costs an error, not this computer's memory


def tile_kinds(cls):
    return KINDS.get(cls, (cls,))


def _varint(b, p):
    c = b[p]
    if c < 0x80:
        return c, p + 1
    out = c & 0x7f
    p += 1
    shift = 7
    while True:
        c = b[p]
        p += 1
        out |= (c & 0x7f) << shift
        if c < 0x80:
            return out, p
        shift += 7
        if shift > 63:
            raise ValueError('varint too long')


def _fields(b):
    """(field, wire type, value) of a message: an int for a varint, bytes for the rest."""
    p, end = 0, len(b)
    while p < end:
        key, p = _varint(b, p)
        wire = key & 7
        if wire == 0:
            v, p = _varint(b, p)
        else:
            if wire == 2:
                n, p = _varint(b, p)
            elif wire in (1, 5):
                n = 8 if wire == 1 else 4
            else:
                raise ValueError('wire type')
            if p + n > end:
                raise ValueError('cut short')
            v = b[p:p + n]
            p += n
        yield key >> 3, wire, v


def _string(value):
    """A layer value as text, or None when it is a number or a boolean."""
    if value and value[0] == 0x0a:
        n, p = _varint(value, 1)
        if p + n == len(value):
            return value[p:].decode('utf-8', 'replace')
    for f, wire, v in _fields(value):
        if f == 1 and wire == 2:
            return v.decode('utf-8', 'replace')
    return None


def _enc_varint(n):
    if n < 0x80:
        return bytes((n,))
    out = bytearray()
    while n >= 0x80:
        out.append((n & 0x7f) | 0x80)
        n >>= 7
    out.append(n)
    return bytes(out)


def _prep_wanted(wanted):
    raw = {}
    has_long = False
    for s in wanted:
        sb = s.encode('utf-8')
        if len(sb) < 128:
            raw[b'\x0a' + bytes([len(sb)]) + sb] = s
        else:
            has_long = True
    return raw, frozenset(len(k) for k in raw), has_long, tuple(raw.keys())


def _unpack_tile(data):
    if data[:2] == b'\x1f\x8b':
        unpack = zlib.decompressobj(31)
        data = unpack.decompress(data, MAX_TILE)
        if unpack.unconsumed_tail or not unpack.eof:
            raise ValueError('tile too large, or cut short')
    return data


def pois(data, wanted, _wanted_spec=None, _strict=True):
    """The points of a tile's `pois` layer whose kind is in `wanted`: [(kind, name, x, y)], x and y from 0 to 1 across the
    tile. Raises ValueError, IndexError or zlib.error on a tile that is not one (TypeError never: a field of the wrong
    wire type is a ValueError)."""
    data = _unpack_tile(data)
    if _wanted_spec is None:
        wanted_raw, wanted_lens, has_long, wanted_keys = _prep_wanted(wanted)
    else:
        wanted_raw, wanted_lens, has_long, wanted_keys = _wanted_spec
    if not _strict and b'\x0a\x04pois' not in data:
        return []
    out = []
    p, end = 0, len(data)
    while p < end:
        c = data[p]
        if c < 0x80:
            key = c
            p += 1
        else:
            key, p = _varint(data, p)
        wire = key & 7
        if wire == 0:
            c = data[p]
            if c < 0x80:
                p += 1
            else:
                _, p = _varint(data, p)
            continue
        if wire == 2:
            c = data[p]
            if c < 0x80:
                n = c
                p += 1
            else:
                n, p = _varint(data, p)
        elif wire == 1:
            n = 8
        elif wire == 5:
            n = 4
        else:
            raise ValueError('wire type')
        lend = p + n
        if lend > end:
            raise ValueError('cut short')
        if (key >> 3) != 3 or wire != 2:
            p = lend
            continue
        lp = p
        p = lend
        # Fast-skip any non-pois layer (field 1 name is first in MVT; check the first 6 bytes before scanning the slice)
        if not _strict:
            if lp + 6 > lend:
                continue
            if data[lp] == 0x0a:
                if data[lp + 1] != 4 or data[lp + 2:lp + 6] != b'pois':
                    continue
            elif data.find(b'\x0a\x04pois', lp, lend) < 0:
                continue
            if not has_long and not any(data.find(wk, lp, lend) >= 0 for wk in wanted_keys):
                continue
        feat_spans = []
        val_spans = []
        kind_key = name_key = -1
        kidx = vidx = 0
        kind_of = {}
        extent = 4096
        skip_layer = False
        while lp < lend:
            c = data[lp]
            if c < 0x80:
                lkey = c
                lp += 1
            else:
                lkey, lp = _varint(data, lp)
            lf, lwire = lkey >> 3, lkey & 7
            if lf in (1, 2, 3, 4) and lwire != 2:   # name, feature, key and value are all length-delimited
                raise ValueError('wire type')
            if lwire == 0:
                c = data[lp]
                if c < 0x80:
                    lv = c
                    lp += 1
                else:
                    lv, lp = _varint(data, lp)
                if lf == 5:
                    extent = lv or 4096
                continue
            if lwire == 2:
                c = data[lp]
                if c < 0x80:
                    ln = c
                    lp += 1
                else:
                    ln, lp = _varint(data, lp)
            elif lwire == 1:
                ln = 8
            elif lwire == 5:
                ln = 4
            else:
                raise ValueError('wire type')
            vend = lp + ln
            if vend > lend:
                raise ValueError('cut short')
            if lf == 1:
                if ln != 4 or data[lp:vend] != b'pois':   # a layer's name comes first: buildings and roads left unread
                    skip_layer = True
                    break
            elif lf == 2:
                feat_spans.append((lp, vend))
            elif lf == 3:
                if ln == 4:
                    seg = data[lp:vend]
                    if seg == b'kind' and kind_key < 0:
                        kind_key = kidx
                    elif seg == b'name' and name_key < 0:
                        name_key = kidx
                kidx += 1
            elif lf == 4:
                val_spans.append((lp, vend))
                if ln in wanted_lens and data[lp] == 0x0a:
                    matched = wanted_raw.get(data[lp:vend])
                    if matched is not None:
                        kind_of[vidx] = matched
                elif has_long and ln > 129 and data[lp] == 0x0a:
                    text = _string(data[lp:vend])
                    if text in wanted:
                        kind_of[vidx] = text
                vidx += 1
            lp = vend
        if skip_layer or not feat_spans or kind_key < 0 or not kind_of:
            continue
        inv_extent = 1.0 / extent
        n_vals = len(val_spans)
        # Every matching feature's packed tags MUST contain varint(kind_key) + varint(vidx) contiguously.
        # C memmem rejects ~98% of non-matching POIs (restaurants, shops, hotels) without parsing the feature.
        kk_bytes = _enc_varint(kind_key)
        need_pairs = tuple(kk_bytes + _enc_varint(vi) for vi in kind_of)
        single_pair = need_pairs[0] if len(need_pairs) == 1 else None
        for fp, fend in feat_spans:
            if single_pair is not None:
                if data.find(single_pair, fp, fend) < 0:
                    continue
            elif not any(data.find(np, fp, fend) >= 0 for np in need_pairs):
                continue
            tag_start = tag_end = geom_start = geom_end = shape = 0
            while fp < fend:
                c = data[fp]
                if c < 0x80:
                    fkey = c
                    fp += 1
                else:
                    fkey, fp = _varint(data, fp)
                ff, fwire = fkey >> 3, fkey & 7
                if fwire == 0:
                    c = data[fp]
                    if c < 0x80:
                        fv = c
                        fp += 1
                    else:
                        fv, fp = _varint(data, fp)
                    if ff == 3:
                        shape = fv
                    continue
                if fwire == 2:
                    c = data[fp]
                    if c < 0x80:
                        fn = c
                        fp += 1
                    else:
                        fn, fp = _varint(data, fp)
                elif fwire == 1:
                    fn = 8
                elif fwire == 5:
                    fn = 4
                else:
                    raise ValueError('wire type')
                fvend = fp + fn
                if fvend > fend:
                    raise ValueError('cut short')
                if ff == 2 and fwire == 2:
                    tag_start, tag_end = fp, fvend
                elif ff == 4 and fwire == 2:
                    geom_start, geom_end = fp, fvend
                fp = fvend
            if shape != 1 or tag_start == tag_end or geom_start == geom_end:
                continue
            tp = tag_start
            kind = None
            name_idx = -1
            while tp < tag_end:
                c = data[tp]
                if c < 0x80:
                    tk = c
                    tp += 1
                else:
                    tk, tp = _varint(data, tp)
                if tp >= tag_end:
                    break
                c = data[tp]
                if c < 0x80:
                    tv = c
                    tp += 1
                else:
                    tv, tp = _varint(data, tp)
                if tk == kind_key:
                    kind = kind_of.get(tv)
                elif tk == name_key:
                    name_idx = tv
            if kind is None:
                continue
            gp = geom_start
            cmd, gp = _varint(data, gp)
            if cmd != 9 or gp >= geom_end:   # 9: one MoveTo, the point
                continue
            gx, gp = _varint(data, gp)
            if gp >= geom_end:
                continue
            gy, gp = _varint(data, gp)
            x = ((gx >> 1) ^ -(gx & 1)) * inv_extent
            y = ((gy >> 1) ^ -(gy & 1)) * inv_extent
            if not (0.0 <= x < 1.0 and 0.0 <= y < 1.0):   # in the tile's margin: the neighbouring tile has it too
                continue
            if 0 <= name_idx < n_vals:
                vs, ve = val_spans[name_idx]
                name = _string(data[vs:ve]) or ''
            else:
                name = ''
            out.append((kind, name, x, y))
    return out


def _tile_xy(lat, lon, zoom):
    n = 1 << zoom
    lat = max(-85.0511, min(85.0511, lat))
    x = (lon + 180) / 360 * n
    y = (1 - math.asinh(math.tan(math.radians(lat))) / math.pi) / 2 * n
    return max(0, min(n - 1, int(x))), max(0, min(n - 1, int(y)))


def _lon(x, zoom):
    return x / (1 << zoom) * 360 - 180


def _lat(y, zoom):
    return math.degrees(math.atan(math.sinh(math.pi * (1 - 2 * y / (1 << zoom)))))


def _parse_bounds(text):
    if not text:
        return None
    try:
        w, s, e, n = (float(x) for x in text.split(','))
        return (w, s, e, n)
    except (ValueError, TypeError):
        return None


def _col_ranges(xs):
    """Contiguous (lo, hi) spans of sorted unique tile column indices (1 span normally, 2 across the antimeridian)."""
    if not xs:
        return []
    out = []
    lo = hi = xs[0]
    for x in xs[1:]:
        if x == hi + 1:
            hi = x
        else:
            out.append((lo, hi))
            lo = hi = x
    out.append((lo, hi))
    return out


class Regions:
    """The street-level map files of a library's derived/geo folder, open for one lookup. Close it when done."""

    def __init__(self, geo, kinds=()):
        self.wanted = frozenset(k for cls in kinds for k in tile_kinds(cls))
        self._wanted_spec = _prep_wanted(self.wanted) if self.wanted else ({}, frozenset(), False, ())
        self.files = []    # (connection, minzoom, maxzoom, ident, bounds)
        self.tiles = {}    # (zoom, x, y) -> [(kind, name, lon, lat)], or None where no file has the tile
        geo = Path(geo)
        for path in sorted(geo.glob('regions-*.mbtiles')) if geo.is_dir() else []:
            db = None
            try:
                st = path.stat()
                ident = (str(path.resolve()), st.st_mtime_ns, st.st_size, st.st_ino)
                db = sqlite3.connect(ro_uri(path), uri=True)
                db.execute('PRAGMA mmap_size = 67108864')
                meta = dict(db.execute("SELECT name, value FROM metadata WHERE name IN ('minzoom', 'maxzoom', 'bounds')"))
                self.files.append((db, int(meta.get('minzoom', 9)), int(meta.get('maxzoom', 15)), ident, _parse_bounds(meta.get('bounds'))))
            except (sqlite3.Error, ValueError, OSError):   # not a map file: the window draws nothing from it either
                if db is not None:
                    db.close()
        self._files_sig = tuple(f[3] for f in self.files)

    def close(self):
        for db, *_ in self.files:
            db.close()
        self.files = []

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    def covers(self, lat, lon):
        """Whether a street-level map of this point is installed."""
        for db, low, high, _, bounds in self.files:
            if bounds is not None and not (bounds[1] - 0.5 <= lat <= bounds[3] + 0.5 and bounds[0] - 0.5 <= lon <= bounds[2] + 0.5):
                # Quick bounds reject (with generous margin for antimeridian / tile rounding); still falls through near edges
                if bounds[0] <= bounds[2]:
                    continue
            x, y = _tile_xy(lat, lon, high)
            try:
                row = db.execute('SELECT 1 FROM tiles WHERE zoom_level=? AND tile_column=? AND tile_row=?',
                                 (high, x, (1 << high) - 1 - y)).fetchone()
            except sqlite3.Error:
                continue
            if row is not None:
                return True
        return False

    def _decode_one(self, zoom, x, y, blob):
        try:
            found = pois(blob, self.wanted, self._wanted_spec, _strict=False)
        except (ValueError, IndexError, TypeError, zlib.error):
            return []
        if not found:
            return []
        return [(kind, name, round(_lon(x + px, zoom), 6), round(_lat(y + py, zoom), 6)) for kind, name, px, py in found]

    def _load_coords(self, zoom, coords):
        """Fetch and decode all (x, y) tiles in `coords` not yet in self.tiles, using the tile LRU cache and batched SQLite range scans."""
        sig = self._files_sig
        wanted = self.wanted
        miss = []
        with _TILE_CACHE_LOCK:
            for xy in coords:
                ck = (sig, wanted, zoom, xy[0], xy[1])
                if ck in _TILE_CACHE:
                    _TILE_CACHE.move_to_end(ck)
                    self.tiles[(zoom, xy[0], xy[1])] = _TILE_CACHE[ck]
                else:
                    miss.append(xy)
        if not miss:
            return
        need_set = set(miss)
        xs = sorted({x for x, _ in miss})
        ys = [y for _, y in miss]
        y_min, y_max = min(ys), max(ys)
        n_tiles = 1 << zoom
        tms_lo, tms_hi = n_tiles - 1 - y_max, n_tiles - 1 - y_min
        col_spans = _col_ranges(xs)
        lat_south, lat_north = _lat(y_max + 1, zoom), _lat(y_min, zoom)
        blobs = {}   # (x, y) -> raw blob (first matching file wins)
        for db, low, high, _, bounds in self.files:
            if not (low <= zoom <= high) or not need_set:
                continue
            if bounds is not None and bounds[0] <= bounds[2]:
                if lat_north < bounds[1] or lat_south > bounds[3]:
                    continue
                if not any(_lon(c1 + 1, zoom) >= bounds[0] and _lon(c0, zoom) <= bounds[2] for c0, c1 in col_spans):
                    continue
            for c0, c1 in col_spans:
                try:
                    cur = db.execute(
                        'SELECT tile_column, tile_row, tile_data FROM tiles '
                        'WHERE zoom_level=? AND tile_column BETWEEN ? AND ? AND tile_row BETWEEN ? AND ?',
                        (zoom, c0, c1, tms_lo, tms_hi))
                    for col, tms_row, blob in cur:
                        xy = (col, n_tiles - 1 - tms_row)
                        if xy in need_set and blob:
                            blobs[xy] = blob
                            need_set.remove(xy)
                except sqlite3.Error:
                    continue
        decoded = {}
        if len(blobs) >= 64:
            items = list(blobs.items())
            pool = _get_tile_pool()
            nw = min(8, os.cpu_count() or 1)
            step = (len(items) + nw - 1) // nw

            def unpack_chunk(chunk):
                kept = []
                for xy, blob in chunk:
                    try:
                        raw = _unpack_tile(blob)
                    except (ValueError, zlib.error):
                        continue
                    if b'\x0a\x04pois' in raw:
                        kept.append((xy, raw))
                return kept

            futs = [pool.submit(unpack_chunk, items[i:i + step]) for i in range(0, len(items), step)]
            for xy in blobs:
                decoded[xy] = []
            for f in futs:
                for xy, raw in f.result():
                    pts = self._decode_one(zoom, xy[0], xy[1], raw)
                    if pts:
                        decoded[xy] = pts
        else:
            for xy, blob in blobs.items():
                decoded[xy] = self._decode_one(zoom, xy[0], xy[1], blob)
        with _TILE_CACHE_LOCK:
            for xy in miss:
                val = decoded.get(xy)   # None if no file had the tile
                self.tiles[(zoom, xy[0], xy[1])] = val
                ck = (sig, wanted, zoom, xy[0], xy[1])
                _TILE_CACHE[ck] = val
                _TILE_CACHE.move_to_end(ck)
            while len(_TILE_CACHE) > _TILE_CACHE_MAX:
                _TILE_CACHE.popitem(last=False)

    def box(self, lat, lon, cls, km, inner=0.0):
        """The points of one kind in the box reaching `km` north, south, east and west of the place, which holds every
        point within km of it, leaving out the box of `inner` km that an earlier, smaller call read: [(cls, name, lon,
        lat)]. Out to FULL_KM that is every such point on the map; farther out, the ones the map shows from a lower zoom."""
        kinds = tile_kinds(cls)
        if not self.files or not set(kinds) <= self.wanted:
            return []
        deepest = max(f[2] for f in self.files)
        zoom = max(min(f[1] for f in self.files), deepest - max(0, math.ceil(math.log2(km / FULL_KM) - 1e-9)))
        n = 1 << zoom
        dlat, dlon = _span(lat, km)
        ilat, ilon = _span(lat, inner) if inner else (-1.0, -1.0)
        if dlon >= 180:
            columns = range(n)
        else:
            x0, x1 = math.floor((lon - dlon + 180) / 360 * n), math.floor((lon + dlon + 180) / 360 * n)
            columns = range(n) if x1 - x0 + 1 >= n else [x % n for x in range(x0, x1 + 1)]   # past +-180: the other side
        (_, y0), (_, y1) = _tile_xy(lat + dlat, lon, zoom), _tile_xy(lat - dlat, lon, zoom)
        # Precompute y-band latitude edges once and separate active ring tiles from inner skipped tiles
        tile_w = 360.0 / n
        y_inside = [inner > 0.0 and lat - ilat <= _lat(y + 1, zoom) and _lat(y, zoom) <= lat + ilat for y in range(y0, y1 + 1)]
        ring_tiles = []
        missing = []
        tiles = self.tiles
        for x in columns:
            west = _wrap(_lon(x, zoom) - lon)
            x_in = inner > 0.0 and -ilon <= west and west + tile_w <= ilon
            for idx, y in enumerate(range(y0, y1 + 1)):
                if x_in and y_inside[idx]:
                    continue   # wholly inside what the earlier call read
                k = (zoom, x, y)
                ring_tiles.append(k)
                if k not in tiles:
                    missing.append((x, y))
        if missing:
            self._load_coords(zoom, missing)
        out = []
        kind_set = set(kinds)
        for k in ring_tiles:
            pts = tiles.get(k)
            if not pts:
                continue
            for kind, name, px, py in pts:
                if kind in kind_set:
                    dx, dy = abs(_wrap(px - lon)), abs(py - lat)
                    if dx <= dlon and dy <= dlat and not (dx <= ilon and dy <= ilat):
                        out.append((cls, name, px, py))
        return out


def _wrap(d):
    """A difference of longitudes, -180..180: the short way round."""
    return (d + 180) % 360 - 180


def _span(lat, km):
    """(degrees of latitude, degrees of longitude) that a circle of km around a point at lat reaches north and east."""
    a = km / EARTH_KM
    s = math.sin(a) / max(math.cos(math.radians(lat)), 1e-9)
    return math.degrees(a), 180.0 if a >= math.pi / 2 or s >= 1 else math.degrees(math.asin(s))
