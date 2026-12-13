import QtQuick
import QtQuick.Window

// One small damage event followed by a long quiet stretch. A lost wake
// pushes the next visible update toward the one-second host heartbeat.
Window {
    visible: true
    width: 400
    height: 280
    color: "#173546"
    title: "Portal repaint probe"
    Rectangle {
        id: marker
        anchors.centerIn: parent
        width: 160
        height: 160
        color: "#37a191"
    }
    Timer {
        interval: 733
        running: true
        repeat: true
        onTriggered: marker.visible = !marker.visible
    }
    Timer {
        interval: SECONDS * 1000
        running: true
        onTriggered: Qt.quit()
    }
}
