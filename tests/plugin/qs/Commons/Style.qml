// A stand-in for the Omarchy shell's Style, with what the Lastbook plugin uses of it: tests/plugin_test.sh runs the
// plugin against these where there is no Omarchy shell (CI). The shell's own takes them from the theme and the
// font size picked in Omarchy.
pragma Singleton
import QtQuick

QtObject {
  readonly property int cornerRadius: 0
  readonly property bool reduceMotion: false
  readonly property var font: ({family: "sans-serif", caption: 10, bodySmall: 11, body: 12, heading: 16})
  readonly property var spacing: ({hairline: 1})
  function space(px) { return Math.round(px) }
  function duration(ms) { return ms }
}
