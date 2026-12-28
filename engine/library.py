"""The base of the engine's request Handler (server.py subclasses it), and the rules for what in the library may be read.

Files are served only from the library's served folders, judged by where a path really leads; encyclopedias (ZIM) are read
through libzim and searched by their own indexes; of a video, only the piece asked for by Range is read (app/bridge.py asks
for its start, and the window plays the library's videos from disk). Nothing here opens a port: app/bridge.py runs the
Handler over in-memory streams.
"""
import os, threading
from pathlib import Path

from engine.paths import LIB as ROOT
CLIENT_GONE=(BrokenPipeError,ConnectionResetError,ConnectionAbortedError,TimeoutError)
# The library folders a file may be served from. One may itself be a link to another disk (videos-external).
SERVED_FOLDERS=('documents','pages','videos','videos-external','transcripts','metadata/videos','courses','collections','assets')

def parts_below(real,root):
 """The path parts of real below root, or None when real is not inside root."""
 root=str(root)
 if real==root:return ()
 prefix=root.rstrip(os.sep)+os.sep
 return tuple(real[len(prefix):].split(os.sep)) if real.startswith(prefix) else None

def name_refused(parts):
 """The file name itself: hidden files, sign-in files, and yt-dlp's .info.json, which can hold request headers."""
 name=parts[-1].lower() if parts else ''
 return name.startswith(('.','video-auth')) or 'cookie' in name or name.endswith('.info.json')

def folder_refused(parts):
 """parts: below the library's top. Hidden folders stay out everywhere. These four names are the library's own working folders;
 inside a served folder they are just names (a course has a page called tools), and what is served is decided by being there."""
 parts=[x.lower() for x in parts]
 if any(x.startswith('.') for x in parts):return True
 if any('/'.join(parts).startswith(f+'/') for f in SERVED_FOLDERS):return False
 return any(x in ('tools','logs','work','runtime') for x in parts)

def parts_refused(parts,folders=False):
 """Run on what a path really resolves to: a link can end at "x.info.json:s", which the name check alone would pass."""
 return name_refused(parts) or (folders and folder_refused(parts))

def confined_file(root,rel,extra_folders=()):
 """Resolve a library-relative file path strictly inside `root` (SERVED_FOLDERS + extra_folders), refusing path
 traversal, escaping symlinks, hard links, hidden names, and auth/cookie metadata. Returns a Path or None."""
 if not rel or not isinstance(rel,str) or '\0' in rel or '\\' in rel:return None
 p=Path(rel)
 if p.is_absolute() or not p.parts or any(part in ('','.', '..') for part in p.parts):return None
 asked=p.parts
 if parts_refused(asked,True):return None
 allowed=SERVED_FOLDERS+tuple(extra_folders)
 asked_lower='/'.join(x.lower() for x in asked)
 if not any(asked_lower.startswith(f+'/') for f in allowed):return None
 full=Path(root)/p
 try:
  st=os.stat(full)
  if not os.path.isfile(full) or st.st_nlink>1:return None
  real=os.path.realpath(full)
  for folder in allowed:
   parts=parts_below(real,os.path.realpath(Path(root)/folder))
   if parts is not None:
    return None if parts_refused((*folder.split('/'),*parts),True) else Path(real)
 except (OSError,ValueError):return None
 return None

def zim_file(name):
 """The file behind a /zim/<name>/ address, after the same checks as any other file; ValueError if refused."""
 if not name or '\0' in name or Path(name).name!=name:raise ValueError('Invalid collection')
 path=ROOT/'collections'/name
 real=os.path.realpath(path);parts=parts_below(real,os.path.realpath(ROOT/'collections'))
 if parts is None or parts_refused(parts) or not real.lower().endswith('.zim'):raise ValueError('Invalid collection')
 return path

def follow(entry):
 """The entry a redirect ends at (main_entry is usually one, whose own path 'mainPage' cannot be looked up)."""
 for _ in range(8):
  if not entry.is_redirect:break
  entry=entry.get_redirect_entry()
 return entry

def zim_main_path(arc):return follow(arc.main_entry).path

DB=ROOT/'search.sqlite'
ZIMS={};ZIM_LOCK=threading.Lock()
def open_zim(name):
 """The open archive for collections/<name>, opened once and shared by the reader and search. The caller has checked the name (zim_file, or the catalog)."""
 from libzim.reader import Archive
 with ZIM_LOCK:
  if name not in ZIMS:ZIMS[name]=Archive(ROOT/'collections'/name)
  return ZIMS[name]


def _build_handler():
 import http.server, json, mimetypes, re, urllib.parse
 class Handler(http.server.SimpleHTTPRequestHandler):
  # The system's MIME table can call .js text/plain: these types are told to the window as they are, whatever it says.
  extensions_map={**http.server.SimpleHTTPRequestHandler.extensions_map,'.js':'text/javascript','.mjs':'text/javascript','.css':'text/css','.svg':'image/svg+xml'}
  @staticmethod
  def _root_dir():return str(ROOT)
  def __init__(self,*args,**kwargs):super().__init__(*args,directory=str(ROOT),**kwargs)
  def log_message(self,*args):pass
  def file_ok(self,path,folders=False):
   """May this translated path be read, judged by where it really leads? Links and junctions leaving the allowed places are refused."""
   try:
    if os.path.isfile(path) and os.stat(path).st_nlink>1:return False  # a hard link looks like an ordinary file at an ordinary path, so the real-path checks below cannot see where else it lives
    asked=parts_below(os.path.abspath(path),ROOT)
    if asked is None or parts_refused(asked,folders):return False
    real=os.path.realpath(path)
    for folder in SERVED_FOLDERS:
     parts=parts_below(real,os.path.realpath(ROOT/folder))
     if parts is not None:return not parts_refused((*folder.split('/'),*parts),folders)
    parts=parts_below(real,os.path.realpath(ROOT))
    if parts is None or parts_refused(parts,folders):return False
    return parts in ((),('reader.css',))  # outside the served folders: only the library's top and its reader.css
   except (OSError,ValueError):return False
  def send_head(self):
   path=self.translate_path(self.path)
   if not self.file_ok(path,folders=True):
    self.send_error(404);return None
   if os.path.isdir(path):  # the base class would serve a folder's index file without asking
    for index in ('index.html','index.htm'):
     if os.path.exists(os.path.join(path,index)) and not self.file_ok(os.path.join(path,index),folders=True):
      self.send_error(404);return None
   return super().send_head()
  def send_data(self,data,mime='application/json',status=200):
   self.send_response(status);self.send_header('Content-Type',mime);self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
  def send_json(self,obj,status=200):self.send_data(json.dumps(obj,separators=(',',':')).encode(),status=status)
  def do_GET(self):
   url=urllib.parse.urlsplit(self.path)
   if url.path.startswith('/zim/'):
    try:
     parts=url.path.split('/',3);name=urllib.parse.unquote(parts[2]);entrypath=urllib.parse.unquote(parts[3]) if len(parts)>3 else ''
     zim_file(name);arc=open_zim(name)
     if not entrypath:
      self.send_response(302);self.send_header('Location','/zim/'+urllib.parse.quote(name)+'/'+urllib.parse.quote(zim_main_path(arc),safe='/'));self.end_headers();return
     entry=arc.get_entry_by_path(entrypath);item=entry.get_item()
     self.send_data(bytes(item.content),item.mimetype);return
    except CLIENT_GONE:return
    except Exception:self.send_data(b'Not found','text/plain; charset=utf-8',404);return  # libzim's own messages carry the full file path
   if self.headers.get('Range') and url.path.lower().endswith(('.mp4','.webm','.mkv')):
    path=Path(self.translate_path(url.path))
    if not self.file_ok(path,folders=True):
     self.send_error(404);return
    try:
     size=path.stat().st_size;m=re.match(r'bytes=(\d+)-(\d*)',self.headers['Range'])
     if not m:raise ValueError('Bad range')
     start=int(m.group(1));end=min(int(m.group(2)) if m.group(2) else size-1,size-1)
     if start>end:raise ValueError('Bad range')
     self.send_response(206);self.send_header('Content-Type',mimetypes.guess_type(path)[0] or 'video/mp4');self.send_header('Accept-Ranges','bytes');self.send_header('Content-Range',f'bytes {start}-{end}/{size}');self.send_header('Content-Length',str(end-start+1));self.end_headers()
     with path.open('rb') as f:
      f.seek(start);left=end-start+1
      while left:
       b=f.read(min(left,1024**2))
       if not b:break
       self.wfile.write(b);left-=len(b)
    except CLIENT_GONE:pass
    except Exception:self.send_error(416)
    return
   super().do_GET()
 return Handler


def __getattr__(name):
 if name == 'Handler':
  globals()['Handler'] = h = _build_handler()
  return h
 raise AttributeError(f'module {__name__!r} has no attribute {name!r}')
