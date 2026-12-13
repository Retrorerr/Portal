"""Optional guest-side KWin script, scoped to the test window and unloaded on exit."""
import json
import time
import uuid

import dbus
import dbus.service
import dbus.mainloop.glib
from gi.repository import GLib

dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
iface = "org.portal.Motion"
plugin = "portalmotion" + uuid.uuid4().hex
scripting = dbus.Interface(bus.get_object("org.kde.KWin", "/Scripting"), "org.kde.kwin.Scripting")
geometry = []


class Recorder(dbus.service.Object):
    @dbus.service.method(iface, in_signature="s", out_signature="")
    def Report(self, payload):
        geometry.append(json.loads(payload))


recorder = Recorder(bus, "/Motion")
script = """
workspace.windowAdded.connect(function (w) {
    if (w.caption.indexOf('TITLE') !== 0) return;
    let rows = [];
    function sample() {
        const g = w.frameGeometry;
        rows.push([Date.now(), g.x, g.y, g.width, g.height]);
    }
    w.interactiveMoveResizeStarted.connect(function () { rows = []; sample(); });
    w.frameGeometryChanged.connect(function () { if (rows.length) sample(); });
    w.interactiveMoveResizeFinished.connect(function () {
        sample();
        callDBus('DEST', '/Motion', 'org.portal.Motion', 'Report', JSON.stringify(rows));
        rows = [];
    });
});
""".replace("DEST", bus.get_unique_name()).replace("TITLE", plugin)
scene = scene.replace("Portal audit motion", plugin)
clock0 = time.time_ns() - time.monotonic_ns()
with tempfile.NamedTemporaryFile(suffix=".js", mode="w") as js:
    js.write(script)
    js.flush()
    sid = int(scripting.loadScript(js.name, plugin, signature='ss'))
    if sid < 0:
        raise RuntimeError("KWin declined geometry script")
    try:
        api = bus.get_object("org.kde.KWin", "/Scripting/Script" + str(sid))
        dbus.Interface(api, "org.kde.kwin.Script").run()
        with tempfile.NamedTemporaryFile(suffix=".qml", mode="w") as qml:
            qml.write(scene.replace("SECONDS", str(seconds)).replace("SCROLL", "false"))
            qml.flush()
            start = time.monotonic_ns()
            loop = GLib.MainContext.default()
            with subprocess.Popen(["qml6", qml.name]) as child:
                while child.poll() is None:
                    while loop.pending():
                        loop.iteration(False)
                    if time.monotonic_ns() > start + (seconds + 3)*10**9:
                        child.terminate()
                        raise TimeoutError("qml6")
                    time.sleep(.05)
                assert child.returncode == 0
            print(json.dumps(dict(flow_start_ns=start, flow_end_ns=time.monotonic_ns(), mode=mode,
                                  geometry=geometry, wall_offset=clock0,
                                  wall_end=time.time_ns()-time.monotonic_ns())))
    finally:
        scripting.unloadScript(plugin)
