// A stand-in for the Omarchy shell's Translations (see Style.qml): the plugin's English catalog, a string missing
// from it given as its key. The shell's own follows the language picked in Omarchy.
import QtQuick
import Quickshell.Io

QtObject {
  id: root
  property var directory: ""
  property var strings: ({})

  function t(key, fallback) {
    var value = root.strings[key]
    if (value && typeof value === "object") value = value.other
    return typeof value === "string" && value.length > 0 ? value : fallback !== undefined ? fallback : key
  }
  // A string that counts: English has "one" and "other".
  function tn(key, count, fallback) {
    var value = root.strings[key]
    if (value && typeof value === "object") value = Number(count) === 1 && value.one ? value.one : value.other
    return typeof value === "string" && value.length > 0 ? value : fallback !== undefined ? fallback : key
  }

  property FileView english: FileView {
    path: String(root.directory).replace(/^file:\/\//, "").replace(/\/+$/, "") + "/en.json"
    blockLoading: true
    printErrors: false
    onLoaded: {
      try { root.strings = JSON.parse(text()) } catch (e) { root.strings = {} }
    }
  }
}
