import Quickshell
import Quickshell.Wayland
import QtQuick
import qs.Commons

// The plugin's panel entry point. The shell loads it when it is first summoned (the bar icon, or a key bound to
// `omarchy-shell shell toggle ferdousbhai.lastbook`) and calls open() and close(). It owns the commands (Backend)
// and a full-screen layer-shell window; what is drawn inside is PanelCard.
Item {
  id: root
  property var shell: null
  property var manifest: null
  // The shell reads this to decide whether the key should open or close the panel.
  property bool opened: false

  function open(payload) {
    opened = true
    card.present()
  }
  function close() {
    opened = false
    lastbook.cancel()
  }

  Backend { id: lastbook }

  // A window of its own rather than the shell's KeyboardPanel: that one grows from a bar widget, and this panel
  // is summoned by a key whether or not its icon is on the bar.
  PanelWindow {
    visible: root.opened
    anchors { top: true; bottom: true; left: true; right: true }
    color: "transparent"
    exclusionMode: ExclusionMode.Ignore
    WlrLayershell.namespace: "lastbook-search"
    WlrLayershell.layer: WlrLayer.Overlay
    // Typed into from the moment it appears, so it takes the keyboard outright.
    WlrLayershell.keyboardFocus: WlrKeyboardFocus.Exclusive
    // Dims the desktop with the theme's own scrim, which is light on a light theme.
    Rectangle {
      anchors.fill: parent
      color: card.menu.scrim
      MouseArea { anchors.fill: parent; onClicked: root.close() }
    }
    PanelCard {
      id: card
      anchors.horizontalCenter: parent.horizontalCenter
      y: Math.max(Style.space(20), Math.round((parent.height - height) / 3))
      width: Math.min(Style.space(760), parent.width - Style.space(40))
      height: Math.min(Style.space(700), parent.height - Style.space(40))
      backend: lastbook
      active: root.opened
      onCloseRequested: root.close()
    }
  }
}
