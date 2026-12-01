import QtQuick
import qs.Commons as Commons
import qs.Ui

// The bar's way into the search panel: one icon, with nothing behind it. It starts no timer and no command, and
// shows nothing that changes.
BarWidget {
  id: root
  moduleName: "ferdousbhai.lastbook"
  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  // The bar hands itself over as a plain QtObject; a var lets its run() be called without qmllint guessing.
  readonly property var host: root.bar

  Commons.Translations { id: strings; directory: Qt.resolvedUrl("i18n") }

  WidgetButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    text: "󰺄"
    tooltipText: strings.t("widget.tooltip")
    onPressed: function(mouseButton) {
      // The panel is the shell's panel loader's, not this widget's: one panel serves every monitor's bar, and a
      // key bound to the same command opens it with the widget taken off the bar. A fixed command, no value in it.
      if (root.host) root.host.run("omarchy-shell shell toggle ferdousbhai.lastbook '{}'")
    }
  }
}
