// A stand-in for the Omarchy shell's WidgetButton, with what the Lastbook widget uses of it (see BarWidget.qml).
import QtQuick

Item {
  property var bar: null
  property string text: ""
  property string tooltipText: ""
  signal pressed(int button)
  implicitWidth: 24
  implicitHeight: 24
}
