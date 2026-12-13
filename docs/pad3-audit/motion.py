"""Guest-side, dependency-free Qt Quick scrolling and motion fixtures."""
import json
import subprocess
import sys
import tempfile
import time

seconds = int(sys.argv[-1])
mode = sys.argv[1]
scene = """
import QtQuick
import QtQuick.Window
Window {
    id: root
    property int moves: 0
    property int lowX: 9999
    property int highX: -9999
    onXChanged: { moves++; lowX = Math.min(lowX, x); highX = Math.max(highX, x) }
    visible: true
    title: "Portal audit motion"
    width: 820; height: 560
    color: "#183346"
    ListView {
        id: list
        anchors.fill: parent
        model: Math.max(10000, Math.ceil(SECONDS * 850 / 54) + 40)
        delegate: Rectangle {
            required property int index
            width: ListView.view.width; height: 54
            color: index % 2 ? "#183346" : "#1e4158"
            Text {
                x: 30; anchors.verticalCenter: parent.verticalCenter
                text: "Portal    /    " + index + "          Testing desktop scrolling"
                font.pixelSize: 19; color: "white"
            }
        }
        NumberAnimation on contentY {
            running: SCROLL; from: 0; to: SECONDS * 850; duration: SECONDS * 1000
        }
    }
    MouseArea {
        anchors.fill: parent; enabled: !SCROLL
        onPressed: console.warn("systemMove", root.startSystemMove(), Date.now())
    }
    Timer {
        interval: SECONDS * 1000; running: true
        onTriggered: {
            console.warn("moveReport", root.moves, root.lowX, root.highX)
            Qt.quit()
        }
    }
}
"""
with tempfile.NamedTemporaryFile(suffix=".qml", mode="w") as qml:
    qml.write(scene.replace("SECONDS", str(seconds)).replace("SCROLL", str(mode == "scroll").lower()))
    qml.flush()
    start = time.monotonic_ns()
    subprocess.run(["qml6", qml.name], check=True, timeout=seconds + 3)
    print(json.dumps(dict(flow_start_ns=start, flow_end_ns=time.monotonic_ns(), mode=mode)))
