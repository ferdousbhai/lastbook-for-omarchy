pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Commons
import qs.Commons as Commons

// Everything inside the panel: the question, the results and what is said when there are none. A file of its own,
// apart from the layer-shell window in SearchPanel.qml, so that tests/plugin can load and drive it with no
// compositor. Worked from the keyboard alone: typing searches, Up and Down move, Enter opens, Esc closes.
Rectangle {
  id: card
  required property Backend backend
  // Whether the panel is on screen.
  property bool active: false
  property int selected: 0
  property alias queryText: query.text
  signal closeRequested()

  // What the card shows under the question: "checking", "missing", "nolibrary", "error", "intro", "searching",
  // "none" or "list".
  readonly property string view: {
    var phase = card.backend.phase
    if (phase === "missing" || phase === "nolibrary" || phase === "error") return phase
    if (!card.hasQuery) return phase === "checking" ? "checking" : "intro"
    if (card.backend.results.length > 0) return "list"
    // Nothing is said to be missing until the question on screen is the one that was answered.
    return card.backend.searching || card.pending ? "searching" : "none"
  }
  readonly property bool hasQuery: query.text.trim().length > 0
  // Typed, and not asked yet.
  readonly property bool pending: debounce.running

  // The panel has just been summoned: the last question is kept, selected, so that typing replaces it.
  function present() {
    card.backend.check()
    query.forceActiveFocus()
    query.selectAll()
    if (card.hasQuery) debounce.restart()
  }
  function close() {
    debounce.stop()
    card.closeRequested()
  }
  function move(step: int) {
    card.selected = Math.max(0, Math.min(card.backend.results.length - 1, card.selected + step))
    list.positionViewAtIndex(card.selected, ListView.Contain)
  }
  // Enter: if a typed query is still waiting on debounce, send it at once; else open the selected result, Lastbook
  // itself with no library, or retry after a failure.
  function activate() {
    if (debounce.running && card.hasQuery) {
      debounce.stop()
      card.backend.search(query.text)
      return
    }
    if (card.view === "list") {
      const hits = card.backend.results
      if (card.selected >= 0 && card.selected < hits.length) {
        card.backend.open(hits[card.selected])
        card.close()
      }
    } else if (card.view === "nolibrary") {
      card.backend.openApp()
      card.close()
    } else if (card.view === "error") {
      card.backend.check()
      card.backend.search(query.text)
    }
  }
  function number(value: var): string { return Commons.I18n.formatNumber(Number(value) || 0) }
  function kindLabel(kind: string): string {
    switch (kind) {
    case "manual": return strings.t("kind.manual")
    case "video": return strings.t("kind.video")
    case "article": return strings.t("kind.article")
    }
    return strings.t("kind.page")
  }
  // Where a result comes from: its publisher or encyclopedia, and its page, moment or section. The words and the
  // digits are this plugin's; only the names are the library's.
  function sourceLabel(hit: var): string {
    var from = hit.collection !== "" ? hit.collection : card.kindLabel(hit.kind)
    if (hit.page > 0) return strings.t("source.page").arg(from).arg(card.number(hit.page))
    if (hit.seconds >= 0) {
      let seconds = card.number(hit.seconds % 60)
      if (hit.seconds % 60 < 10) seconds = card.number(0) + seconds
      return strings.t("source.time").arg(from).arg(card.number(Math.floor(hit.seconds / 60))).arg(seconds)
    }
    if (hit.section !== "") return strings.t("source.section").arg(from).arg(hit.section)
    return from
  }
  readonly property string statusText: {
    switch (card.view) {
    case "missing": return strings.t("missing.title")
    case "nolibrary": return strings.t("nolibrary.title")
    case "error": return strings.t("error.title")
    case "checking": return strings.t("status.checking")
    case "intro": return card.backend.documents > 0
      ? strings.tn("status.documents", card.backend.documents).arg(card.number(card.backend.documents))
      : strings.t("status.ready")
    case "searching": return strings.t("status.searching")
    }
    // The count stays while the next answer is on its way: the list under it is still the last answer's.
    return strings.tn("status.results", card.backend.results.length).arg(card.number(card.backend.results.length))
  }
  readonly property string emptyTitle: {
    switch (card.view) {
    case "missing": return strings.t("missing.title")
    case "nolibrary": return strings.t("nolibrary.title")
    case "error": return strings.t("error.title")
    case "intro": return strings.t("intro.title")
    case "searching": return strings.t("searching.title")
    case "none": return strings.t("none.title")
    }
    return ""
  }
  readonly property string emptyDetail: {
    switch (card.view) {
    case "missing": return strings.t("missing.detail")
    case "nolibrary": return strings.t("nolibrary.detail")
    case "error": return card.backend.tookTooLong ? strings.t("error.slow") : strings.t("error.detail")
    case "intro": return strings.t("intro.detail")
    case "none": return strings.t("none.detail")
    }
    return ""
  }
  // Keys stay as printed on the keyboard; only what they do is translated.
  readonly property var hints: card.view === "list" ? [
    {keys: "↑ ↓", label: strings.t("hint.select")},
    {keys: "↵", label: strings.t("hint.open")},
    {keys: "Esc", label: strings.t("hint.close")}
  ] : card.view === "nolibrary" ? [
    {keys: "↵", label: strings.t("hint.openApp")},
    {keys: "Esc", label: strings.t("hint.close")}
  ] : card.view === "error" ? [
    {keys: "↵", label: strings.t("hint.retry")},
    {keys: "Esc", label: strings.t("hint.close")}
  ] : [
    {keys: "Esc", label: strings.t("hint.close")}
  ]

  // The shell declares `menu` as a plain QtObject, which hides its members from qmllint: read through a var once.
  readonly property var menu: Commons.Color.menu
  readonly property color ink: menu.text
  readonly property color accent: menu.selectedText
  function dim(strength: real): color { return Qt.alpha(card.ink, strength) }

  color: menu.background
  border.color: card.dim(0.22)
  border.width: Style.spacing.hairline
  // Corners follow Hyprland's window rounding, which is sharp on a stock Omarchy.
  radius: Style.cornerRadius
  // Arabic, Hebrew, Persian and Urdu read the whole panel mirrored.
  LayoutMirroring.enabled: Commons.I18n.rightToLeft
  LayoutMirroring.childrenInherit: true
  Keys.onEscapePressed: card.close()

  Commons.Translations { id: strings; directory: Qt.resolvedUrl("i18n") }
  // Not a poll: it runs once after a key, and the command runs when typing has paused.
  Timer { id: debounce; interval: 150; onTriggered: card.backend.search(query.text) }
  Connections {
    target: card.backend
    function onResultsChanged() { card.selected = 0 }
  }

  // Every text here is plain: titles and passages are the library's, written by other people.
  component Label: Text {
    textFormat: Text.PlainText
    horizontalAlignment: Text.AlignLeft
    color: card.ink
    font.pixelSize: Style.font.body
    font.family: Style.font.family
  }
  component Hairline: Rectangle {
    Layout.fillWidth: true
    Layout.preferredHeight: Style.spacing.hairline
    color: card.dim(0.1)
  }

  // Under everything else: a click on an empty part of the card stops here instead of reaching the scrim behind
  // it, which would close the panel.
  MouseArea { anchors.fill: parent }
  ColumnLayout {
    anchors.fill: parent
    anchors.margins: card.border.width
    spacing: 0
    RowLayout {
      Layout.fillWidth: true
      Layout.preferredHeight: Style.space(52)
      Layout.leftMargin: Style.space(22)
      Layout.rightMargin: Style.space(22)
      spacing: Style.space(10)
      Label { text: "󱓷"; color: card.accent; font.pixelSize: Style.font.heading }
      Label { text: "Lastbook"; font.pixelSize: Style.font.heading; font.weight: Font.DemiBold }
      Label { text: strings.t("header.subtitle"); color: card.dim(0.45); Layout.fillWidth: true; elide: Text.ElideRight }
    }
    Hairline {}
    Rectangle {
      Layout.fillWidth: true
      Layout.preferredHeight: Style.space(50)
      Layout.margins: Style.space(16)
      Layout.bottomMargin: Style.space(10)
      radius: Style.cornerRadius
      color: card.dim(0.025)
      border.width: Style.spacing.hairline
      border.color: query.activeFocus ? Qt.alpha(card.accent, 0.7) : card.dim(0.2)
      clip: true
      TextInput {
        id: query
        objectName: "lastbookQuery"
        anchors.fill: parent
        anchors.leftMargin: Style.space(16)
        anchors.rightMargin: Style.space(16)
        verticalAlignment: TextInput.AlignVCenter
        horizontalAlignment: TextInput.AlignLeft
        color: card.ink
        selectionColor: card.menu.selectedBackground
        selectedTextColor: card.ink
        font.pixelSize: Style.font.heading
        font.family: Style.font.family
        maximumLength: card.backend.maxQuery
        selectByMouse: true
        clip: true
        onTextChanged: {
          // A cleared question is answered at once: there is nothing to wait for. (Read from the text itself:
          // `hasQuery` follows it only after this runs.)
          var plain = card.backend.plain(query.text, card.backend.maxQuery)
          if (plain === "") {
            debounce.stop()
            card.backend.search("")
          } else if (card.backend.phase === "ready" && !card.backend.searching && plain === card.backend.answered) {
            debounce.stop()
          } else {
            debounce.restart()
          }
        }
        Keys.onDownPressed: card.move(1)
        Keys.onUpPressed: card.move(-1)
        Keys.onReturnPressed: card.activate()
        Keys.onEnterPressed: card.activate()
        Label {
          anchors.fill: parent
          verticalAlignment: Text.AlignVCenter
          visible: query.text.length === 0
          text: strings.t("search.placeholder")
          color: card.dim(0.4)
          font.pixelSize: Style.font.heading
          elide: Text.ElideRight
        }
      }
      // An indeterminate bar while a search runs: constant speed, like a spinner, and a still full-width line
      // when animations are off.
      Rectangle {
        id: busy
        readonly property real travel: Math.max(0, parent.width - width)
        visible: card.backend.searching
        anchors.bottom: parent.bottom
        height: Math.max(1, Style.space(2))
        width: Style.reduceMotion ? parent.width : parent.width * 0.25
        color: card.accent
        SequentialAnimation on x {
          running: card.backend.searching && card.active && !Style.reduceMotion
          loops: Animation.Infinite
          NumberAnimation { from: 0; to: busy.travel; duration: Style.duration(900) }
          NumberAnimation { from: busy.travel; to: 0; duration: Style.duration(900) }
        }
      }
    }
    RowLayout {
      Layout.fillWidth: true
      Layout.leftMargin: Style.space(22)
      Layout.rightMargin: Style.space(22)
      Layout.bottomMargin: Style.space(8)
      spacing: Style.space(12)
      Label {
        objectName: "lastbookStatus"
        text: card.statusText
        color: card.dim(0.45)
        font.pixelSize: Style.font.caption
        font.letterSpacing: 1.2
        font.capitalization: Font.AllUppercase
        Layout.fillWidth: true
        elide: Text.ElideRight
      }
      Label {
        objectName: "lastbookWordsOnly"
        visible: card.view === "list" && card.backend.wordsOnly
        text: strings.t("status.wordsOnly")
        color: card.dim(0.45)
        font.pixelSize: Style.font.bodySmall
      }
    }
    Hairline {}
    Item {
      Layout.fillWidth: true
      Layout.fillHeight: true
      ListView {
        id: list
        objectName: "lastbookList"
        anchors.fill: parent
        visible: card.view === "list"
        clip: true
        interactive: false
        model: card.backend.results
        delegate: Rectangle {
          id: row
          required property var modelData
          required property int index
          readonly property bool current: row.index === card.selected
          width: ListView.view.width
          height: Style.space(62)
          color: row.current ? card.menu.selectedBackground : "transparent"
          Rectangle {
            visible: row.current
            anchors { left: parent.left; top: parent.top; bottom: parent.bottom }
            width: Math.max(2, Style.space(3))
            color: card.accent
          }
          MouseArea {
            anchors.fill: parent
            onClicked: { card.selected = row.index; card.activate() }
          }
          ColumnLayout {
            anchors.fill: parent
            anchors.leftMargin: Style.space(22)
            anchors.rightMargin: Style.space(22)
            anchors.topMargin: Style.space(7)
            anchors.bottomMargin: Style.space(7)
            spacing: 0
            RowLayout {
              Layout.fillWidth: true
              spacing: Style.space(12)
              Label {
                objectName: "lastbookTitle" + row.index
                text: row.modelData.title
                color: row.current ? card.accent : card.ink
                font.weight: Font.DemiBold
                Layout.fillWidth: true
                elide: Text.ElideRight
              }
              Label {
                objectName: "lastbookSource" + row.index
                text: card.sourceLabel(row.modelData)
                color: card.dim(0.6)
                font.pixelSize: Style.font.bodySmall
                Layout.maximumWidth: row.width * 0.5
                elide: Text.ElideRight
              }
            }
            Label {
              objectName: "lastbookSnippet" + row.index
              text: row.modelData.snippet !== "" ? row.modelData.snippet : card.kindLabel(row.modelData.kind)
              color: card.dim(0.6)
              font.pixelSize: Style.font.bodySmall
              Layout.fillWidth: true
              Layout.fillHeight: true
              verticalAlignment: Text.AlignVCenter
              elide: Text.ElideRight
              maximumLineCount: 1
            }
          }
        }
      }
      ColumnLayout {
        visible: card.view !== "list" && card.view !== "checking"
        anchors.centerIn: parent
        width: Math.min(parent.width - Style.space(60), Style.space(480))
        spacing: Style.space(8)
        Label {
          objectName: "lastbookEmptyTitle"
          text: card.emptyTitle
          font.pixelSize: Style.font.heading
          font.weight: Font.DemiBold
          horizontalAlignment: Text.AlignHCenter
          wrapMode: Text.WordWrap
          Layout.fillWidth: true
        }
        Label {
          objectName: "lastbookEmptyDetail"
          visible: text !== ""
          text: card.emptyDetail
          color: card.dim(0.6)
          horizontalAlignment: Text.AlignHCenter
          wrapMode: Text.WordWrap
          Layout.fillWidth: true
        }
        // What the command itself said (a disk that is away, a folder it cannot read). Its words, in English.
        Label {
          objectName: "lastbookSaid"
          visible: text !== "" && (card.view === "nolibrary" || card.view === "error")
          text: card.backend.detail
          color: card.dim(0.45)
          font.pixelSize: Style.font.bodySmall
          horizontalAlignment: Text.AlignHCenter
          wrapMode: Text.WordWrap
          maximumLineCount: 3
          elide: Text.ElideRight
          Layout.fillWidth: true
        }
      }
    }
    Hairline {}
    RowLayout {
      Layout.fillWidth: true
      Layout.preferredHeight: Style.space(38)
      Layout.leftMargin: Style.space(22)
      Layout.rightMargin: Style.space(22)
      spacing: Style.space(18)
      Repeater {
        model: card.hints
        RowLayout {
          id: hint
          required property var modelData
          spacing: Style.space(6)
          Label { text: hint.modelData.keys; color: card.dim(0.75); font.pixelSize: Style.font.bodySmall }
          Label { text: hint.modelData.label; color: card.dim(0.45); font.pixelSize: Style.font.bodySmall }
        }
      }
      Item { Layout.fillWidth: true }
    }
  }
}
