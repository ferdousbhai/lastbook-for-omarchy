// A stand-in for the Omarchy shell's Color (see Style.qml): the shell's own takes them from the theme.
pragma Singleton
import QtQuick

QtObject {
  readonly property color background: "#1a1b26"
  readonly property var menu: ({
    background: "#1a1b26",
    text: "#c0caf5",
    scrim: "#801a1b26",
    selectedBackground: "#14c0caf5",
    selectedText: "#7aa2f7"
  })
}
