import QtQuick
import QtTest
import Quickshell

// Loads the plugin's real PanelCard, Backend and Widget in an ordinary window, with tests/plugin/fake-lastbook
// standing in for the `lastbook` command, and drives one scene with real key events: tests/plugin_test.sh runs every
// scene offscreen and fails on a wrong result or on any warning the plugin's QML logs. The panel's own layer-shell
// window (SearchPanel.qml) cannot be made offscreen, which is why what it shows lives in PanelCard.
//
// Environment: LASTBOOK_PLUGIN (the plugin folder), LASTBOOK_PROGRAM (the command to run), LASTBOOK_SCENE, and
// LASTBOOK_SHOT (optional: where to save a picture of the scene's last state).
ShellRoot {
  id: root
  readonly property string plugin: Quickshell.env("LASTBOOK_PLUGIN")
  readonly property string program: Quickshell.env("LASTBOOK_PROGRAM")
  readonly property string scene: Quickshell.env("LASTBOOK_SCENE")
  readonly property string shot: Quickshell.env("LASTBOOK_SHOT") || ""
  property var backend: null
  property var card: null
  property var widget: null
  property int closes: 0
  property var ran: []
  property var steps: []
  property int at: 0
  property int waited: 0
  readonly property string markup: "<img src=\"https://example.invalid/t.png\"><b>Bold</b> &amp; <a href=\"file:///etc/passwd\">link</a>"

  function fail(message) {
    console.log("HARNESS_FAIL " + root.scene + ": " + message)
    Qt.quit()
  }
  function equal(actual, expected, what) {
    if (JSON.stringify(actual) !== JSON.stringify(expected))
      throw new Error(what + ": expected " + JSON.stringify(expected) + ", got " + JSON.stringify(actual))
  }
  function find(name, from) {
    var item = from || root.card
    if (item.objectName === name) return item
    var children = item.children || []
    for (var i = 0; i < children.length; i++) {
      var found = root.find(name, children[i])
      if (found) return found
    }
    return null
  }
  function text(name) {
    var item = root.find(name)
    if (!item) throw new Error("nothing is named " + name)
    return item.text
  }
  // Every text the card holds, whatever it says, is drawn as plain text: none reads its words as markup.
  function allPlain(item) {
    if (item.textFormat !== undefined && item.textFormat !== Text.PlainText)
      throw new Error("a text that is not plain: " + JSON.stringify(String(item.text).slice(0, 60)))
    var children = item.children || []
    for (var i = 0; i < children.length; i++) root.allPlain(children[i])
  }
  function press(key, modifiers) { events.keyClick(key, modifiers || Qt.NoModifier, -1) }
  function type(characters) {
    for (var i = 0; i < characters.length; i++) events.keyClickChar(characters.charAt(i), Qt.NoModifier, -1)
  }

  // A scene is a list of steps: `run` does something and checks its result at once, `until` waits for the panel to
  // catch up (the command's answer, the pause after typing) and fails the scene if it never does.
  function next() {
    if (root.at >= root.steps.length) return root.finish()
    var step = root.steps[root.at]
    try {
      if (step.until) {
        if (!step.until()) {
          if (++root.waited > 160) return root.fail("still waiting for: " + step.what)
          return tick.restart()
        }
      } else {
        step.run()
      }
    } catch (error) {
      return root.fail(String(error.message || error))
    }
    root.at++
    root.waited = 0
    Qt.callLater(root.next)
  }
  function finish() {
    if (root.shot === "") {
      console.log("HARNESS_OK " + root.scene)
      return Qt.quit()
    }
    host.grabToImage(function(result) {
      result.saveToFile(root.shot)
      console.log("HARNESS_OK " + root.scene)
      Qt.quit()
    })
  }

  function present() { return {run: function() { root.card.present() }} }
  function phase(name) { return {until: function() { return root.backend.phase === name }, what: "the library to be " + name} }
  function view(name) { return {until: function() { return root.card.view === name }, what: "the view " + name} }
  function answered(query) { return {until: function() { return root.backend.answered === query && !root.backend.searching }, what: "the answer to " + query} }
  function server(up) { return {until: function() { return root.backend.serving === up && root.backend.ready === up }, what: "the server to be " + (up ? "ready" : "gone")} }
  function ask(query) { return {run: function() { root.card.queryText = query }} }
  function pause(ticks) { var n = 0; return {until: function() { return ++n > ticks }, what: "a pause"} }

  readonly property var scenes: ({
    // Typing searches once it pauses; each row has its title, where it comes from and a passage; the arrows move
    // and stop at the ends; Enter opens the selected one and closes the panel.
    "list": [
      root.present(), root.phase("ready"),
      {run: function() {
        root.equal(root.text("lastbookStatus"), "314 documents on this computer", "what the library holds")
        root.equal(root.text("lastbookEmptyTitle"), "Ask the library", "before a question")
        root.type("treat a burn")
        root.equal(root.backend.searching, false, "nothing is asked while typing")
      }},
      root.answered("treat a burn"),
      {run: function() {
        root.equal(root.card.view, "list", "the view")
        root.equal(root.text("lastbookStatus"), "3 results", "count")
        root.equal(root.text("lastbookTitle0"), "First aid field guide", "a manual's title")
        root.equal(root.text("lastbookSource0"), "Field Press · page 12", "a manual's source")
        root.equal(root.text("lastbookSnippet0"), "Cool the burn under cool running water for at least twenty minutes. Do not use ice, butter or ointments.", "a passage")
        root.equal(root.text("lastbookSource1"), "Trail School · at 3:05", "a video's source")
        root.equal(root.text("lastbookSource2"), "Pocket Medical Encyclopedia · Treatment", "an article's source")
        root.equal(root.find("lastbookWordsOnly").visible, false, "no note when meaning search answered")
        root.press(Qt.Key_Up)
        root.equal(root.card.selected, 0, "selection stops at the top")
        for (var i = 0; i < 5; i++) root.press(Qt.Key_Down)
        root.equal(root.card.selected, 2, "selection stops at the end")
        root.press(Qt.Key_Up)
        root.equal(root.card.selected, 1, "Up")
        root.press(Qt.Key_Return)
        root.equal(root.closes, 1, "Enter closes the panel")
      }},
      root.pause(6)
    ],
    "plain-text": [
      root.present(), root.phase("ready"),
      {run: function() { root.equal(root.backend.plain(" a\n b\u202e ", 10), "a b", "one line, no direction override") }}
    ],
    "words-only": [
      root.present(), root.phase("ready"),
      {run: function() { root.type("words") }},
      root.answered("words"),
      {run: function() {
        root.equal(root.find("lastbookWordsOnly").visible, true, "the note shows")
        root.equal(root.text("lastbookWordsOnly"), "Matched by words only", "the note")
      }}
    ],
    "no-match": [
      root.present(), root.phase("ready"),
      {run: function() { root.type("none") }},
      root.view("searching"),
      {run: function() { root.equal(root.text("lastbookEmptyTitle"), "Searching the library…", "while it searches") }},
      root.view("none"),
      {run: function() {
        root.equal(root.text("lastbookEmptyTitle"), "No matches", "no match")
        root.equal(root.text("lastbookStatus"), "0 results", "zero count")
        root.press(Qt.Key_Return)
        root.equal(root.closes, 0, "Enter on nothing does nothing")
        root.press(Qt.Key_Escape)
        root.equal(root.closes, 1, "Esc closes")
      }}
    ],
    // Other people's words: markup stays the text it is, long text is cut, a list is eight at most, and a result
    // whose id is not an id is not shown, so it can never be opened.
    "markup": [
      root.present(), root.phase("ready"),
      {run: function() { root.type("markup") }},
      root.answered("markup"),
      {run: function() {
        var hits = root.backend.results
        root.equal(hits.length, 8, "at most eight rows")
        root.equal(root.text("lastbookTitle0"), root.markup, "a title shaped like markup is shown as it is")
        root.equal(root.text("lastbookSource0"), "<i>Press</i> · page 2", "a publisher shaped like markup, its direction override gone")
        root.equal(root.text("lastbookSnippet0").indexOf("<h1>Loud</h1> line two and more xxx"), 0, "a passage on one line")
        root.allPlain(root.card)
        for (var i = 0; i < hits.length; i++) {
          if (hits[i].title.length > 160 || hits[i].snippet.length > 240 || hits[i].collection.length > 80)
            throw new Error("row " + i + " is not bounded")
          if (!/^[A-Za-z0-9]/.test(hits[i].id) || /[\n-]{2}/.test(hits[i].id.slice(0, 2)))
            throw new Error("row " + i + " has an id that is not one: " + hits[i].id)
        }
        root.equal(hits[1].page, -1, "a page that is not a number is no page")
        root.equal(hits.map(function(hit) { return hit.id }).slice(0, 3), ["safe-water", "safe-water", "filler-0"], "what was kept")
        root.press(Qt.Key_Down)
        root.press(Qt.Key_Return)
      }},
      root.pause(6)
    ],
    // The question is one argument, whatever is typed: an option, a quote, a command.
    "one-argument": [
      root.present(), root.phase("ready"),
      {run: function() { root.card.queryText = "--data /tmp \"$(touch pwned)\"; `touch pwned` 'x'" }},
      root.answered("--data /tmp \"$(touch pwned)\"; `touch pwned` 'x'")
    ],
    // One command at a time, and of the questions typed while one runs only the last is asked.
    "latest-wins": [
      root.present(), root.phase("ready"),
      {run: function() { root.card.queryText = "slow" }},
      {until: function() { return root.backend.current === "search" }, what: "the first search to start"},
      {run: function() { root.card.queryText = "slow b" }},
      {until: function() { return root.backend.waiting !== null }, what: "the second question to wait"},
      {run: function() {
        root.equal(root.backend.current, "search", "the first still runs")
        root.card.queryText = "burn"
      }},
      root.answered("burn"),
      {run: function() { root.equal(root.text("lastbookStatus"), "3 results", "the last question's answer") }}
    ],
    "missing": [
      root.present(), root.phase("missing"),
      {run: function() {
        root.equal(root.text("lastbookEmptyTitle"), "Lastbook isn’t installed", "what is wrong")
        root.equal(root.text("lastbookEmptyDetail"), "Install the lastbook-for-omarchy package, then open this panel again.", "what to do")
        root.type("burn")
      }},
      root.pause(10),
      {run: function() {
        root.equal(root.card.view, "missing", "typing changes nothing")
        root.equal(root.backend.searching, false, "and asks nothing")
        root.press(Qt.Key_Return)
        root.equal(root.closes, 0, "Enter has nothing to open")
        root.press(Qt.Key_Escape)
        root.equal(root.closes, 1, "Esc closes")
      }}
    ],
    "no-library": [
      root.present(), root.phase("nolibrary"),
      {run: function() {
        root.equal(root.text("lastbookEmptyTitle"), "The library isn’t ready yet", "what is wrong")
        root.equal(root.text("lastbookSaid"), "No library yet: run `lastbook` to set one up.", "the command's own line")
        root.type("burn")
      }},
      root.pause(10),
      {run: function() {
        root.equal(root.card.view, "nolibrary", "typing changes nothing")
        root.press(Qt.Key_Return)
        root.equal(root.closes, 1, "Enter opens Lastbook and closes the panel")
      }},
      root.pause(6)
    ],
    "broken": [
      root.present(), root.phase("ready"),
      {run: function() { root.type("broken") }},
      root.view("error"),
      {run: function() {
        root.equal(root.text("lastbookEmptyTitle"), "The search didn’t finish", "what is wrong")
        root.press(Qt.Key_Return)
      }},
      root.pause(4),
      root.view("error"),
      {run: function() {
        for (var i = 0; i < 6; i++) root.press(Qt.Key_Backspace)
        root.equal(root.card.view, "intro", "a cleared question clears the failure")
      }}
    ],
    // A command that never answers is stopped, and said to have taken too long.
    "hang": [
      {run: function() { root.backend.patience = 400; root.card.present() }},
      root.view("error"),
      {run: function() {
        root.equal(root.backend.tookTooLong, true, "it was stopped")
        root.equal(root.text("lastbookEmptyDetail"), "Lastbook took too long to answer. Press Enter to try again.", "what happened")
      }}
    ],
    // One server answers every question while the panel is open; closing the panel stops it, and the next opening
    // starts another.
    "served": [
      root.present(), root.phase("ready"), root.server(true),
      root.ask("burn"), root.answered("burn"),
      {run: function() {
        root.equal(root.text("lastbookStatus"), "3 results", "the server's answer")
        root.equal(root.backend.via, "server", "who answered")
      }},
      root.ask("none"), root.view("none"),
      root.ask("words"), root.answered("words"),
      {run: function() {
        root.equal(root.find("lastbookWordsOnly").visible, true, "the note of an answer from the server")
        root.equal([root.backend.serveOff, root.backend.serving], [false, true], "the same server throughout")
        root.backend.cancel()
      }},
      root.server(false),
      {run: function() { root.card.queryText = ""; root.card.present() }},
      root.server(true),
      root.ask("treat a burn"), root.answered("treat a burn"),
      {run: function() { root.backend.cancel() }},
      root.server(false)
    ],
    // A lastbook from before `search --serve` (1.5.1): it refuses the option, and each question is a command.
    "fallback": [
      root.present(), root.phase("ready"),
      {until: function() { return root.backend.serveOff }, what: "the server to be given up"},
      root.ask("burn"), root.answered("burn"),
      {run: function() {
        root.equal(root.text("lastbookStatus"), "3 results", "the command's answer")
        root.equal([root.backend.via, root.backend.serving], ["command", false], "who answered")
      }},
      root.ask("none"), root.view("none")
    ],
    // The server dies with a question in hand: that question is asked again as a command, and so are the next.
    "server-dies": [
      root.present(), root.phase("ready"), root.server(true),
      root.ask("burn"), root.answered("burn"),
      root.ask("die"), root.answered("die"),
      {run: function() {
        root.equal(root.text("lastbookStatus"), "3 results", "the answer, from a command")
        root.equal([root.backend.via, root.backend.serving, root.backend.serveOff], ["command", false, true], "no server any more")
      }},
      root.ask("none"), root.view("none")
    ],
    // The server ends by itself with nothing asked of it (left idle): the next question starts another.
    "server-leaves": [
      root.present(), root.phase("ready"), root.server(true),
      root.ask("leave"), root.answered("leave"),
      root.server(false),
      {run: function() { root.equal(root.backend.serveOff, false, "an idle end is no failure") }},
      root.ask("burn"), root.answered("burn"),
      {run: function() { root.equal([root.backend.via, root.backend.serving], ["server", true], "another server answered") }}
    ],
    // A search the server says failed: said, and the server is still there for the next.
    "server-failing": [
      root.present(), root.phase("ready"),
      root.ask("failing"), root.view("error"),
      {run: function() {
        root.equal(root.text("lastbookSaid"), "search failed (OperationalError: disk I/O error)", "what the server said of it")
        root.equal([root.backend.serving, root.backend.serveOff], [true, false], "the server stays")
      }},
      root.ask("burn"), root.answered("burn")
    ],
    // What a server may say that is no answer: an answer to another question, a line too long to be one, more
    // lines than were asked for, something else instead of saying it is ready. None of it is shown; the server is
    // stopped and the question is asked as a command.
    "server-wrong": [
      root.present(), root.phase("ready"),
      root.ask("wrong"), root.answered("wrong"),
      {run: function() { root.equal([root.backend.via, root.backend.serveOff, root.text("lastbookTitle0")], ["command", true, "First aid field guide"], "the command's answer") }}
    ],
    "server-huge": [
      root.present(), root.phase("ready"),
      root.ask("huge"), root.answered("huge"),
      {run: function() { root.equal([root.backend.via, root.backend.serveOff], ["command", true], "the command's answer") }}
    ],
    "server-chatter": [
      root.present(), root.phase("ready"),
      root.ask("chatter"), root.answered("chatter"),
      {until: function() { return root.backend.serveOff }, what: "the second line to be heard"},
      root.server(false),
      {run: function() { root.equal([root.card.view, root.text("lastbookStatus")], ["list", "3 results"], "the answer stays") }},
      root.ask("none"), root.view("none")
    ],
    "server-babble": [
      root.present(), root.phase("ready"),
      root.ask("burn"), root.answered("burn"),
      {run: function() { root.equal([root.backend.via, root.backend.serveOff], ["command", true], "the command's answer") }}
    ],
    // A server that never says it is ready is stopped, and a question it never answers is said to take too long.
    "server-unready": [
      {run: function() { root.backend.patience = 600; root.card.present() }},
      root.phase("ready"),
      root.ask("burn"), root.answered("burn"),
      {run: function() { root.equal([root.backend.via, root.backend.serveOff, root.backend.serving], ["command", true, false], "the command's answer") }}
    ],
    "server-stall": [
      root.present(), root.phase("ready"), root.server(true),
      {run: function() { root.backend.patience = 400; root.card.queryText = "stall" }},
      root.view("error"),
      {run: function() {
        root.equal(root.backend.tookTooLong, true, "it was stopped")
        root.equal(root.text("lastbookEmptyDetail"), "Lastbook took too long to answer. Press Enter to try again.", "what happened")
      }},
      root.server(false)
    ],
    // What reaches the server is one line, whatever was typed or pasted: no line break, no control character, and
    // long queries are passed intact without silent truncation or ellipsis corruption.
    "one-line": [
      root.present(), root.phase("ready"),
      {run: function() { root.backend.search("burn\nstatus\r\n--serve\u2028x \u0000y\u001b[2J") }},
      root.answered("burn status --serve x y [2J"),
      {run: function() { root.backend.search(new Array(5001).join("q")) }},
      {until: function() { return root.backend.answered.length === 5000 && root.backend.answered.indexOf("…") === -1 && !root.backend.searching }, what: "the long question's answer"},
      {run: function() { root.equal(root.backend.via, "server", "who answered") }}
    ],
    // The bar icon: a glyph, a tooltip, and one fixed command.
    "widget": [
      // The catalog is read from disk as the widget is made: give that a moment before reading the tooltip.
      root.pause(6),
      {run: function() {
        var button = root.widget.children[0]
        for (var i = 0; i < root.widget.children.length; i++)
          if (root.widget.children[i].tooltipText !== undefined) button = root.widget.children[i]
        root.equal(button.tooltipText, "Lastbook: search your offline library", "tooltip")
        root.equal(root.widget.moduleName, "ferdousbhai.lastbook", "module name")
        button.pressed(Qt.LeftButton)
        root.equal(root.ran, ["omarchy-shell shell toggle ferdousbhai.lastbook '{}'"], "what a click runs")
      }}
    ],
    // Scenes that only arrange a view for `tests/plugin_test.sh --look`.
    "look-list": [
      root.present(), root.phase("ready"),
      {run: function() { root.type("treat a burn") }},
      root.answered("treat a burn"),
      {run: function() { root.press(Qt.Key_Down) }},
      root.pause(6)
    ],
    "look-intro": [root.present(), root.phase("ready"), root.pause(4)],
    "look-none": [root.present(), root.phase("ready"), {run: function() { root.type("none") }}, root.view("none"), root.pause(4)],
    "look-missing": [root.present(), root.phase("missing"), root.pause(4)],
    "look-no-library": [root.present(), root.phase("nolibrary"), root.pause(4)],
    "look-markup": [root.present(), root.phase("ready"), {run: function() { root.type("markup") }}, root.answered("markup"), root.pause(6)]
  })

  FloatingWindow {
    id: window
    implicitWidth: 840
    implicitHeight: 780
    color: root.card ? root.card.menu.scrim : "black"
    Item {
      id: host
      anchors.fill: parent
      TestEvent { id: events }
    }
  }
  QtObject {
    id: bar
    function run(command) { root.ran = root.ran.concat([command]) }
  }
  Timer { id: tick; interval: 50; onTriggered: root.next() }
  Timer {
    // Long enough for the window to exist; everything after waits on real conditions.
    interval: 300
    running: true
    onTriggered: {
      var steps = root.scenes[root.scene]
      if (!steps) return root.fail("no such scene")
      var parts = {backend: "Backend.qml", card: "PanelCard.qml", widget: "Widget.qml"}
      var made = {}
      for (var name in parts) {
        var component = Qt.createComponent("file://" + root.plugin + "/" + parts[name])
        if (component.status !== Component.Ready) return root.fail(component.errorString())
        made[name] = component
      }
      root.backend = made.backend.createObject(host, {program: root.program})
      root.card = made.card.createObject(host, {backend: root.backend, active: true, width: 760, height: 700})
      root.widget = made.widget.createObject(host, {bar: bar, visible: false})
      if (!root.backend || !root.card || !root.widget) return root.fail("the plugin could not be created")
      root.card.anchors.centerIn = host
      root.card.closeRequested.connect(function() { root.closes++ })
      host.Window.window.requestActivate()
      root.steps = [{until: function() { return host.Window.active }, what: "the window to take the keyboard"}].concat(steps)
      root.next()
    }
  }
}
