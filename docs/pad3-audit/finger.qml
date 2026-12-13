import QtQuick
import QtQuick.Window
Window {
    id: root
    width: 500
    height: 340
    visible: true
    title: "Portal motion test"
    property int phase: 0
    color: ["#374453", "#1356a0", "#374453", "#076b53", "#374453"][phase]
    Text {
        anchors.centerIn: parent
        horizontalAlignment: Text.AlignHCenter
        font.pixelSize: 20
        lineHeight: 1.4
        color: "white"
        text: ["Get ready\nWait for blue", "1   /   2     •     Drag here\nLeft and right near screen centre\nLift when grey",
               "Lift your finger\nWait for green", "2   /   2     •     Repeat the drag\nLeft and right near screen centre\nLift when grey",
               "Lift your finger\nComplete"][root.phase]
    }
    MouseArea {
        anchors.fill: parent
        enabled: root.phase === 1 || root.phase === 3
        onPressed: root.startSystemMove()
    }
    Timer {
        interval: [6000,17000,9000,17000,4500][root.phase]
        running: true
        repeat: true
        onTriggered: {
            if (root.phase === 4) Qt.quit()
            else root.phase++
        }
    }
}
