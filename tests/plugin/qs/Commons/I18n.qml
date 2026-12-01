// A stand-in for the Omarchy shell's I18n (see Style.qml): English, left to right.
pragma Singleton
import QtQuick

QtObject {
  readonly property bool rightToLeft: false
  function formatNumber(value, decimals) { return Number(value).toFixed(decimals || 0) }
}
