"""Lastbook from the command line, for scripts and agents: the library's search, pages, transcripts, places and guides as
JSON, with no window.

  lastbook search "treat a burn" --limit 5

The native program (native/src/main.rs) runs this file for every command but `skill`; `lastbook --help` lists them.
One JSON value on standard output; an error is one line on standard error. Exit codes, as Omarchy's commands have them:
0 success (including no matches), 1 any failure (invalid arguments, no library, unknown document); the line on standard
error says which.

`search --serve` is the one command that stays: it loads the library once, then reads a question a line from standard
input and answers each with one line (serve(), below), for a caller that asks many times, such as the shell plugin's
panel. It ends when its input closes, or when no question has come for --idle seconds.

It reads the same library as the window and may run beside it: it writes only the caches the engine already keeps
(rendered pages, encyclopedia openings). Only `open` starts a window, and only `index` builds the meaning-search index
(retrieval.py), in the foreground, until nothing is left to embed: what the user service lastbook-index.service runs, so
that the index does not need a window. Recall not being there is no error for `index`: it says so and exits 0.
"""
import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent)]
if (HERE.parent / 'lib').is_dir():   # the installed package: its lib/ before the system (engine/paths.py INSTALLED)
    sys.path.insert(2, str(HERE.parent / 'lib'))

KINDS = ('any', 'manual', 'video', 'encyclopedia')
ROUTES = ('read', 'wiki', 'watch', 'guide', 'web', 'search', 'shelf', 'map', 'section', 'manage', 'chat')   # native/src/ui.rs Route::from_key
READ_FIRST = 4       # search --read: the best results whose whole page comes with them
SERVE_LINE = 65536   # search --serve: the bytes of one question's line; a longer one is refused, not kept in memory
PAGE_WIDTH_MIN = 160
PAGE_WIDTH_MAX = 4096   # aligned with server.PAGE_WIDTH_MAX and native/src/reader.rs


UNKNOWN_COMMAND_HINTS = {
    'find': 'Try: lastbook search "<question>" --read',
    'query': 'Try: lastbook search "<question>" --read',
    'lookup': 'Try: lastbook search "<question>" --read',
    'grep': 'Try: lastbook search "<question>" --read',
    'show': 'Try: lastbook read <DOC_ID> --pages 1-2',
    'cat': 'Try: lastbook read <DOC_ID> --pages 1-2',
    'get': 'Try: lastbook read <DOC_ID> --pages 1-2',
    'view': 'Try: lastbook read <DOC_ID> --pages 1-2',
    'article': 'Try: lastbook read "zim:FILE.zim/Article"',
    'doc': 'Try: lastbook read <DOC_ID> --pages 1-2',
    'guides': 'Try: lastbook guide',
    'list': 'Try: lastbook guide  (or: lastbook status)',
    'ls': 'Try: lastbook guide  (or: lastbook status)',
    'topics': 'Try: lastbook guide',
    'catalog': 'Try: lastbook status',
    'browse': 'Try: lastbook guide',
    'map': 'Try: lastbook place "TOWN, REGION" --nearby hospital,clinic,doctors',
    'nearby': 'Try: lastbook place "TOWN, REGION" --nearby hospital,clinic,doctors',
    'hospital': 'Try: lastbook place "TOWN, REGION" --nearby hospital,clinic,doctors',
    'location': 'Try: lastbook place "TOWN, REGION" --nearby hospital,clinic,doctors',
    'places': 'Try: lastbook place "TOWN, REGION" --nearby hospital,clinic,doctors',
    'render': 'Try: lastbook page <DOC_ID> 1',
    'image': 'Try: lastbook page <DOC_ID> 1',
    'png': 'Try: lastbook page <DOC_ID> 1',
    'pdf': 'Try: lastbook page <DOC_ID> 1',
    'video': 'Try: lastbook transcript <VIDEO_ID> --query "<words>"',
    'captions': 'Try: lastbook transcript <VIDEO_ID> --query "<words>"',
    'subtitles': 'Try: lastbook transcript <VIDEO_ID> --query "<words>"',
    'doctor': 'Try: lastbook status',
    'info': 'Try: lastbook status',
    'health': 'Try: lastbook status',
    'stats': 'Try: lastbook status',
    'chat': 'Try: lastbook ask "<question>"',
    'answer': 'Try: lastbook ask "<question>"',
}

COMMAND_HINTS = {
    'search': 'Try: lastbook search "<question>" --read --limit 8',
    'read': 'Try: lastbook read <DOC_ID> --pages 1-2  (or: lastbook read "zim:FILE.zim/Article" --section treatment)',
    'page': 'Try: lastbook page <DOC_ID> 1 --width 1200',
    'transcript': 'Try: lastbook transcript <VIDEO_ID> --query "<words>" --limit 30',
    'place': 'Try: lastbook place "TOWN, REGION" --nearby hospital,clinic,doctors',
    'guide': 'Try: lastbook guide  (or: lastbook guide hurt)',
    'ask': 'Try: lastbook ask "<question>" --json',
    'status': 'Try: lastbook status',
    'index': 'Try: lastbook index',
    'open': 'Try: lastbook open <DOC_ID> 1 --dry-run',
}


class Failed(Exception):
    """A runtime error: its text is the one line the person sees (exit 1)."""


class Parser(argparse.ArgumentParser):
    def parse_args(self, args=None, namespace=None):
        self._argv = list(sys.argv[1:] if args is None else args)
        return super().parse_args(args, namespace)

    def _invoked_command(self):
        argv = getattr(self, '_argv', None) or []
        i = 0
        while i < len(argv):
            if argv[i] == '--data':
                i += 2
                continue
            if argv[i].startswith('--data='):
                i += 1
                continue
            return argv[i] if argv[i] in COMMAND_HINTS else None
        return None

    def error(self, message):
        one_line = ' '.join(str(message).split())
        if 'Try:' not in one_line:
            cmd = self.prog.split()[-1] if ' ' in self.prog else self._invoked_command()
            if cmd in COMMAND_HINTS:
                hint = COMMAND_HINTS[cmd]
            else:
                m = re.search(r"invalid choice: '([^']+)'", one_line)
                bad = m.group(1) if m else ''
                hint = UNKNOWN_COMMAND_HINTS.get(
                    bad,
                    'Try: lastbook --help  (commands: search, read, page, transcript, place, guide, ask, status, open)',
                )
            one_line = f'{one_line}. {hint}'
        print(f'lastbook: {one_line}', file=sys.stderr)
        sys.exit(1)


def bounded(low, high=None):
    def parse(v):
        n = int(v)
        if high is None:
            if n < low:
                raise argparse.ArgumentTypeError(f'must be at least {low}')
        elif not low <= n <= high:
            raise argparse.ArgumentTypeError(f'must be a number from {low} to {high}')
        return n
    parse.__name__ = 'number'
    return parse


def page_list(v):
    """'3,4,7-9' -> [(3, 3), (4, 4), (7, 9)] (validated against document length before expansion)."""
    out = []
    for part in v.split(','):
        m = re.fullmatch(r'\s*(\d+)\s*(?:-\s*(\d+)\s*)?', part)
        if not m or int(m[1]) < 1 or (m[2] and int(m[2]) < int(m[1])):
            raise argparse.ArgumentTypeError('pages look like 3,4,5 or 3-5')
        start = int(m[1])
        end = int(m[2] or m[1])
        out.append((start, end))
    return out


def _expand_pages(specs, total, doc_id=None):
    """Expand ints or (start, end) ranges after verifying bounds against `total` pages."""
    out = []
    range_hint = f'1-{min(total, 2)}' if total > 1 else '1'
    hint = f'. Try: lastbook read {doc_id} --pages {range_hint}' if doc_id else ''
    for spec in specs:
        if isinstance(spec, tuple):
            start, end = spec
            if end > total:
                bad = start if start > total else total + 1
                raise Failed(f'Page {bad} does not exist: the document has {total} pages{hint}')
            out.extend(range(start, end + 1))
        else:
            p = int(spec)
            if p > total:
                raise Failed(f'Page {p} does not exist: the document has {total} pages{hint}')
            out.append(p)
    return out


def parser():
    ap = Parser(prog='lastbook', add_help=False)
    ap.add_argument('--data')
    sub = ap.add_subparsers(dest='command', required=True, parser_class=Parser)

    def cmd(name, *args):
        p = sub.add_parser(name, add_help=False)
        p.add_argument('--data', default=argparse.SUPPRESS)   # accepted before or after the command
        for names, opts in args:
            p.add_argument(*names, **opts)
        return p
    cmd('search', (['query'], {'nargs': '?'}), (['--kind'], {'choices': KINDS, 'default': 'any'}), (['--limit'], {'type': bounded(1), 'default': 8}),
        (['--read'], {'action': 'store_true'}), (['--scores'], {'action': 'store_true'}), (['--keyword-only'], {'action': 'store_true'}),
        (['--serve'], {'action': 'store_true'}), (['--idle'], {'type': bounded(1, 86400), 'default': 600}))
    cmd('read', (['doc_id'], {}), (['--pages'], {'type': page_list}), (['--section'], {}),
        (['--offset'], {'type': bounded(0), 'default': 0}), (['--limit'], {'type': bounded(1), 'default': None}))
    cmd('page', (['doc_id'], {}), (['page'], {'type': bounded(1, 100000)}), (['--out'], {}), (['--width'], {'type': bounded(PAGE_WIDTH_MIN, PAGE_WIDTH_MAX), 'default': 1200}))
    cmd('transcript', (['video_id'], {}), (['--query'], {}), (['--limit'], {'type': bounded(1), 'default': None}))
    cmd('place', (['query'], {}), (['--nearby'], {}), (['--limit'], {'type': bounded(1), 'default': None}))
    cmd('guide', (['id'], {'nargs': '?'}))
    cmd('ask', (['question'], {}), (['--json'], {'action': 'store_true', 'dest': 'as_json'}), (['--model'], {}), (['--url'], {}),
        (['--backend'], {'choices': ('auto', 'local', 'cloud')}))
    cmd('status')
    cmd('index', (['--wait'], {'type': bounded(0, 86400), 'default': 0}), (['--pause'], {'type': bounded(0, 3600), 'default': 15}))
    cmd('open', (['target'], {}), (['at'], {'nargs': '?'}), (['--dry-run'], {'action': 'store_true'}))
    return ap


# ------------------------------------------------------------------------------------------------------------ the engine --
def library(given):
    """The library folder (--data, LASTBOOK_DATA, the one the window opened last, the app's own), or Failed."""
    import main as app_main
    named = given or os.environ.get('LASTBOOK_DATA')
    data = app_main.data_folder(given)
    found, why = app_main.check(data) if data is not None else (None, None)
    if found is None and not named:
        found = first_library(app_main)
    if found is None:
        if why and named:
            raise Failed(f'{why} Try: lastbook --data /path/to/LastbookData status')
        remembered = app_main.remembered()
        if remembered is not None and not remembered.exists():      # a library was set up, and its folder is not there now
            raise Failed(f'The library folder {remembered} is not there (is its disk disconnected?). Connect it, or run `lastbook` to choose another. Try: lastbook --data /path/to/LastbookData status')
        raise Failed('No library yet: run `lastbook` to set one up. Try: lastbook --data /path/to/LastbookData status')
    if not named:   # the person's own library: its short, stable path, which the skill names (the window makes it too)
        app_main.link_library(found)
    return found


def first_library(app_main):
    """Setup has finished a first library and nothing has opened it yet (the window does that at its next start): the
    switch it staged is made here, as the window would, so a command right after setup finds the library. Only when no
    library is open anywhere: an upgrade waiting beside a library in use is the window's to make."""
    from engine.setup import api as setup_api
    settings = app_main.app_folders()[0]
    try:
        lib, note = setup_api.startup(settings)
    except Exception:
        return None
    if not lib:
        return None
    app_main.remember(lib)
    setup_api.opened(settings, lib, note)
    return app_main.check(lib)[0]


def engine(data):
    """The engine (server.py) over the library, as the window has it, without its indexer thread (`index` runs the indexer
    itself, in the foreground)."""
    os.environ['LASTBOOK_DATA'] = str(data)   # engine/paths.py reads it when first imported
    import server
    server.init(no_index=True)
    return server


def head(S, r):
    """What names a document in every answer."""
    pub = S.public(r)
    out = {'doc_id': r['id'], 'title': pub['title'], 'publisher': pub['publisher'], 'year': pub['year'], 'kind': r['kind'], 'trust': pub['trust']}
    if r.get('encyclopedia'):
        out['encyclopedia'] = r['encyclopedia']
    if r.get('notes'):
        out['notes'] = r['notes']
    return out


def document(S, doc_id):
    r = S.record(doc_id)
    if not r or r['kind'] == 'metadata':
        raise Failed(f'No document with id {doc_id!r} in the library. Try: lastbook search "<topic>" --limit 8')
    return r


# -------------------------------------------------------------------------------------------------------------- commands --
def search(S, a, served=False):
    keyword_only = bool(getattr(a, 'keyword_only', False))
    scores = bool(getattr(a, 'scores', False))
    out = {'query': a.query, 'results': S.hybrid(a.query, a.limit, a.kind, meaning=not keyword_only)}
    if a.read:
        # The whole page behind each of the best few, so one command is often enough to answer from: what the built-in
        # assistant was handed with every question. PDF pages only: a result elsewhere has no page to give.
        by_id = S.catalog()['by_id']
        for hit in out['results'][:READ_FIRST]:
            if hit['kind'] == 'pdf' and hit.get('page'):
                texts = S.page_texts(by_id[hit['doc_id']])
                if hit['page'] <= len(texts) and (text := re.sub(r'[ \t]{2,}', ' ', texts[hit['page'] - 1]).strip()):
                    hit['text'] = text
                    del hit['excerpt']   # a piece of that page
    # What the window's cards use and an agent does not, and where a result is not (no page, no moment), are left out:
    # every search is read by a model, word by word. `--scores` keeps relevance fields for federated callers like Recall.
    hide = ('wiki', 'pages') if scores else ('found_by', 'score', 'cosine', 'z', 'word_coverage', 'wiki', 'pages')
    out['results'] = [{k: v for k, v in hit.items() if k not in hide and v not in (None, '')}
                      for hit in out['results']]
    import retrieval
    has_recall = not keyword_only and retrieval.recall_socket().exists()
    # Reuse coverage once when needed; in --serve mode avoid rescanning the whole catalog & VTTs on every keystroke.
    cov = None
    has_passages = bool(has_recall and S.INDEX.status.get('chunks'))
    if has_recall and not has_passages:
        cov = S.INDEX.coverage()
        has_passages = bool(cov['passages'])
    if scores:
        out['meaning'] = bool(has_passages)
    if not has_passages:
        out['note'] = 'Matched by words only (search by meaning is not available): use the words a manual would use.'
    if not scores:
        hit_count = len(out['results'])
        if hit_count == 0:
            if a.kind != 'any':
                out['hint'] = f'No matches (0) for kind={a.kind}. Retry with manual terminology, drop --kind, or check: lastbook guide'
            else:
                out['hint'] = 'No matches (0). Retry with manual terminology (e.g. "hemorrhage" for "bleeding"), split sub-questions, or check: lastbook guide'
        elif hit_count >= a.limit:
            out['hint'] = f'Showing {hit_count} results (limit reached); raise --limit N or filter with --kind manual|video|encyclopedia'
    if has_recall and not served:
        nudge(S, cov)
    return out


def serve(S, a, out, fd=0):
    """`search --serve`: the library is loaded; now one question a line on standard input (UTF-8, the whole line is the
    question: nothing in it is read as an option), and for each one line on standard output, the JSON `search` prints
    for it, in order. The first line of all says it is ready: {"serving": "search", "version", "limit", "kind", "idle", "counts"}.
    A question that fails is answered {"query", "error"} and the next is still read. An empty line has no results.
    Ends (exit 0) when the input closes, when nothing has been asked for a.idle seconds, so that a forgotten one does
    not linger, or when nobody reads the answers any more."""
    import select
    import main as app_main

    def say(value):
        out.write(json.dumps(value, ensure_ascii=False) + '\n')
        out.flush()

    def answer(raw):
        query = raw.decode('utf-8', 'replace').rstrip('\r')
        if not query.strip():
            return {'query': query, 'results': []}
        try:
            return search(S, argparse.Namespace(**{**vars(a), 'query': query}), served=True)
        except Exception as e:   # this question's failure, not the end of the others
            return {'query': query, 'error': str(e) if isinstance(e, Failed) else f'search failed ({type(e).__name__}: {e})'}
    try:
        if not getattr(a, 'keyword_only', False):
            nudge(S)
        ready = {'serving': 'search', 'version': app_main.version(), 'limit': a.limit, 'kind': a.kind, 'idle': a.idle,
                 'counts': library_counts(S)}
        if getattr(a, 'scores', False):
            ready['scores'] = True
        if getattr(a, 'keyword_only', False):
            ready['keyword_only'] = True
        say(ready)
        held, long = b'', None   # the line being read; where it has outgrown SERVE_LINE, how it began (the rest is dropped)
        while True:
            if not select.select([fd], [], [], a.idle)[0]:
                return 0
            chunk = os.read(fd, 65536)
            lines = (held + chunk).split(b'\n')
            held = lines.pop() if chunk else b''
            for line in lines:
                if long is not None or len(line) > SERVE_LINE:
                    began = (line if long is None else long)[:200].decode('utf-8', 'replace')
                    say({'query': began, 'error': f'a question is at most {SERVE_LINE} bytes'})
                    long = None
                elif chunk or line:   # at the end of the input, a last line without its newline is a question too
                    say(got := answer(line))
                    say_shown('search', got)
            if not chunk:
                return 0
            if long is None and len(held) > SERVE_LINE:
                held, long = b'', held
            elif long is not None:
                held = b''
    except BrokenPipeError:
        try:   # the interpreter would flush standard output once more as it ends, and complain
            null = os.open(os.devnull, os.O_WRONLY)
            try:
                os.dup2(null, out.fileno())
            finally:
                os.close(null)
        except OSError:
            pass
        return 0


def read(S, a):
    r = document(S, a.doc_id)
    if r['kind'] == 'article':
        section = a.section or ''
        if section and not S.ENC.matched(a.doc_id, section):
            heads = S.ENC.headings(a.doc_id) or []
            raise Failed(f'No section of {a.doc_id} has a heading containing {section!r}. '
                         + ('Its sections: ' + '; '.join(heads) if heads else 'It has no section headings') + '.')
        offset = getattr(a, 'offset', 0) or 0
        limit = getattr(a, 'limit', None)
        if hasattr(S.ENC, 'read_slice'):
            _, text, total_chars, next_offset = S.ENC.read_slice(a.doc_id, section=section or None, offset=offset, limit=limit)
        else:
            _, text = S.ENC.read(a.doc_id, section, limit)
            total_chars, next_offset = len(text), None
        out = {**head(S, r), 'section': a.section or None, 'total_chars': total_chars, 'texts': [{'text': text}]}
        if offset or limit is not None:
            out['offset'] = offset
        if next_offset is not None:
            out['truncated'] = True
            out['next_offset'] = next_offset
            sec_flag = f' --section {json.dumps(a.section)}' if a.section else ''
            out['hint'] = f'Showing chars {offset}-{next_offset} of {total_chars}; continue with: lastbook read {a.doc_id}{sec_flag} --offset {next_offset} --limit {limit}'
        elif limit is None and total_chars > 12000:
            out['hint'] = f'Article is {total_chars} chars; narrow with --section HEADING or paginate with --offset 0 --limit 8000'
        return out
    if r['kind'] == 'video':
        raise Failed(f'{a.doc_id} is a video, not readable pages. Try: lastbook transcript {a.doc_id}')
    if r['kind'] == 'transcript':
        safe = S.library.confined_file(S.LIB, r.get('path') or '')
        if safe is None:
            raise Failed(f'{a.doc_id} has no readable file inside the library. Try: lastbook status')
        return {**head(S, r), 'texts': [{'text': safe.read_text(encoding='utf-8', errors='replace')}]}
    texts = S.page_texts(r)
    if not texts:
        raise Failed(f'{a.doc_id} has no text the engine can read' + (f'. Try: lastbook page {a.doc_id} 1' if r['kind'] == 'pdf' else ''))
    pages = _expand_pages(a.pages or [1], len(texts), doc_id=a.doc_id)
    out = [{'page': p, 'text': re.sub(r'[ \t]{2,}', ' ', texts[p - 1]).strip()} for p in pages]
    if r['kind'] == 'pdf':
        for t in out:
            if not t['text']:   # a scan or a picture: its page as an image is what there is
                t['note'] = f"Page {t['page']} has no text the engine can read: lastbook page {a.doc_id} {t['page']} shows it as a picture."
        if all('note' in t for t in out):
            raise Failed(' '.join(t['note'] for t in out) if len(out) == 1 else
                         f"Pages {', '.join(str(p) for p in pages)} have no text the engine can read: lastbook page {a.doc_id} N shows a page as a picture.")
    res = {**head(S, r), 'pages': len(texts), 'texts': out}
    if r['kind'] == 'pdf' and pages and max(pages) < len(texts):
        next_p = max(pages) + 1
        next_end = min(len(texts), next_p + 1)
        next_rng = f'{next_p}-{next_end}' if next_end > next_p else str(next_p)
        res['hint'] = f'Showing {len(pages)} of {len(texts)} pages; next: lastbook read {a.doc_id} --pages {next_rng}'
    return res


def page(S, a):
    r = document(S, a.doc_id)
    if r['kind'] != 'pdf':
        raise Failed(f'{a.doc_id} is not a PDF: only PDF pages can be drawn. Try: lastbook read {a.doc_id}')
    max_pages = r.get('pages') or 1
    if a.page > max_pages:
        raise Failed(f'Page {a.page} does not exist: the document has {max_pages} pages. Try: lastbook page {a.doc_id} {max_pages}')
    try:
        png = S.render_page(r, a.page, a.width)
    except Exception as e:
        raise Failed(f'Could not draw page {a.page} of {a.doc_id} ({type(e).__name__})') from None
    if a.out:
        out = Path(a.out).expanduser()
    else:
        cache = Path(os.environ.get('XDG_CACHE_HOME') or Path.home() / '.cache') / 'Lastbook' / 'pages'
        cache.mkdir(parents=True, exist_ok=True)
        out = cache / (re.sub(r'[^\w.-]', '_', f"{r['id']}-{a.page}-{a.width}") + '.png')
    try:
        out.write_bytes(png)
    except OSError as e:
        raise Failed(f'Could not write {out} ({e.strerror})') from None
    return {'path': str(out.resolve()), 'doc_id': r['id'], 'title': S.public(r)['title'], 'page': a.page, 'width': a.width}


def transcript(S, a):
    r = S.catalog()['by_id'].get(a.video_id)
    if not r or r['kind'] != 'video':
        raise Failed(f'No video with id {a.video_id!r} in the library. Try: lastbook search "<topic>" --kind video')
    got = S.transcript(a.video_id) or {}
    raw_cues = got.get('cues') or []
    cues = raw_cues
    limit = getattr(a, 'limit', None)
    out = {**head(S, r), 'duration': S.public(r).get('duration'), 'source': got.get('source'), 'query': a.query or None}
    if not raw_cues:
        out['hint'] = f'No transcript available for {a.video_id} (0 lines). State clearly that this video has no transcript.'
    elif a.query and cues:
        # The passages nearest the question by meaning; without Recall, the lines that share a word with it.
        all_near = S.INDEX.semantic(a.query, None, doc=a.video_id)
        kept = []
        omitted = 0
        if all_near:
            if limit is not None:
                kept = all_near[:limit]
                omitted = len(all_near) - len(kept)
            else:
                import retrieval
                kept = [w for w in all_near if w.get('sem', 0) >= retrieval.FLOOR]
        if kept:
            cues = [{'t': w['t'], 'text': w['text']} for w in sorted(kept, key=lambda w: w['t'] or 0)]
            out['matched_by'] = 'meaning'
            if omitted > 0:
                out['omitted'] = omitted
        else:
            words = [w for w in re.findall(r'[a-z0-9]{3,}', a.query.lower()) if w not in S.STOP]
            cues = [c for c in cues if any(w in c['text'].lower() for w in words)]
            if limit is not None and len(cues) > limit:
                out['omitted'] = len(cues) - limit
                cues = cues[:limit]
            out['matched_by'] = 'words'
        if not cues:
            out['hint'] = f'No transcript lines matched {a.query!r} (0). Retry with broader words or: lastbook transcript {a.video_id} --limit 30'
    elif limit is not None and len(cues) > limit:
        out['omitted'] = len(cues) - limit
        cues = cues[:limit]
    if out.get('omitted', 0) > 0:
        total_lines = len(cues) + out['omitted']
        out['hint'] = f"Showing {len(cues)} of {total_lines} lines ({out['omitted']} omitted); raise --limit N or narrow with --query TEXT"
    return {**out, 'lines': cues}


def place(S, a):
    kinds = [k.strip() for k in (a.nearby or '').split(',') if k.strip()]
    bad = [k for k in kinds if k not in S.HELP]
    if bad:
        print(f'lastbook: --nearby takes {", ".join(sorted(S.HELP))} (not {bad[0]}). Try: lastbook place "{a.query}" --nearby hospital,clinic,doctors', file=sys.stderr)
        sys.exit(1)
    try:
        S.point(a.query)
    except ValueError as e:
        print(f'lastbook: {e}. Try: lastbook place "-8.5069,115.2625" --nearby hospital', file=sys.stderr)
        sys.exit(1)
    limit = getattr(a, 'limit', None)
    places = S.places(a.query) if limit is None else S.places(a.query, limit)
    out = {'query': a.query, 'places': places}
    if kinds:
        # Help points only around a place that is surely the one asked for, and only where a street-level map covers it:
        # otherwise `nearby` is empty and `nearby_note` says why, in words an agent can pass on.
        first = places[0] if places else None
        out['nearby_of'] = out['covered'] = None
        out['nearby'] = []
        if first is None:
            from engine.setup import maps
            older = S.WORLD_PLACEDB.exists() and not maps.places_current(S.WORLD_PLACEDB)
            out['nearby_note'] = ('No place by that name in the offline gazetteer ('
                                  + ('this library has the older one, of towns of 15,000+ only: ticking "World map and place search" in '
                                     "Lastbook's setup makes the one with villages" if older else 'countries, regions, and places of 500 people or more')
                                  + '). Try the nearest larger town, or coordinates: lastbook place "LAT,LON".')
        elif first['match'] == 'partial':
            out['nearby_note'] = (f"The best match, {first['name']} ({first['detail']}), does not match every word of the query, so no help points "
                                  'are looked up around it. Try the nearest larger town, or coordinates: lastbook place "LAT,LON".')
        else:
            out['nearby_of'], out['covered'] = first['name'], first['onMap']
            if first['onMap']:
                out['nearby'] = S.near(first['lat'], first['lon'], kinds) if limit is None else S.near(first['lat'], first['lon'], kinds, limit)
                if not out['nearby']:
                    out['hint'] = f"No {', '.join(kinds)} found on the installed street map near {first['name']} (0). Try related kinds (e.g. hospital,clinic,doctors) or a nearby larger town."
            else:
                from engine.setup import maps
                installed = [r['name'] for r in maps.installed(S.GEO)['regions']]
                out['regions_installed'] = installed
                out['nearby_note'] = (f"No street-level map covers {first['name']}, so help points cannot be looked up there. "
                                      + (f"Installed: {', '.join(installed)}. " if installed else 'None is installed. ')
                                      + "Add the region's map in Lastbook's setup.")
    elif not places:
        out['hint'] = 'No places found (0). Add a region, try a nearby larger town, or pass coordinates: lastbook place "LAT,LON"'
    out['note'] = 'Offline map data: may be outdated, shows no closures or damage; distances are straight lines.'
    if (offer := map_offer(S)):
        out['map_offer'] = offer['text']
    return out


def map_offer(S):
    """The street-level map Lastbook would offer the person for where this computer seems to be (engine/setup/here.py),
    or None. A command says it to the agent, who passes it on: only the person starts a download, in the window."""
    try:
        from engine.setup import here
        import main as app_main
        return here.offer(app_main.app_folders()[0], S.HERE / 'derived' / 'geo')
    except Exception:   # never the reason a command fails
        return None


def guide(S, a):
    if a.id is None:
        return {'guides': [{'id': t['id'], 'title': t.get('title'), 'short': t.get('short'), 'mode': t.get('mode'), 'keywords': t.get('keywords', [])}
                           for t in S.topics() if not t.get('error')]}
    t = next((t for t in S.topics_resolved() if t['id'] == a.id), None)
    if t is None:
        raise Failed(f'No guide with id {a.id!r}. Try: lastbook guide')

    def item(i):
        """A card as an agent uses it: what it says and the page it opens (doc_id + page, or an encyclopedia article)."""
        out = {k: i[k] for k in ('label', 'text', 'note', 'page', 't') if i.get(k) is not None}
        if i.get('doc'):
            out['doc_id'] = i['doc']
            if i.get('src'):
                out.update(title=i['src']['title'], kind=i['src']['kind'])
        if i.get('zim'):
            out['doc_id'] = 'zim:' + i['zim'].strip('/').removeprefix('zim/')
        return out

    def step(c):
        return {**{k: v for k, v in c.items() if k != 'read'}, 'read': [item(i) for i in c.get('read', [])]}
    out = {k: t.get(k) for k in ('id', 'title', 'short', 'mode', 'intro')}
    out['choices'] = [step(c) for c in t.get('choices', [])]
    if t.get('route'):
        out['route'] = [step(c) for c in t['route']]
    for k in ('limits', 'prepare', 'learn'):
        out[k] = [item(i) for i in t.get(k, [])]
    out['related'] = t.get('related', [])
    return out


def _format_source_line(s):
    key = s.get('key') or '?'
    title = s.get('title') or s.get('doc_id') or 'Source'
    pub = s.get('encyclopedia') or s.get('publisher') or ''
    year = f", {s['year']}" if s.get('year') else ''
    where = ''
    if s.get('page'):
        where = f"p. {s['page']}"
    elif s.get('t') is not None:
        t = int(s['t'])
        where = f"at {t // 60}:{t % 60:02d}"
    elif s.get('section'):
        where = s['section']
    elif s.get('kind') == 'place' and s.get('excerpt'):
        where = s['excerpt']
    meta = ' · '.join(x for x in (f'{pub}{year}'.strip(), where) if x)
    doc = f" ({s['doc_id']})" if s.get('doc_id') else ''
    return f'  [{key}] {title}' + (f' — {meta}' if meta else '') + doc


def ask(S, a, out=None):
    """Answer a question from the library using a local OpenAI-compatible server."""
    question = (a.question or '').strip()
    if not question:
        raise Failed('Provide a question to ask.')
    stream_text = not a.as_json and out is not None
    state = {'done': None, 'error': None, 'streamed': False, 'ended_nl': True}

    def on_event(ev):
        kind = ev.get('type')
        if kind == 'delta' and stream_text:
            if ev.get('reset'):
                if state['streamed']:
                    out.write('\n\n')
                    out.flush()
                    state['ended_nl'] = True
                return
            piece = ev.get('text') or ''
            if piece:
                out.write(piece)
                out.flush()
                state['streamed'] = True
                state['ended_nl'] = piece.endswith('\n')
        elif kind == 'done':
            state['done'] = ev
        elif kind == 'error':
            state['error'] = ev

    S.assistant.chat([{'role': 'user', 'content': question}], emit=on_event, url=a.url, model=a.model, backend=a.backend)
    if state['error']:
        if stream_text and state['streamed'] and not state['ended_nl']:
            out.write('\n')
            out.flush()
        raise Failed(state['error'].get('text') or 'The local assistant could not answer.')
    done = state['done']
    if not done:
        raise Failed('The local assistant stopped without producing an answer.')

    payload = {
        'question': question,
        'answer': done.get('answer') or '',
        'sources': done.get('sources') or [],
        'consulted': done.get('consulted') or [],
        'tools': done.get('tools') or [],
        'model': done.get('model'),
        'url': done.get('url'),
        'latency': done.get('latency'),
    }
    if done.get('truncated'):
        payload['truncated'] = True
    if out is None:
        return payload
    if a.as_json:
        out.write(json.dumps(payload, ensure_ascii=False) + '\n')
        out.flush()
    else:
        if not state['streamed'] and payload['answer']:
            out.write(payload['answer'])
            state['ended_nl'] = payload['answer'].endswith('\n')
        if not state['ended_nl']:
            out.write('\n')
        if payload['sources']:
            out.write('\nSources:\n')
            for s in payload['sources']:
                out.write(_format_source_line(s) + '\n')
        out.flush()
    say_shown('ask', payload)
    return 0


# ------------------------------------------------------------------------------------------------- what a command showed --
# Said to an agent's harness that asked: where GHOST_SOURCES names a file, each page, article, video, place or guide a
# command shows is a line added to it, one JSON object an item, which Ghost draws as cards under its answer (its
# CONTRACTS.md, "Sources"). Nothing is written where the variable is not set, and a file that cannot be written changes
# nothing the command does or prints.
SOURCES_MOST = 50    # the items of one answer that are said
SOURCES_TEXT = 300   # the characters of an item's first words


def source(how, id, title, where=None, text=None):
    """One item: `id` is what `lastbook open` takes to show it; `where` (the line's `from`) and `text` only if it has them."""
    def words(v, most):
        return ' '.join(str(v or '').split())[:most].rstrip()
    out = {'app': 'lastbook', 'id': str(id), 'how': how, 'title': words(title, 200)}
    if words(where, 120):
        out['from'] = words(where, 120)
    if words(text, SOURCES_TEXT):
        out['text'] = words(text, SOURCES_TEXT)
    return out


def shown(command, out):
    """The items in a command's answer `out`: `listed` among a search's, a place's or the guides' results, `read` when the
    command prints the one item itself. An id is the document's (an article, a saved page, a whole video), or the
    window's route to the page or moment: read:DOC_ID:PAGE, watch:VIDEO_ID:SECONDS, map:LAT,LON,NAME, guide:ID."""
    def page_of(doc_id, title, page):
        return f'read:{doc_id}:{page}', f'{title}, p. {page}'
    items = []
    if command == 'search':
        for hit in out.get('results') or []:
            id, title = hit['doc_id'], hit.get('title')
            if hit.get('kind') == 'pdf' and hit.get('page'):
                id, title = page_of(id, title, hit['page'])
            elif hit.get('t') is not None:
                t = int(hit['t'])
                id, title = f'watch:{id}:{t}', f'{title} ({t // 60}:{t % 60:02})'
            items.append(source('listed', id, title, hit.get('encyclopedia') or hit.get('publisher'), hit.get('text') or hit.get('excerpt')))
    elif command == 'read':
        where = out.get('encyclopedia') or out.get('publisher')
        for t in out['texts']:
            id, title = page_of(out['doc_id'], out.get('title'), t['page']) if out.get('kind') == 'pdf' and t.get('page') else (out['doc_id'], out.get('title'))
            items.append(source('read', id, title, where, t.get('text')))
    elif command == 'page':
        items.append(source('read', *page_of(out['doc_id'], out.get('title'), out['page'])))
    elif command == 'transcript':
        items.append(source('read', out['doc_id'], out.get('title'), out.get('publisher'), ' '.join(c.get('text') or '' for c in out['lines'][:12])))
    elif command == 'place':
        for p in out.get('places') or []:
            items.append(source('listed', f"map:{p['lat']},{p['lon']},{p['name']}", p['name'], 'Map', ' · '.join(x for x in (p.get('kind'), p.get('detail')) if x)))
        for p in out.get('nearby') or []:
            name = p.get('name') or p.get('label') or p['cls']
            items.append(source('listed', f"map:{p['lat']},{p['lon']},{name}", name, 'Map',
                                f"{p.get('label') or p['cls']} · {p['km']} km {p['dir']} of {out.get('nearby_of')}"))
    elif command == 'guide':
        if 'guides' in out:
            items = [source('listed', f"guide:{g['id']}", g.get('title'), 'Guides', g.get('short')) for g in out['guides']]
        else:
            items.append(source('read', f"guide:{out['id']}", out.get('title'), 'Guides', out.get('short') or out.get('intro')))
    elif command == 'ask':
        for s in out.get('sources') or []:
            kind = s.get('kind')
            if kind == 'place' and s.get('lat') is not None and s.get('lon') is not None:
                items.append(source('read', f"map:{s['lat']},{s['lon']},{s.get('title') or ''}", s.get('title'), 'Map', s.get('excerpt')))
            elif kind == 'guide' and s.get('doc_id'):
                items.append(source('read', f"guide:{s['doc_id']}", s.get('title'), 'Guides', s.get('excerpt')))
            elif s.get('doc_id'):
                sid, title = s['doc_id'], s.get('title')
                if kind == 'pdf' and s.get('page'):
                    sid, title = page_of(sid, title, s['page'])
                elif s.get('t') is not None:
                    t = int(s['t'])
                    sid, title = f'watch:{sid}:{t}', f'{title} ({t // 60}:{t % 60:02})'
                items.append(source('read', sid, title, s.get('encyclopedia') or s.get('publisher'), s.get('excerpt')))
    return [i for i in items if i['title']][:SOURCES_MOST]


def say_to(file, items):
    if not items:
        return
    try:   # added to, never rewritten: other commands of the same turn say theirs in the same file
        with open(file, 'a', encoding='utf-8') as f:
            f.write(''.join(json.dumps(i, ensure_ascii=False) + '\n' for i in items))
    except OSError:
        pass


def say_shown(command, out):
    """Say what a command's answer shows, where a harness asked. Never the reason a command fails."""
    file = os.environ.get('GHOST_SOURCES')
    if file:
        try:
            say_to(file, shown(command, out))
        except Exception:
            pass


DEFAULT_LIBRARY = True   # main(): False when --data or LASTBOOK_DATA named the library (the index service finds its own)


def meaning(S):
    """Where meaning-based search stands, honestly: whether it can answer now, and how much of the library it covers."""
    import retrieval
    index = S.INDEX
    index.refresh()
    try:
        client = retrieval.Recall()
        recall = {'installed': True, 'running': True, 'model': client.capabilities(timeout=2).get('source')}
    except retrieval.RecallUnavailable as e:
        recall = {'installed': retrieval.recall_installed(), 'running': False, 'error': str(e)}
    cov = index.coverage()
    same = bool(recall['running'] and index.source and recall.get('model') == index.source)
    if same and index.dim:   # the same model name with vectors of another width cannot be compared either
        try:
            recall['width'] = int(client.embed(['width'], timeout=5).shape[1])
            same = recall['width'] == index.dim
        except retrieval.RecallUnavailable as e:
            same, recall['error'] = False, str(e)
    indexing = index.indexing_now()
    state = ('indexing' if indexing else 'Recall not installed' if not recall['installed'] else 'waiting for Recall' if not recall['running']
             else 'idle')
    covered = cov['indexed'] + cov['no_text']
    out = {'ready': bool(same and cov['passages']),                # it can answer now, from what is indexed so far
           'complete': not cov['pending'] and not cov['failed'],   # every document that can be embedded is
           'coverage': round(covered / cov['total'], 3) if cov['total'] else 1.0,
           'state': state, 'recall': recall,
           'passages': cov['passages'], 'documents': cov['indexed'], 'documents_total': cov['total'],
           'pending': cov['pending'], 'failed': cov['failed'], 'no_text': cov['no_text']}
    if index.status.get('damaged'):
        out['damaged'] = True   # the index file cannot be read: the next `lastbook index` builds a new one
    return out


def nudge(S, m=None):
    """Documents wait to be embedded, Recall is there and nobody is indexing: ask the index service to (retrieval.kick),
    which costs this command nothing. Only the installed program, on the library the service would find (kick decides)."""
    import retrieval
    if not retrieval.recall_socket().exists():
        return False
    try:
        pending = m['pending'] if m else S.INDEX.coverage()['pending']
        return bool(pending and not S.INDEX.indexing_now() and retrieval.kick(DEFAULT_LIBRARY))
    except Exception:   # never the reason a command fails
        return False


def library_counts(S, zims=None):
    """Document counts for `status` and the `search --serve` ready line."""
    try:
        summary = json.loads((S.LIB / 'summary.json').read_text(encoding='utf-8'))
    except (OSError, ValueError):
        summary = {}
    if zims is None:
        zims = S.zim_names()
    return {'documents': summary.get('resources', len(S.catalog()['by_id'])), 'pdfs': summary.get('pdfs'),
            'pages': summary.get('pdf_pages'), 'web_pages': summary.get('web_pages'), 'videos': summary.get('videos'),
            'encyclopedias': len(zims)}


def status(S, a):
    from engine.setup import maps
    zims = S.zim_names()
    m = meaning(S)
    if m['state'] == 'idle' and nudge(S, m):
        m['index_service'] = 'started'
    import main as app_main
    return {'version': app_main.version(),
            'library': str(S.LIB), 'data': str(S.HERE),
            'counts': library_counts(S, zims=zims),
            'encyclopedias': zims,
            'meaning_search': m,
            'maps': maps.installed(S.HERE / 'derived' / 'geo'),
            **({'map_offer': offer['text']} if (offer := map_offer(S)) else {})}


def index(S, a):
    """Build the meaning-search index until nothing is pending (Index.build), then say where it stands. Progress goes to
    standard error, a JSON line about every half minute. `outcome`: complete; incomplete (some documents could not be
    read or embedded: `failed`); waiting for Recall or Recall not installed (nothing to embed with: not an error);
    indexing elsewhere (another process holds the indexer: it stands down); stopped (asked to: what is saved stays).
    --wait: seconds to keep asking a Recall that is running but not answering yet; --pause: seconds between two tries."""
    import signal
    ix = S.INDEX
    for sig in (signal.SIGTERM, signal.SIGINT):
        signal.signal(sig, lambda *_: ix.stop.set())   # ends after the batch in hand; nothing embedded is lost

    def report(st):
        print(json.dumps({'indexing': {k: st.get(k) for k in ('state', 'indexed', 'total', 'pending', 'failed', 'chunks', 'rate', 'doc')}}),
              file=sys.stderr, flush=True)
    out = ix.build(wait=a.wait, pause=a.pause, report=report)
    m = meaning(S)
    if out['outcome'] == 'waiting for Recall' and not m['recall']['installed']:
        out['outcome'] = 'Recall not installed'
    return {**out, 'meaning_search': m}


def open_route(S, a):
    """The window's route for a target: a route key as it is, or a document id (and page, or seconds into a video)."""
    target = a.target
    kind = target.split(':', 1)[0]
    if kind in ROUTES and ':' in target:
        return target if a.at is None else f'{target}:{a.at}'
    r = document(S, target)
    at = a.at or ''
    if at and not (at.isascii() and at.isdigit()):
        print(f'lastbook: open DOC_ID takes a page number (a video: seconds). Try: lastbook open {target} 1 --dry-run', file=sys.stderr)
        sys.exit(1)
    if r['kind'] == 'article':
        return 'wiki:' + r['path'].removeprefix('zim/')
    if r['kind'] == 'video':
        return f"watch:{r['id']}:{at or 0}"
    return f"read:{r['id']}:{at or 1}"


def open_window(S, a):
    route = open_route(S, a)
    program = os.environ.get('LASTBOOK_BIN') or '/usr/bin/lastbook'
    argv = [program, '--data', str(S.HERE)]
    if not a.dry_run:
        try:   # a window of its own, living on after this command
            subprocess.Popen(argv, env={**os.environ, 'LASTBOOK_OPEN': route}, start_new_session=True,
                             stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        except OSError as e:
            raise Failed(f'Could not start {program} ({e.strerror})') from None
    return {'route': route, 'opened': not a.dry_run, 'command': argv}


COMMANDS = {'search': search, 'read': read, 'page': page, 'transcript': transcript, 'place': place, 'guide': guide,
            'ask': ask, 'status': status, 'index': index, 'open': open_window}


def main(argv=None):
    ap = parser()
    a = ap.parse_args(argv)
    if a.command == 'search' and a.serve and a.query is not None:
        ap.error("search --serve takes its questions on standard input, one a line, not as an argument. Try: printf 'question\\n' | lastbook search --serve")
    if a.command == 'search' and not a.serve and a.query is None:
        ap.error('the following arguments are required: query. Try: lastbook search "<question>" --read')
    out = sys.stdout
    sys.stdout = sys.stderr   # whatever the engine prints stays out of the JSON
    global DEFAULT_LIBRARY
    DEFAULT_LIBRARY = not (a.data or os.environ.get('LASTBOOK_DATA'))
    try:
        try:
            data = library(a.data)
        except Failed:
            if a.command != 'index' or not DEFAULT_LIBRARY:
                raise
            # The index service runs at every login, with or without a library: nothing to do is not a failure.
            out.write(json.dumps({'outcome': 'no library'}) + '\n')
            out.flush()
            return 0
        S = engine(data)
        if a.command == 'search' and a.serve:
            return serve(S, a, out)
        if a.command == 'ask':
            return ask(S, a, out)
        result = COMMANDS[a.command](S, a)
    except Failed as e:
        print(f'lastbook: {e}', file=sys.stderr)
        return 1
    except Exception as e:   # one line, not a traceback: LASTBOOK_DEV shows where
        if os.environ.get('LASTBOOK_DEV'):
            raise
        print(f'lastbook: {a.command} failed ({type(e).__name__}: {e})', file=sys.stderr)
        return 1
    out.write(json.dumps(result, ensure_ascii=False) + '\n')
    out.flush()
    say_shown(a.command, result)
    return 0


if __name__ == '__main__':
    sys.exit(main())
