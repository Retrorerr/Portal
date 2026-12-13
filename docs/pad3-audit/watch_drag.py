"""Run as a desktop user with ChatGPT open. Observe geometry for 12 seconds.
No titles, document text or user input are recorded. Reports KWin logical units.
"""
import time, json, uuid, tempfile
import dbus, dbus.service, dbus.mainloop.glib
from gi.repository import GLib
dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
bus=dbus.SessionBus()
script=dbus.Interface(bus.get_object("org.kde.KWin","/Scripting"),"org.kde.kwin.Scripting")
name="portalwatch"+uuid.uuid4().hex
rows=[]
class R(dbus.service.Object):
    @dbus.service.method("org.portal.Window",in_signature="s",out_signature="")
    def Report(self,data):
        rows.append(json.loads(data))
rec=R(bus,"/Window")
source="""
function watch(w){
 if (!/chatgpt|codex/i.test(w.resourceClass)) return;
 function log(){
 let g=w.frameGeometry;
 callDBus("BUS","/Window","org.portal.Window","Report",JSON.stringify([Date.now(),w.pid,w.resourceClass,w.x11Client,w.active,g.x,g.y,g.width,g.height,w.move]));
 }
 log();
 w.frameGeometryChanged.connect(log);
 w.interactiveMoveResizeStarted.connect(log);
 w.interactiveMoveResizeFinished.connect(log);
}
workspace.windowList().forEach(watch);
workspace.windowAdded.connect(watch);
""".replace("BUS",bus.get_unique_name())
with tempfile.NamedTemporaryFile(suffix=".js", mode="w") as js:
 js.write(source);js.flush()
 sid=int(script.loadScript(js.name,name,signature="ss"))
 assert sid>=0
 try:
  dbus.Interface(bus.get_object("org.kde.KWin","/Scripting/Script"+str(sid)),"org.kde.kwin.Script").run()
  loop=GLib.MainContext.default()
  t=time.monotonic()+12
  while time.monotonic()<t:
   while loop.pending():loop.iteration(False)
   time.sleep(.03)
 finally:script.unloadScript(name)
for pid in set(x[1] for x in rows):
    points=[r for r in rows if r[1]==pid]
    print(json.dumps(dict(count=len(points),width=points[0][7],
        maximum_step=max([abs(a[5]-b[5]) for a,b in zip(points,points[1:])] or [0]),
        delta=points[-1][5]-points[0][5],moving=any(r[9] for r in points))))
