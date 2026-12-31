"""Encyclopedia articles (ZIM files in library-data/collections) as citable passages for search.

Each ZIM file carries its own full-text index (Xapian, every word must match) and a title index, which find candidate
articles in milliseconds. They match words, not meaning ("bleeding from the leg" finds a museum), so with Recall running the
candidates are ranked by meaning: first each article's opening, then a few keyword-picked passages of the best two, and weak
ones are dropped. Each embedding costs graphics-card time (about 15 passages a second on an M1 Max), so a question embeds at
most about 26 short texts. Without Recall only articles whose title is mostly the question's own words are kept (matched
as whole, stemmed words by SQLite FTS5, not as letters inside other words), with their best-matching passage.

No vectors are kept on disk: the encyclopedias hold hundreds of thousands of articles, and only the few a question reaches are
ever embedded. Parsed articles and their vectors are cached in memory.
"""
import itertools, os, random, re, sqlite3, threading, urllib.parse
from collections import OrderedDict
from html.parser import HTMLParser

import retrieval
from engine.library import follow

_np_mod = None


def _np():
    global _np_mod
    if _np_mod is None:
        import numpy as np
        _np_mod = np
    return _np_mod


_WS_RE = re.compile(r'\s+')
_HSPACE_RE = re.compile(r'[ \t]+')
_MULTI_NL_RE = re.compile(r'\n{2,}')
_SENTENCE_END_RE = re.compile(r'[.!?](?=\s|$)|[\u3002\uff01\uff1f]')
_EDITION_RE = re.compile(r'_(\d{4}-\d\d)\.zim$')
_TITLE_SEP_RE = re.compile(r'[_/]+')
_WORD_RE = re.compile(r'\w+')
_MARK_RE = re.compile('\x01(.*?)\x02')

ARTICLE_PREFIX = 'zim:'      # doc ids: zim:<file name>/<article path>
PER_ZIM = 6                  # full-text candidates per encyclopedia for all the question's words
CANDIDATES = 20              # articles whose opening is ranked by meaning
LEAD = 500                   # characters of an article's opening used to rank it
DEEP, PASSAGES = 2, 3        # best articles, and keyword-picked passages of each, ranked by meaning too
CACHE = 1                    # bump when LEAD or the passage chunking changes: cached openings and vectors start over
FLOOR = 0.73                 # measured with tools/eval: off-topic articles score 0.55-0.71, useful ones 0.74-0.85
DEEP_FLOOR = 0.65            # below this lead cosine no article cleared FLOOR after deep passage checks (lowest measured: 0.677)
SKIP_CLASSES = re.compile(r'\b(reference|references|reflist|mw-references-wrap|navbox|infobox|hatnote|navigation-not-searchable|'
                          r'zim-footer|template-databox|metadata|mw-editsection|thumb|toc|sidebar|ambox|noprint)\b')
SKIP_TAGS = {'style', 'script', 'table', 'figure', 'sup', 'noscript', 'math', 'svg'}
VOID = {'area', 'base', 'br', 'col', 'embed', 'hr', 'img', 'input', 'link', 'meta', 'source', 'track', 'wbr'}
BLOCK = {'p', 'li', 'dd', 'dt', 'div', 'blockquote', 'pre', 'ul', 'ol', 'dl', 'section'}
TITLE_SHARE = 0.5            # words only: at least this share of a title's words must be the question's (see _by_words)
TITLE_STOP = frozenset('a an and as at by for from in into of on or the to with'.split())
END_SECTIONS = re.compile(r'^(references|external links|see also|further reading|notes|sources|bibliography|citations|footnotes)$', re.I)


def match_expr(groups):
    """An FTS5 query for groups of words: each group's words OR-ed, the groups AND-ed, every word quoted."""
    def q(t):
        return '"' + t.replace('"', '""') + '"'
    return ' AND '.join('(' + ' OR '.join(q(t) for t in g) + ')' for g in groups)


class _StopParse(Exception):
    """Internal abort once _Text has all the text it needs."""


class _Text(HTMLParser):
    """The readable text of a MediaWiki article, as (heading, text) sections; references, tables and navigation left out."""

    def __init__(self, lead_only=False):
        super().__init__(convert_charrefs=True)
        self.lead_only = lead_only  # stop at the first heading: the opening is all that ranking needs
        self.sections, self.heading, self.buf = [], '', []
        self.trails, self.trail, self.level = [], [], 0   # beside self.sections: each one's headings from the top down
        self.inside = False         # within #mw-content-text
        self.skip = None            # (tag, depth) of an element being left out
        self.head = None            # collecting a heading's text
        self.done = False
        self._lead_chars = 0        # normalized opening characters collected (lead_only stops once first passage is full)

    def feed(self, data):
        if self.done:
            return
        try:
            super().feed(data)
        except _StopParse:
            pass

    def close(self):
        if not self.done:
            super().close()

    def handle_starttag(self, tag, attrs):
        if self.done:
            return
        if self.skip:
            if tag == self.skip[0] and tag not in VOID:
                self.skip[1] += 1
            return
        if not self.inside:
            idv = None
            for k, v in attrs:
                if k == 'id':
                    idv = v
            self.inside = idv == 'mw-content-text'
            return
        if tag in SKIP_TAGS:
            if tag not in VOID:
                self.skip = [tag, 1]
            return
        if attrs:
            cls = None
            for k, v in attrs:
                if k == 'class':
                    cls = v
            if cls and SKIP_CLASSES.search(cls):
                if tag not in VOID:
                    self.skip = [tag, 1]
                return
        if tag in ('h2', 'h3', 'h4'):
            self._flush()
            if self.lead_only and self.sections:
                self.done = True
                raise _StopParse
            self.head, self.level = [], int(tag[1])
        elif tag in BLOCK or tag == 'br':
            self.buf.append('\n')

    def handle_endtag(self, tag):
        if self.done or not self.inside:
            return
        if self.skip:
            if tag == self.skip[0]:
                self.skip[1] -= 1
                if not self.skip[1]:
                    self.skip = None
            return
        if tag in ('h2', 'h3', 'h4') and self.head is not None:
            self.heading = _WS_RE.sub(' ', ''.join(self.head)).strip()
            self.head = None
            self.trail = [(n, h) for n, h in self.trail if n < self.level] + [(self.level, self.heading)]
            if END_SECTIONS.match(self.heading):
                self.done = True
                raise _StopParse
        elif tag in BLOCK:
            self.buf.append('\n')
            if self.lead_only and self._lead_chars >= retrieval.CHUNK + 128:
                self._flush()
                self.done = True
                raise _StopParse

    def handle_data(self, data):
        if self.done or not self.inside or self.skip:
            return
        if self.head is not None:
            self.head.append(data)
        else:
            self.buf.append(data)
            if self.lead_only:
                self._lead_chars += len(_WS_RE.sub(' ', data).strip())
                if self._lead_chars >= retrieval.CHUNK + 512:
                    self._flush()
                    self.done = True
                    raise _StopParse

    def _flush(self):
        if not self.buf:
            return
        text = '\n'.join(_HSPACE_RE.sub(' ', line).strip() for line in ''.join(self.buf).split('\n'))
        text = _MULTI_NL_RE.sub('\n', text).strip()
        if text:
            self.sections.append((self.heading, text))
            self.trails.append(tuple(h for _, h in self.trail))
        self.buf = []

    def result(self):
        if not self.done:
            self._flush()
        return self.sections


def opening(text, most=320):
    """The first sentences of `text` that fit in `most` characters (written without a space after them in Chinese and
    Japanese); the first one cut at a word when even it does not fit."""
    text = ' '.join(text.split())
    if len(text) <= most:
        return text
    ends = [m.end() for m in _SENTENCE_END_RE.finditer(text[:most + 1])]
    return text[:ends[-1]] if ends else text[:most].rsplit(' ', 1)[0] + '\u2026'


def zim_names(lib):
    """The encyclopedia files library-data folder `lib` really holds. Its folder decides, so one rule covers every size of pack."""
    try:
        return sorted(p.name for p in (lib / 'collections').glob('*.zim'))
    except OSError:
        return []


class Encyclopedias:
    def __init__(self, lib, catalog_fn, open_archive, index):
        self.lib, self.catalog_fn, self.index = lib, catalog_fn, index
        self.archive = open_archive   # engine.library.open_zim: the open-archive cache, shared with the reader
        self._articles = OrderedDict()
        self._leads = OrderedDict()
        self._vecs = OrderedDict()
        self._qleads = OrderedDict()
        self._lock = threading.Lock()
        self._disk = None             # what earlier searches worked out, kept between runs: see _cache()
        self._files_cache = None      # (cat_mtime, col_mtime_ns, files_dict)
        self._searchers = {}          # name -> (arc, Searcher or None, SuggestionSearcher or None)
        self._mem_fts = threading.local()

    def _cache(self):
        """derived/index/encyclopedia-cache.sqlite: the opening of each article a search has looked at, and the vectors
        Recall gave for article text. A question about a topic seen before then costs no parsing and no embedding.
        Keyed by the encyclopedia's file name (it carries the edition) and, for vectors, the embedding model."""
        if self._disk is None:
            retrieval.IDX.mkdir(parents=True, exist_ok=True)
            path = retrieval.IDX / 'encyclopedia-cache.sqlite'
            db = None
            try:
                db = sqlite3.connect(path, check_same_thread=False)
                db.execute('PRAGMA journal_mode=WAL')
                db.execute('PRAGMA synchronous=NORMAL')
                db.execute('PRAGMA mmap_size=67108864')
                db.execute('SELECT count(*) FROM sqlite_master')
            except sqlite3.DatabaseError:       # a damaged cache is only a cache: set aside, made again
                if db is not None:
                    db.close()
                for suffix in ('-wal', '-shm'):
                    path.with_name(path.name + suffix).unlink(missing_ok=True)
                if path.exists():
                    os.replace(path, path.with_name(path.name + '.damaged'))
                db = sqlite3.connect(path, check_same_thread=False)
                db.execute('PRAGMA journal_mode=WAL')
                db.execute('PRAGMA synchronous=NORMAL')
                db.execute('PRAGMA mmap_size=67108864')
            db.executescript(f'''CREATE TABLE IF NOT EXISTS lead{CACHE}(zim TEXT, path TEXT, real TEXT, title TEXT, text TEXT, PRIMARY KEY(zim, path));
                CREATE TABLE IF NOT EXISTS vec{CACHE}(src TEXT, zim TEXT, path TEXT, part TEXT, v BLOB, PRIMARY KEY(src, zim, path, part));''')
            self._disk = db
        return self._disk

    def _leads_batch(self, pairs, dirty):
        """Resolve a batch of (name, path) leads from memory, one SQLite query, or ZIM parsing (batch-inserted). None is
        an article without text; one that could not be read is missing."""
        resolved = {}
        db_miss = []
        with self._lock:
            for k in pairs:
                if k in self._leads:
                    self._leads.move_to_end(k)
                    resolved[k] = self._leads[k]
                else:
                    db_miss.append(k)
            if db_miss:
                uniq = list(dict.fromkeys(db_miss))
                db = self._cache()
                for off in range(0, len(uniq), 200):
                    chunk = uniq[off:off + 200]
                    cond = ' OR '.join(['(zim=? AND path=?)'] * len(chunk))
                    params = [x for pair in chunk for x in pair]
                    for z, p, real, title, text in db.execute(f'SELECT zim, path, real, title, text FROM lead{CACHE} WHERE {cond}', params):
                        val = (real, title, text) if text else None
                        self._leads[(z, p)] = val
                        resolved[(z, p)] = val
                while len(self._leads) > 4096:
                    self._leads.popitem(last=False)
        parse_miss = list(dict.fromkeys(k for k in db_miss if k not in resolved))
        if parse_miss:
            rows_to_insert = []
            for name, path in parse_miss:
                try:
                    a = self._read_article(name, path, lead_only=True)
                except Exception:   # could not be read this time: left out of the answer, and of the cache
                    continue
                row = (a['path'], a['title'], a['passages'][0][1][:LEAD]) if a and a['passages'] else (path, '', '')
                val = row if row[2] else None
                resolved[(name, path)] = val
                rows_to_insert.append((name, path, *row))
            with self._lock:
                self._cache().executemany(f'INSERT OR REPLACE INTO lead{CACHE} VALUES (?,?,?,?,?)', rows_to_insert)
                dirty[0] = True
                for name, path, real, title, text in rows_to_insert:
                    self._leads[(name, path)] = (real, title, text) if text else None
                while len(self._leads) > 4096:
                    self._leads.popitem(last=False)
        return resolved

    def _lead(self, name, path, commit=True, dirty=None):
        """(real path, title, opening text) of an article, from the cache or by reading it; None if it has no text."""
        local_dirty = [False] if dirty is None else dirty
        val = self._leads_batch([(name, path)], local_dirty).get((name, path))
        if commit and local_dirty[0]:
            with self._lock:
                self._cache().commit()
            local_dirty[0] = False
        return val

    # ---------------------------------------------------------------- files --
    def files(self):
        """{file name: catalog record} for each encyclopedia that is in the catalog and on disk."""
        cat = self.catalog_fn()
        col_dir = self.lib / 'collections'
        try:
            col_m = col_dir.stat().st_mtime_ns
        except OSError:
            col_m = None
        cat_key = (id(cat['by_id']), cat.get('mtime'), col_m)
        cached = self._files_cache
        if cached is not None and cached[0] == cat_key:
            return cached[1]
        out = {}
        for r in cat['by_id'].values():
            if r['kind'] == 'zim' and r.get('path', '').startswith('collections/'):
                name = r['path'].split('/', 1)[1]
                if (self.lib / r['path']).is_file():
                    out[name] = r
        self._files_cache = (cat_key, out)
        return out

    # ---------------------------------------------------------------- shelf --
    def installed(self):
        """The window's Encyclopedias screen: [{'file', 'title', 'description', 'articles', 'main'}], one for each ZIM
        file in collections/. The folder decides, as it does for the /zim/ addresses the window opens, whether or not
        the catalog lists the file. `main` is the front page as a wiki path (see wiki_path), or None."""
        out = []
        for name in zim_names(self.lib):
            try:
                arc = self.archive(name)
            except Exception:  # one damaged file must not hide the others, nor be hidden: its page says it can't be opened
                out.append({'file': name, 'title': name.removesuffix('.zim'), 'description': 'This file is damaged and cannot be opened.',
                            'articles': 0, 'main': name + '/'})
                continue
            meta = lambda k: arc.get_metadata(k).decode('utf-8', 'replace') if k in arc.metadata_keys else ''
            main = self.wiki_path(name, follow(arc.main_entry).path) if arc.has_main_entry else None
            out.append({'file': name, 'title': meta('Title') or name.removesuffix('.zim'), 'description': meta('Description'),
                        'articles': arc.article_count, 'main': main})
        return out

    def unreadable(self):
        """The encyclopedia files that cannot be opened, which no search looks in."""
        out = []
        for name in self.files():
            try:
                self.archive(name)
            except Exception:
                out.append(name)
        return out

    def random(self, name=None, tries=10):
        """A random article of encyclopedia `name` (any installed one when None): {'file', 'title', 'wiki', 'snippet'},
        or None. A random entry can be a redirect, a page with no text of its own (Appropedia's translations are
        mostly empty shells) or no article at all, so a few are drawn until one has an opening to show."""
        if name is None:
            names = zim_names(self.lib)
        elif os.path.basename(name) == name and name.endswith('.zim') and (self.lib / 'collections' / name).is_file():
            names = [name]
        else:
            return None
        for _ in range(tries if names else 0):
            pick = random.choice(names)
            try:
                entry = follow(self.archive(pick).get_random_entry())
            except Exception:
                continue
            a = self.article(pick, entry.path, lead_only=True)
            if a and a['sections']:
                return {'file': pick, 'title': a['title'], 'wiki': self.wiki_path(pick, a['path']), 'snippet': opening(a['sections'][0][1])}
        return None

    @staticmethod
    def wiki_path(name, path):
        """An article's address under /zim/, as the window's wiki screen takes it (and as record() gives it)."""
        return urllib.parse.quote(name) + '/' + urllib.parse.quote(path, safe='/')

    # ------------------------------------------------------------- articles --
    @staticmethod
    def doc_id(name, path):
        return f'{ARTICLE_PREFIX}{name}/{path}'

    @staticmethod
    def split_id(doc_id):
        if not doc_id.startswith(ARTICLE_PREFIX) or '/' not in doc_id:
            return None
        return tuple(doc_id[len(ARTICLE_PREFIX):].split('/', 1))

    def _build_record(self, doc_id, name, path, zr, art):
        ed = _EDITION_RE.search(name)
        return {'id': doc_id, 'kind': 'article', 'title': art['title'], 'publisher': zr.get('publisher'),
                'collection': zr.get('collection'), 'category': 'encyclopedias', 'encyclopedia': zr.get('title'),
                'path': 'zim/' + self.wiki_path(name, path),
                'edition': ed.group(1) if ed else None,
                'notes': 'Community-written encyclopedia article: check safety-critical steps against a manual.'}

    def record(self, doc_id):
        """A catalog-shaped record for an article, or None. Its publisher and collection are the encyclopedia's."""
        parts = self.split_id(doc_id)
        if not parts:
            return None
        name, path = parts
        zr = self.files().get(name)
        art = zr and self.article(name, path)
        if not art:
            return None
        return self._build_record(doc_id, name, path, zr, art)

    def article(self, name, path, lead_only=False):
        """{'title', 'path', 'sections': [(heading, text)], 'passages': [(heading, text)]} for an article (redirects followed), or None.
        lead_only: just the opening, unless the whole article is cached already."""
        try:
            return self._read_article(name, path, lead_only)
        except Exception:  # a missing or damaged entry costs this article only
            return None

    def _read_article(self, name, path, lead_only=False):
        """article(), raising when the entry cannot be read."""
        key = (name, path)
        with self._lock:
            for k in ((key, (key, 'lead')) if lead_only else (key,)):
                if k in self._articles:
                    self._articles.move_to_end(k)
                    return self._articles[k]
        entry = follow(self.archive(name).get_entry_by_path(path))
        item = entry.get_item()
        if 'html' not in item.mimetype:
            return None
        parser = _Text(lead_only)
        parser.feed(bytes(item.content).decode('utf-8', 'replace'))
        parser.close()
        sections = parser.result()
        passages = [(h, c) for h, text in sections for c in retrieval.chunks_of(text)]
        art = {'title': entry.title, 'path': entry.path, 'sections': sections, 'trails': parser.trails, 'passages': passages}
        with self._lock:
            self._articles[(key, 'lead') if lead_only else key] = art
            if len(self._articles) > 512:
                self._articles.popitem(last=False)
        return art

    def _zim_searchers(self, name, arc):
        """Cached (Searcher, SuggestionSearcher) for an open ZIM archive, rebuilt only if the archive object changed."""
        from libzim.search import Searcher
        from libzim.suggestion import SuggestionSearcher
        with self._lock:
            entry = self._searchers.get(name)
            if entry is not None and entry[0] is arc:
                return entry[1], entry[2]
        ft = None
        if arc.has_fulltext_index:
            try:
                ft = Searcher(arc)
            except Exception:
                ft = None
        sg = None
        if arc.has_title_index:
            try:
                sg = SuggestionSearcher(arc)
            except Exception:
                sg = None
        with self._lock:
            self._searchers[name] = (arc, ft, sg)
        return ft, sg

    # --------------------------------------------------------------- search --
    def _iter_candidates(self, words, groups):
        """Yield (name, path) candidates lazily in priority order so callers that only need CANDIDATES stop early."""
        from libzim.search import Query
        seen, arcs = set(), []
        for name in self.files():
            try:
                arc = self.archive(name)
                ft_s, sg_s = self._zim_searchers(name, arc)
                arcs.append((name, ft_s, sg_s))
            except Exception:  # one damaged file must not cost the answers from the others
                pass

        def ft(searcher, ws, n):
            try:
                return [r.path for r in searcher.search(Query().set_query(' '.join(ws))).get_results(0, n)]
            except Exception:
                return ()

        for name, ft_s, _ in arcs:
            if ft_s is not None:
                for path in ft(ft_s, words, PER_ZIM):
                    if (name, path) not in seen:
                        seen.add((name, path))
                        yield (name, path)
        sws = list(dict.fromkeys(w for g in groups for w in g if len(w) > 3))
        for name, _, sg_s in arcs:
            if sg_s is not None:
                for w in sws:
                    try:
                        paths = sg_s.suggest(w).get_results(0, 2)
                    except Exception:
                        continue
                    for path in paths:
                        if (name, path) not in seen:
                            seen.add((name, path))
                            yield (name, path)
        if len(words) > 2:
            for name, ft_s, _ in arcs:
                if ft_s is not None:
                    for i in range(len(words)):
                        for path in ft(ft_s, words[:i] + words[i + 1:], 2):
                            if (name, path) not in seen:
                                seen.add((name, path))
                                yield (name, path)

    def candidates(self, words, groups):
        """(name, path) of articles the encyclopedias' own indexes find, most specific first and every encyclopedia in
        turn: articles with every word, titles naming an idea (or one of its everyday synonyms), then articles with all
        words but one."""
        return list(self._iter_candidates(words, groups))

    def prepare_leads(self, words, groups):
        """Collect up to CANDIDATES unique article openings (no Recall call), batch-reading and batch-committing SQLite."""
        if not words:
            return []
        files = self.files()
        files_key = (self._files_cache[0] if self._files_cache is not None else None, tuple(sorted(files)))
        qkey = (files_key, tuple(words), tuple(tuple(g) for g in groups))
        with self._lock:
            cached = self._qleads.get(qkey)
            if cached is not None:
                self._qleads.move_to_end(qkey)
                return list(cached)
        leads, seen, dirty, whole = [], set(), [False], True
        it = iter(self._iter_candidates(words, groups))
        try:
            while len(leads) < CANDIDATES:
                batch = list(itertools.islice(it, CANDIDATES - len(leads)))
                if not batch:
                    break
                resolved = self._leads_batch(batch, dirty)
                whole = whole and all(pair in resolved for pair in batch)
                for name, path in batch:
                    lead = resolved.get((name, path))
                    if lead and (name, lead[0]) not in seen:   # two candidates can redirect to one article
                        seen.add((name, lead[0]))
                        leads.append((name, lead))
                        if len(leads) >= CANDIDATES:
                            break
        finally:
            if dirty[0]:
                with self._lock:
                    self._cache().commit()
        if not whole:
            return leads
        with self._lock:
            self._qleads[qkey] = tuple(leads)
            if len(self._qleads) > 64:
                self._qleads.popitem(last=False)
        return leads

    def _embed(self, keys_texts):
        """Vectors for (key, title, text) triples, reusing cached ones. None if Recall cannot answer now."""
        np = _np()
        if not keys_texts:
            return np.zeros((0, 0))
        src = self.index.source
        found = {}
        with self._lock:
            miss = []
            for k, t, x in keys_texts:
                vec = self._vecs.get((src, k))
                if vec is not None:
                    self._vecs.move_to_end((src, k))
                    found[k] = vec
                else:
                    miss.append((k, t, x))
            if miss:
                uniq = list(dict.fromkeys(k for k, _, _ in miss))
                # Batch cache lookup in a single query using PRIMARY KEY(src, zim, path, part)
                db = self._cache()
                for off in range(0, len(uniq), 200):
                    chunk = uniq[off:off + 200]
                    cond = ' OR '.join(['(zim=? AND path=? AND part=?)'] * len(chunk))
                    params = [src]
                    for z, p, part in chunk:
                        params.extend((z, p, str(part)))
                    by_str = {(z, p, str(part)): (z, p, part) for z, p, part in chunk}
                    for z, p, part_s, blob in db.execute(f'SELECT zim, path, part, v FROM vec{CACHE} WHERE src=? AND ({cond})', params):
                        orig_k = by_str.get((z, p, part_s))
                        if orig_k is not None:
                            vec = np.frombuffer(blob, dtype=np.float16).astype(np.float32)
                            self._vecs[(src, orig_k)] = vec
                            found[orig_k] = vec
            need = [(k, t, x) for k, t, x in miss if k not in found]
        if need:
            try:
                v = self.index.recall.embed([retrieval.DOCUMENT.format(t, x) for _, t, x in need], timeout=20)
            except retrieval.RecallUnavailable:
                return None
            if self.index.recall.source != src:
                return None
            with self._lock:
                for (k, _, _), row in zip(need, v):
                    self._vecs[(src, k)] = row
                    found[k] = row
                self._cache().executemany(f'INSERT OR REPLACE INTO vec{CACHE} VALUES (?,?,?,?,?)',
                                          [(src, k[0], k[1], str(k[2]), np.asarray(row, dtype=np.float16).tobytes()) for (k, _, _), row in zip(need, v)])
                self._cache().commit()
                while len(self._vecs) > 20000:
                    self._vecs.popitem(last=False)
        return np.stack([found[k] for k, _, _ in keys_texts])

    def search(self, words, groups, qv=None, k=DEEP, _leads=None):
        """Best article passages for a question's words: [{'doc_id', 'record', 'heading', 'text', 'sem'}], best first, one per article."""
        if not words:
            return []
        overlap = lambda x: sum(any(w in x.lower() for w in g) for g in groups)
        if qv is not None:
            np = _np()
            leads = _leads if _leads is not None else self.prepare_leads(words, groups)
            vecs = self._embed([((n, real, 'lead'), title, text) for n, (real, title, text) in leads]) if leads else None
            if vecs is not None:
                lead_scores = vecs @ qv
                lead_order = np.argsort(-lead_scores)
                deep = []      # the best articles' passages, embedded in one request to Recall
                for i in lead_order[:DEEP]:
                    if lead_scores[i] < DEEP_FLOOR:
                        break
                    n, lead = leads[i]
                    a = self.article(n, lead[0])
                    if a and a['passages']:
                        extra = sorted(range(1, len(a['passages'])), key=lambda j: -overlap(a['passages'][j][1]))[:PASSAGES]
                        p0_same = (not a['passages'][0][0] and a['title'] == lead[1] and a['passages'][0][1] == lead[2])
                        picks = extra if p0_same else [0] + extra
                        deep.append((n, a, picks, float(lead_scores[i]) if p0_same else None))
                embed_items = [((n, a['path'], j), a['title'], (a['passages'][j][0] + ': ' if a['passages'][j][0] else '') + a['passages'][j][1])
                               for n, a, picks, _ in deep for j in picks]
                pv = self._embed(embed_items) if embed_items else None
                hits, at = [], 0
                if not embed_items or pv is not None:
                    for n, a, picks, p0_score in deep:
                        best_sc, best_j = (p0_score, 0) if p0_score is not None else (-2.0, 0)
                        if picks:
                            s = pv[at:at + len(picks)] @ qv
                            at += len(picks)
                            idx = int(np.argmax(s))
                            if float(s[idx]) > best_sc:
                                best_sc, best_j = float(s[idx]), picks[idx]
                        if best_sc >= FLOOR:
                            hits.append((best_sc, n, a, best_j))
                if k > len(hits):  # asked for more (a search of the encyclopedias alone): the next articles whose opening
                    took = {(n, a['path']) for _, n, a, _ in hits}   # clears the same bar, at no further embedding
                    for i in lead_order[DEEP:]:
                        if lead_scores[i] < FLOOR:
                            break
                        n, a = leads[i][0], self.article(leads[i][0], leads[i][1][0])
                        if a and a['passages'] and (n, a['path']) not in took:
                            took.add((n, a['path']))
                            hits.append((float(lead_scores[i]), n, a, 0))
                hits.sort(key=lambda h: -h[0])
                return [h for sem, n, a, j in hits[:k] if (h := self._hit(n, a, j, sem))]
        return self._by_words(words, groups, k)

    def _mem_fts_db(self):
        db = getattr(self._mem_fts, 'db', None)
        if db is None:
            db = sqlite3.connect(':memory:')
            db.execute("CREATE VIRTUAL TABLE t USING fts5(x, tokenize='porter unicode61')")
            self._mem_fts.db = db
        return db

    def _by_words(self, words, groups, k):
        """Without Recall. The encyclopedias' indexes return any article holding the words, so an article is kept only
        when its title is mostly the question's own words ("Burn" for "treat a burn", not "...treated straw as feed"),
        and its best passage holds at least two of the question's ideas when the question has two. Words are compared
        by SQLite FTS5 under its Porter stemmer: whole words, "burns" = "burn", never letters inside another word.
        Best first: the most of the question's ideas named in the title, then the largest share of the title, then the
        most ideas in one passage, then the encyclopedias' own order."""
        cands, seen = [], set()
        for name, path in itertools.islice(self._iter_candidates(words, groups), CANDIDATES):
            try:   # the article a candidate leads to: "Water" may be another name for "Water quality", which is what is read
                real = follow(self.archive(name).get_entry_by_path(path)).path
            except Exception:
                continue
            if (name, real) not in seen:
                seen.add((name, real))
                cands.append((name, real))
        if not cands:
            return []
        db = self._mem_fts_db()
        try:
            anyidea = ' OR '.join('(' + match_expr([g]) + ')' for g in groups)

            def ideas(rowids):
                """{rowid: how many of the question's ideas that row holds}."""
                n = dict.fromkeys(rowids, 0)
                for g in groups:
                    for (i,) in db.execute('SELECT rowid FROM t WHERE t MATCH ?', (match_expr([g]),)):
                        n[i] += 1
                return n
            titles = [_TITLE_SEP_RE.sub(' ', path) for _, path in cands]
            db.execute('DELETE FROM t')
            db.executemany('INSERT INTO t(rowid, x) VALUES (?,?)', enumerate(titles))
            kept = []
            for i, marked in db.execute("SELECT rowid, highlight(t, 0, '\x01', '\x02') FROM t WHERE t MATCH ?", (anyidea,)).fetchall():
                named = sum(len(_WORD_RE.findall(span)) for span in _MARK_RE.findall(marked))
                total = len([w for w in _WORD_RE.findall(titles[i].lower()) if w not in TITLE_STOP]) or 1
                if named / total >= TITLE_SHARE:
                    kept.append((min(1.0, named / total), i))
            if not kept:
                return []
            kept.sort(key=lambda x: x[1])
            named_ideas = ideas(range(len(titles)))
            db.execute('DELETE FROM t')
            hits, need = [], min(2, len(groups))
            for share, i in kept:
                a = self.article(*cands[i])
                if not a or not a['passages']:
                    continue
                db.executemany('INSERT INTO t(rowid, x) VALUES (?,?)', enumerate(f'{h}\n{x}' for h, x in a['passages']))
                n = ideas(range(len(a['passages'])))
                db.execute('DELETE FROM t')
                j = max(n, key=lambda r: (n[r], -r))   # the earliest passage with the most ideas
                if n[j] >= (1 if share >= 1 else need):   # a title that is nothing but the question's words needs no more
                    hits.append((named_ideas[i], share, n[j], cands[i][0], a, j))
        finally:
            db.execute('DELETE FROM t')
        hits.sort(key=lambda h: (-h[0], -h[1], -h[2]))   # stable: ties stay in the encyclopedias' own order
        return [h for _, _, _, name, a, j in hits[:k] if (h := self._hit(name, a, j, None))]

    def _hit(self, name, art, j, sem):
        zr = self.files().get(name)
        if not zr:
            return None
        doc_id = self.doc_id(name, art['path'])
        rec = self._build_record(doc_id, name, art['path'], zr, art)
        heading, text = art['passages'][j]
        return {'doc_id': doc_id, 'record': rec, 'heading': heading, 'text': text, 'sem': sem}

    def headings(self, doc_id):
        """The headings of an article's sections, in order, sub-sections included; None if the article is unknown."""
        parts = self.split_id(doc_id)
        art = parts and self.article(*parts)
        return list(dict.fromkeys(h for trail in art['trails'] for h in trail if h)) if art else None

    def read_slice(self, doc_id, section=None, offset=0, limit=None):
        """(record, text, total_chars, next_offset) of an article, or of the sections whose heading contains `section`,
        each with the sections under it; None if unknown. The caller asks matched() first: when no heading contains
        `section` the text is empty, never the whole article passed off as that section. `limit=None` returns the full
        text from `offset` onward; `next_offset` is the next character offset when truncated, else None."""
        parts = self.split_id(doc_id)
        art = parts and self.article(*parts)
        if not art:
            return None
        secs = art['sections']
        if section:
            secs = [secs[i] for i in self.matched(doc_id, section)]
        text = '\n\n'.join((f'## {h}\n' if h else '') + t for h, t in secs)
        total = len(text)
        start = max(0, int(offset or 0))
        if limit is None:
            chunk = text[start:]
            next_offset = None
        else:
            lim = max(1, int(limit))
            chunk = text[start:start + lim]
            next_offset = start + len(chunk) if start + len(chunk) < total else None
        return self.record(doc_id), chunk, total, next_offset

    def read(self, doc_id, section=None, limit=None, offset=0):
        """(record, text) of an article, or of the sections whose heading contains `section`, each with the sections
        under it; None if unknown. The caller asks matched() first: when no heading contains `section` the text is empty,
        never the whole article passed off as that section. `limit=None` returns the full text from `offset` onward."""
        got = self.read_slice(doc_id, section=section, offset=offset, limit=limit)
        if not got:
            return None
        rec, chunk, total, next_offset = got
        if next_offset is not None:
            start = max(0, int(offset or 0))
            chunk += f'\n[...the article continues: chars {start}-{next_offset} of {total}; pass offset={next_offset} to read more]'
        return rec, chunk

    def matched(self, doc_id, section):
        """Indexes (into the article's sections) of the sections under a heading that contains `section`: that heading's
        own text and its sub-sections' ("Treatment" brings "First aid" and "Antivenom" below it). [] when no heading
        does; None if the article is unknown."""
        parts = self.split_id(doc_id)
        art = parts and self.article(*parts)
        if not art:
            return None
        want = section.lower()
        return [i for i, trail in enumerate(art['trails']) if any(want in h.lower() for h in trail)]
