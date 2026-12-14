"""Looks inside a built lastbook-for-omarchy package and exits 1 if it holds what must not ship.

  python3 packaging/arch/scan_package.py lastbook-for-omarchy-<version>-<arch>.pkg.tar.zst

Refused: test code, model files,
/Users/... and /home/<name> paths, anything in content/ but the guides (gaps.json, topics/*.json), native code not built for the package's architecture, or that would not load on a machine with older libraries than
the one that built it (a library not named below, or a glibc above GLIBC), and in our own Python any network module outside the one way out (setup's downloader) and
the engine's request handler, which the app runs with no port, and retrieval.py's local (AF_UNIX) socket to Recall. roots.pem must be there: without it setup downloads nothing.
"""
import argparse
import ast
import re
import subprocess
import sys
import tempfile
from pathlib import Path

BAD_SEGMENTS = {'test', 'tests', 'testing', 'pytest', 'unittest', 'doctest', 'fixture', 'pypdfium2_cli'}
BAD_FILE = re.compile(r'(^|/)(test_[^/]*|[^/]*_test\.(py|pyc|so)|[^/]*_tests[^/]*\.so|[^/]*\.onnx|[^/]*\.gguf)$', re.I)
TEST_MARKERS = [b'TEST-STUB']
P = 'usr/lib/lastbook-for-omarchy/'
GUIDES = re.compile(r'^usr/lib/lastbook-for-omarchy/content/(gaps|topics/[^/]+)\.json$')   # all of content/ that ships
USER_PATH = re.compile(rb'/Users/[A-Za-z0-9._-]+|/home/(?!runner\b|user\b)[a-z_][a-z0-9_.-]*')   # one-letter names too
OUR_PY = re.compile(r'^usr/lib/lastbook-for-omarchy/(server|retrieval|encyclopedia|assistant)\.py$|^usr/lib/lastbook-for-omarchy/(app|engine)/.*\.py$')
FIRST_PARTY = re.compile(r'^usr/lib/lastbook-for-omarchy/(content|app|engine|setup)/|^usr/lib/lastbook-for-omarchy/[^/]+\.py$')
NET_MODULES = {'socket', 'ssl', 'http.client', 'urllib.request', 'http.server', 'socketserver', 'asyncio', 'ftplib', 'smtplib', 'xmlrpc', 'requests', 'urllib3'}
NET_ALLOWED = {
    P + 'engine/setup/download.py',   # setup's downloader: HTTPS to the allowlist, roots.pem only
    P + 'engine/setup/api.py',        # BaseHTTPRequestHandler for setup's routes, run the same way
    P + 'engine/library.py',          # http.server's handler base, the same
    P + 'retrieval.py',               # Recall's owner-only Unix socket (checked below: AF_UNIX only)
    P + 'assistant.py',               # local OpenAI-compatible model server (loopback by default, or user-configured URL)
}
ARCH = {'x86_64': 'X86-64', 'aarch64': 'AArch64'}
# The package is built once, against the newest libraries, and installed on machines whose libraries are older. A library
# whose name differs between the two, or a glibc symbol newer than theirs, loads where it was built and nowhere else. So
# a library may be linked only if it is named here, which is a decision: its name must be the same on every Omarchy
# ring. Not libssl or libcrypto (OpenSSL 3 and 4), and nothing of Poppler, whose libpoppler.so.N is renamed with each
# release: PDF pages are drawn by the PDFium the package ships.
GLIBC = (2, 43)   # the newest glibc a shipped file may need; raising it is a decision, checked against Omarchy's stable ring
LIBC = {'libc.so.6', 'libm.so.6', 'libgcc_s.so.1', 'ld-linux-x86-64.so.2', 'ld-linux-aarch64.so.1'}
# The window: GTK 4 and what it is made of, WebKitGTK 6, and SQLite (the map files). All in depends=(). PDFium is not
# linked: the window loads the wheel's libpdfium.so (PDFIUM) when a PDF is opened (native/src/pdf.rs).
WINDOW_LIBS = LIBC | {'libgtk-4.so.1', 'libgdk_pixbuf-2.0.so.0', 'libgraphene-1.0.so.0', 'libglib-2.0.so.0', 'libgobject-2.0.so.0', 'libgio-2.0.so.0',
                      'libcairo.so.2', 'libpango-1.0.so.0', 'libpangocairo-1.0.so.0', 'libwebkitgtk-6.0.so.4', 'libsqlite3.so.0'}
# The two wheels' native code (libzim's module and library, pypdfium2's libpdfium.so). libzim.so.9 is the wheel's own, shipped beside its module.
ZIM = 'usr/lib/lastbook-for-omarchy/lib/libzim/libzim.so.9'
PDFIUM = 'usr/lib/lastbook-for-omarchy/lib/pypdfium2_raw/libpdfium.so'
WHEEL_LIBS = LIBC | {'libstdc++.so.6', 'librt.so.1', 'libpthread.so.0', 'libzim.so.9'}
APP_ID = 'lastbook'   # the desktop entry's and the icon's name, as the window's app id (native/src/main.rs)
WINDOW = 'usr/bin/lastbook'
# The background indexer (packaging/systemd): its user service, the path unit that starts it when Recall appears, and the
# drop-in that has every login want them.
UNITS = ('usr/lib/systemd/user/lastbook-index.service', 'usr/lib/systemd/user/lastbook-index.path',
         'usr/lib/systemd/user/default.target.d/lastbook-index.conf')


def bad_name(name):
    parts = re.split(r'[./]', name)
    return sorted((set(parts) & BAD_SEGMENTS) | {p for p in parts if p.endswith('_tests') or p.startswith('test_')})


def net_imports(source):
    out = set()
    for node in ast.walk(ast.parse(source)):
        if isinstance(node, ast.Import):
            out |= {a.name for a in node.names}
        elif isinstance(node, ast.ImportFrom) and node.module:
            out.add(node.module)
    return sorted(m for m in out if m in NET_MODULES or m.split('.')[0] in {'requests', 'urllib3', 'xmlrpc'})


def link_problems(path, rel, allowed, glibc=GLIBC):
    """Why the ELF file at `path` (named `rel` in the package) would not load everywhere: each library it links that is
    not in `allowed`, and the glibc it needs when that is above `glibc`."""
    def readelf(flag):
        return subprocess.run(['readelf', flag, str(path)], capture_output=True, text=True, check=True).stdout
    out = [f'links a library the scan does not allow: {rel} -> {lib}'
           for lib in re.findall(r'\(NEEDED\)\s+Shared library: \[([^\]]+)\]', readelf('-d')) if lib not in allowed]
    needs = max((tuple(map(int, v.split('.'))) for v in re.findall(r'Name: GLIBC_(\d+(?:\.\d+)+)', readelf('-V'))), default=glibc)
    if needs > glibc:
        out.append(f'needs glibc {".".join(map(str, needs))}, above the {".".join(map(str, glibc))} the package may need: {rel}')
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('pkg', type=Path)
    a = ap.parse_args()
    problems, user_paths, net_report = [], {}, {}
    n_files = n_elf = 0
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        subprocess.run(['bsdtar', '-xf', str(a.pkg), '-C', str(root)], check=True)
        info = dict(line.split(' = ', 1) for line in (root / '.PKGINFO').read_text().splitlines() if ' = ' in line)
        print({k: info.get(k) for k in ('pkgname', 'pkgver', 'arch', 'size')})
        machine = ARCH[info['arch']]
        # Everything but pacman's own metadata at the top of the archive; a dot-file anywhere else is checked like any file.
        packaged = {p.relative_to(root).as_posix() for p in root.rglob('*') if p.is_file() or p.is_symlink()} \
            - {'.PKGINFO', '.MTREE', '.BUILDINFO', '.INSTALL', '.CHANGELOG'}
        for rel in sorted(packaged):
            p = root / rel
            if p.is_symlink():
                target = p.readlink().as_posix()
                if target.startswith('/') or '..' in target:
                    problems.append(f'symlink out of the package: {rel} -> {target}')
                continue
            n_files += 1
            if not (rel.startswith((P, 'usr/share/licenses/lastbook-for-omarchy/')) or rel in (WINDOW, f'usr/share/applications/{APP_ID}.desktop', *UNITS)
                    or re.fullmatch(rf'usr/share/icons/hicolor/\d+x\d+/apps/{re.escape(APP_ID)}\.png', rel)):
                problems.append(f'file outside the places the package owns: {rel}')
            if bad_name(rel.removeprefix(P)) or BAD_FILE.search(rel) or (rel.startswith(P + 'content/') and not GUIDES.search(rel)):
                problems.append(f'file not allowed: {rel}')
            data = p.read_bytes()
            for m in TEST_MARKERS:
                if m in data:
                    problems.append(f'test marker {m.decode()} in {rel}')
            for u in set(USER_PATH.findall(data)):
                user_paths.setdefault(u.decode('ascii', 'replace'), []).append(rel)
            if OUR_PY.search(rel):
                mods = net_imports(data.decode('utf-8'))
                if mods:
                    net_report[rel] = mods
                    if rel not in NET_ALLOWED:
                        problems.append(f'network module in {rel}: {mods}')
                    elif rel == P + 'retrieval.py' and (b'AF_INET' in data or b'AF_UNIX' not in data or mods != ['socket']):
                        problems.append(f'retrieval.py may only open the local socket to Recall: {mods}')
            if data[:4] == b'\x7fELF':
                n_elf += 1
                head = subprocess.run(['readelf', '-h', str(p)], capture_output=True, text=True).stdout
                if machine not in head:
                    problems.append(f'not {machine}: {rel}')
                # Native code ships in two places only; anywhere else it may link nothing.
                problems += link_problems(p, rel, WINDOW_LIBS if rel == WINDOW else WHEEL_LIBS if rel.startswith(P + 'lib/') else set())
        for u, where in user_paths.items():
            if u.startswith('/Users/') or any(FIRST_PARTY.search(w) or w == WINDOW for w in where):
                problems.append(f'path of a person\'s folder {u} in {where[:3]}')
        for need in [P + f for f in ('engine/setup/roots.pem', 'app/engine_pipe.py', 'app/main.py', 'app/bridge.py', 'app/cli.py', 'setup/manifest-v1.json',
                                      'VERSION', 'encyclopedia.py', 'assistant.py', 'server.py')] + [ZIM, PDFIUM, WINDOW, f'usr/share/applications/{APP_ID}.desktop']:
            if need not in packaged:
                problems.append(f'missing from the package: {need}')
        if WINDOW in packaged and (root / WINDOW).read_bytes()[:4] != b'\x7fELF':
            problems.append(f'{WINDOW} is not the native window (not an ELF program)')
    print(f'files {n_files}, native binaries {n_elf}')
    print(f'network modules in our Python (allowed there): {net_report or "none"}')
    print(f'home-folder strings: { {u: w[:3] for u, w in user_paths.items()} or "none"}')
    for line in problems:
        print('PROBLEM:', line)
    print('SCAN FAILED' if problems else 'SCAN PASSED')
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main())
