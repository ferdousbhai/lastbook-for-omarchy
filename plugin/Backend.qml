import Quickshell
import Quickshell.Io
import QtQuick

// The panel's only way to the library: the `lastbook` command, which prints one JSON value, reads this computer's
// files and never reaches the network. One question is asked at a time; a search asked for while one runs waits, and
// only the newest waits. Nothing runs while the panel is closed, and there is no timer but the one that stops a
// command that hangs.
//
// Searches go to one `lastbook search --serve` kept while the panel is open (Lastbook 1.5.2 on): it loads the library
// once, takes a question a line on its standard input and answers each with a line, so an answer takes the search's
// time and not the engine's start again. It is stopped when the panel closes. A lastbook without that mode (1.5.1 and
// older) ends at once without saying it is ready, and one that dies or says something that is no answer is stopped:
// from then until the panel is next opened each question is its own `lastbook search` command, as before.
//
// What a command prints is other people's text (titles and passages of downloaded manuals and encyclopedias):
// it is kept here as bounded plain strings, never as markup, and the only values that go back to a command are the
// typed question and a document id, each one whole argument, the id only when it has the shape of one.
Item {
  id: backend
  visible: false

  // The command. A name is looked up in PATH; the checks give a stand-in's path.
  property string program: "lastbook"

  // "checking" (no answer yet), "missing" (no such command), "nolibrary" (the command says there is no library to
  // read: not set up, still downloading, or its disk is away), "ready", or "error" (a search failed).
  property string phase: "checking"
  // The command's own line about a failure, shortened: English, as its diagnostics are.
  property string detail: ""
  property bool tookTooLong: false
  // How many documents the library holds, or -1 when the command did not say.
  property int documents: -1

  property var results: []
  // The question `results` answers, and whether one is being answered now.
  property string answered: ""
  property bool searching: false
  // The command matched by words alone (search by meaning is not there).
  property bool wordsOnly: false

  readonly property int maxResults: 8
  readonly property int maxOutput: 1048576
  // How long a command may take before it is stopped.
  property int patience: 20000

  // What runs now ("", "status" or "search") and what runs next (null, or {kind, query}).
  property string current: ""
  property string currentQuery: ""
  // Whether the search in hand was written to the server ("server") or is a command of its own ("command").
  property string via: ""
  // The panel is open: only then is a server started.
  property bool wanted: false
  // The server: whether its process is there, has said it is ready, and has been told to stop.
  property bool serving: false
  property bool ready: false
  property bool stopping: false
  // No server until the panel is next opened: this lastbook has none, or its server failed.
  property bool serveOff: false
  // First line of stderr from the server (used to surface missing-library diagnostics without a second process).
  property string serverErr: ""
  // Whether to fall back to `lastbook status` once an unready server stops (older binary, babble, timeout).
  property bool checkAfterStop: false
  // A search queued while falling back from an unready server to `status`, restored once `status` says ready.
  property var pendingSearch: null
  property var waiting: null
  property bool exited: true
  property bool drained: true
  property int exitCode: 0

  // One line of plain text, at most `limit` characters: no line breaks, control characters or direction overrides.
  function plain(value: var, limit: int): string {
    if (typeof value !== "string") return ""
    var text = backend.cleanQuery(value)
    return text.length > limit ? text.slice(0, limit - 1).trim() + "…" : text
  }
  // One line of plain query text: no line breaks, control characters or direction overrides.
  function cleanQuery(value: var): string {
    if (typeof value !== "string") return ""
    return value.replace(/[\u0000-\u001f\u007f-\u009f\u2028\u2029\u202a-\u202e\u2066-\u2069]+/g, " ").replace(/\s+/g, " ").trim()
  }
  function whole(value: var, limit: int): int {
    return typeof value === "number" && isFinite(value) && value >= 0 && value <= limit ? Math.floor(value) : -1
  }
  // A document id as the library writes them (`safe-water`, `video-abc`, `zim:file.zim/Article`): it starts with a
  // letter or a digit, so it can never be read as an option, and holds no control character.
  function documentId(value: var): string {
    return typeof value === "string" && /^[A-Za-z0-9][^\u0000-\u001f\u007f]{0,399}$/.test(value) ? value : ""
  }
  function result(hit: var): var {
    if (!hit || typeof hit !== "object") return null
    var id = backend.documentId(hit.doc_id)
    var title = backend.plain(hit.title, 160)
    if (id === "" || title === "") return null
    var kind = hit.kind === "video" ? "video" : hit.kind === "article" ? "article" : hit.kind === "pdf" ? "manual" : "page"
    return {
      id: id,
      kind: kind,
      title: title,
      collection: backend.plain(kind === "article" && typeof hit.encyclopedia === "string" ? hit.encyclopedia : hit.publisher, 80),
      section: kind === "article" ? backend.plain(hit.section, 80) : "",
      page: kind === "manual" ? backend.whole(hit.page, 100000) : -1,
      seconds: kind === "video" ? backend.whole(hit.t, 864000) : -1,
      snippet: backend.plain(hit.excerpt, 240)
    }
  }

  // Starts `lastbook search --serve` directly on panel open (its ready line carries library counts, avoiding a
  // second Python startup for `lastbook status`). Falls back to `lastbook status` only if the server is refused
  // or fails before becoming ready (e.g. pre-1.5.2 binaries).
  function check() {
    backend.wanted = true
    backend.serveOff = false
    backend.tookTooLong = false
    backend.checkAfterStop = false
    if (backend.serving && backend.ready && !backend.stopping) {
      backend.phase = "ready"
      backend.detail = ""
      backend.pump()
      return
    }
    if (backend.phase !== "ready") backend.phase = "checking"
    if (!backend.serving) backend.startServer()
  }
  function search(text: string) {
    var query = backend.cleanQuery(text)
    if (query === "") {
      backend.results = []
      backend.answered = ""
      backend.searching = false
      backend.wordsOnly = false
      if (backend.waiting && backend.waiting.kind === "search") backend.waiting = null
      backend.pendingSearch = null
      if (backend.phase === "error") backend.phase = "ready"
      return
    }
    if (backend.phase === "missing" || backend.phase === "nolibrary") return
    backend.searching = true
    backend.ask({kind: "search", query: query})
  }
  function ask(request: var) {
    // A status still to run is not dropped for a search: it is what says whether there is a library at all.
    if (backend.waiting && backend.waiting.kind === "status" && request.kind === "search") return
    backend.waiting = request
    backend.pump()
  }
  // `sh -c 'exec "$0" "$@"'` only so that a command that is not installed is an exit status (127) and not a
  // process that never starts. The script is fixed, and every value is an argument of its own.
  function command(args: var): var {
    return ["/bin/sh", "-c", "exec \"$0\" \"$@\"", backend.program].concat(args)
  }
  function pump() {
    if (runner.running || !backend.exited || !backend.drained || backend.current !== "" || backend.waiting === null) return
    var request = backend.waiting
    if (request.kind === "search" && backend.wanted && !backend.serveOff) {
      // The server's: it is started if it is not there (left idle, it ends by itself), and asked once it is ready.
      // The question is a line of its input, never an argument: plain() left it no line break.
      if (!backend.serving) {
        backend.startServer()
        return
      }
      if (!backend.ready || backend.stopping) return
      backend.waiting = null
      backend.current = "search"
      backend.currentQuery = request.query
      backend.via = "server"
      backend.tookTooLong = false
      patienceTimer.restart()
      server.write(request.query + "\n")
      return
    }
    backend.waiting = null
    backend.current = request.kind
    backend.currentQuery = request.query
    backend.via = "command"
    backend.exited = false
    backend.drained = false
    backend.tookTooLong = false
    // The question is its own argument, after `--`.
    runner.command = backend.command(request.kind === "status" ? ["status"]
      : ["search", "--limit", String(backend.maxResults), "--", request.query])
    runner.running = true
  }
  // The panel closed: nothing waits, the server is stopped, and a command that still runs is let finish (it is
  // reading, and its answer is dropped).
  function cancel() {
    backend.wanted = false
    backend.waiting = null
    backend.pendingSearch = null
    backend.searching = false
    backend.checkAfterStop = false
    if (backend.current === "search" && backend.via === "server") {
      backend.current = ""
      patienceTimer.stop()
    }
    backend.stopServer()
  }

  function startServer() {
    if (backend.serving || backend.serveOff || !backend.wanted) return
    backend.serving = true
    backend.ready = false
    backend.stopping = false
    backend.serverErr = ""
    server.command = backend.command(["search", "--serve", "--limit", String(backend.maxResults)])
    server.running = true
    if (!runner.running) patienceTimer.restart()
  }
  function stopServer() {
    if (!backend.serving || backend.stopping) return
    backend.stopping = true
    server.running = false
  }
  // The question the server was asked and will not answer waits again, unless a newer one does.
  function takeBack() {
    if (backend.current !== "search" || backend.via !== "server") return
    if (backend.waiting === null) backend.waiting = {kind: "search", query: backend.currentQuery}
    backend.current = ""
    patienceTimer.stop()
  }
  // The server said something that is no answer to what it was asked: it is stopped, and not started again until the
  // panel is next opened.
  function distrust() {
    backend.serveOff = true
    if (!backend.ready && backend.phase !== "ready") backend.checkAfterStop = true
    backend.takeBack()
    backend.stopServer()
  }
  // A line from the server: that it is ready, or the answer to the one question in hand, which says which it answers.
  function heard(line: string) {
    if (backend.stopping) return
    var reply = backend.parse(line)
    if (!backend.ready) {
      if (reply && reply.serving === "search") {
        backend.ready = true
        if (reply.counts && typeof reply.counts === "object") {
          backend.documents = backend.whole(reply.counts.documents, 100000000)
        }
        backend.phase = "ready"
        backend.detail = ""
        if (!runner.running) patienceTimer.stop()
        backend.pump()
      } else {
        backend.distrust()
      }
      return
    }
    if (backend.current !== "search" || backend.via !== "server" || !reply || reply.query !== backend.currentQuery) {
      backend.distrust()
      return
    }
    var query = backend.currentQuery
    backend.current = ""
    patienceTimer.stop()
    backend.answer(reply, query, backend.plain(reply.error, 200))
    Qt.callLater(backend.pump)
  }
  function serverEnded(code: int) {
    var asked = backend.stopping
    var was = backend.ready
    var said = backend.plain(backend.serverErr.slice(0, 2000).replace(/^lastbook: /, ""), 200)
    var fallbackStatus = backend.checkAfterStop
    backend.checkAfterStop = false
    backend.serving = false
    backend.ready = false
    backend.stopping = false
    backend.serverErr = ""
    if (!asked) {
      if (!was && (code === 127 || code === 126)) {
        backend.serveOff = true
        if (!runner.running) patienceTimer.stop()
        backend.phase = "missing"
        backend.settle("")
        return
      }
      // It ended by itself. Before it was ready: this lastbook has no such mode, or it could not start. With a
      // question in hand: it died. Either way each question is a command from here on, that one first. One that
      // ended with nothing asked of it was left idle, and the next question starts another.
      if (!was || (backend.current === "search" && backend.via === "server")) backend.serveOff = true
      if (!was && !runner.running) patienceTimer.stop()
      backend.takeBack()
      if (!was && backend.phase !== "ready") {
        if (/^(No library yet|The library folder )/.test(said)) {
          backend.phase = "nolibrary"
          backend.settle(said)
          return
        }
        fallbackStatus = true
      }
    }
    if (fallbackStatus && backend.wanted && backend.phase !== "ready") {
      if (backend.waiting && backend.waiting.kind === "search") backend.pendingSearch = backend.waiting
      backend.ask({kind: "status", query: ""})
    } else {
      Qt.callLater(backend.pump)
    }
  }

  // Shows a result in Lastbook's own window, at its page or its moment. Arguments, never a command line.
  function open(hit: var) {
    var id = backend.documentId(hit ? hit.id : "")
    if (id === "") return
    var argv = [backend.program, "open", "--", id]
    if (hit.page > 0) argv.push(String(hit.page))
    else if (hit.seconds >= 0) argv.push(String(hit.seconds))
    Quickshell.execDetached(argv)
  }
  // Lastbook's window, which sets a library up and shows a download's progress.
  function openApp() {
    Quickshell.execDetached([backend.program])
  }

  function finish() {
    if (!backend.exited || !backend.drained) return
    var kind = backend.current
    var query = backend.currentQuery
    var code = backend.exitCode
    var output = String(out.text || "")
    var said = backend.plain(String(err.text || "").slice(0, 2000).split("\n")[0].replace(/^lastbook: /, ""), 200)
    backend.current = ""
    patienceTimer.stop()
    if (backend.serving && !backend.ready) patienceTimer.restart()
    if (code === 127 || code === 126) {
      backend.phase = "missing"
      backend.settle("")
    } else if (kind === "status") {
      let status = code === 0 ? backend.parse(output) : null
      if (status && typeof status.counts === "object" && status.counts !== null) {
        backend.documents = backend.whole(status.counts.documents, 100000000)
        backend.phase = "ready"
        backend.detail = ""
        if (backend.pendingSearch !== null) {
          if (backend.waiting === null) backend.waiting = backend.pendingSearch
          backend.pendingSearch = null
        }
        // There is a library: the server loads it while the question is still being typed.
        backend.startServer()
      } else {
        // A command that had to be stopped says nothing about the library.
        backend.phase = backend.tookTooLong ? "error" : "nolibrary"
        backend.settle(said)
      }
    } else if (kind === "search") {
      backend.answer(code === 0 ? backend.parse(output) : null, query, said)
    }
    Qt.callLater(backend.pump)
  }
  // What a search said, from its own command or from the server: results, or a failure with the line said of it.
  function answer(reply: var, query: string, said: string) {
    // An answer to a question that has since been replaced is dropped: the newer one is about to be asked.
    if (backend.waiting !== null && backend.waiting.kind === "search") return
    if (reply && Array.isArray(reply.results)) {
      let kept = []
      for (let i = 0; i < reply.results.length && kept.length < backend.maxResults; i++) {
        let hit = backend.result(reply.results[i])
        if (hit) kept.push(hit)
      }
      backend.results = kept
      backend.answered = query
      backend.wordsOnly = typeof reply.note === "string" && reply.note.length > 0
      backend.searching = false
      backend.phase = "ready"
      backend.detail = ""
    } else {
      // The library may have gone since the panel opened (its disk, a reinstall): the next opening asks again.
      backend.phase = "error"
      backend.settle(said)
    }
  }
  function settle(said: string) {
    backend.detail = said
    backend.results = []
    backend.answered = ""
    backend.searching = false
    backend.wordsOnly = false
    if (backend.phase === "missing" || backend.phase === "nolibrary") {
      backend.waiting = null
      backend.pendingSearch = null
    }
  }
  function parse(output: string): var {
    if (output.length === 0 || output.length > backend.maxOutput) return null
    try {
      let value = JSON.parse(output)
      return value && typeof value === "object" ? value : null
    } catch (error) {
      return null
    }
  }

  Process {
    id: runner
    stdout: StdioCollector {
      id: out
      onStreamFinished: { backend.drained = true; backend.finish() }
    }
    stderr: StdioCollector { id: err }
    onStarted: patienceTimer.restart()
    onExited: function(exitCode, exitStatus) {
      backend.exitCode = backend.tookTooLong ? 1 : exitCode
      backend.exited = true
      backend.finish()
    }
  }

  // The long-lived search. What it prints is read a line at a time; only the first line of stderr is kept in case
  // startup fails before the ready line (e.g. missing library).
  Process {
    id: server
    stdinEnabled: true
    stdout: SplitParser { onRead: data => backend.heard(data) }
    stderr: SplitParser { onRead: data => { if (backend.serverErr === "" && data.length > 0) backend.serverErr = data } }
    onExited: function(exitCode, exitStatus) { backend.serverEnded(exitCode) }
  }

  // Not a poll: it runs once, only while a command or a question does, and stops one that hangs.
  Timer {
    id: patienceTimer
    interval: backend.patience
    onTriggered: {
      if (runner.running) {
        backend.tookTooLong = true
        runner.signal(15)
      } else if (backend.serving && !backend.ready) {
        // A server that does not get ready: stopped, and fall back to status/commands.
        backend.serveOff = true
        if (backend.phase !== "ready") backend.checkAfterStop = true
        backend.stopServer()
      } else if (backend.current === "search" && backend.via === "server") {
        // A question the server does not answer: it is stopped, and the search is said to have taken too long.
        let stale = backend.waiting !== null && backend.waiting.kind === "search"
        backend.current = ""
        backend.stopServer()
        if (!stale) {
          backend.tookTooLong = true
          backend.phase = "error"
          backend.settle("")
        }
      }
    }
  }
}
