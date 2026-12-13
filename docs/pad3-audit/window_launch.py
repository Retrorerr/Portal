"""Guest-side KWin map observer, measuring a launch through first windowAdded.
Only close windows displaying this run's unique test token.
"""
import json,os,subprocess,time,tempfile,uuid
from pathlib import Path
import dbus,dbus.service,dbus.mainloop.glib
from gi.repository import GLib
dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
bus=dbus.SessionBus()
api=dbus.Interface(bus.get_object("org.kde.KWin","/Scripting"),"org.kde.kwin.Scripting")
token="portalbench"+uuid.uuid4().hex
mapped={}
class Report(dbus.service.Object):
    @dbus.service.method("org.portal.Map",in_signature="ss",out_signature="")
    def Map(self,app,pid):
        mapped.setdefault(str(app), (time.monotonic_ns(),int(pid)))
obj=Report(bus,"/Map")
listener="""
workspace.windowAdded.connect(function(w) {
  if (!/kate|konsole|firefox/i.test(w.resourceClass) || !w.normalWindow) return;
  callDBus("BUS","/Map","org.portal.Map","Map",String(w.resourceClass),String(w.pid));
});
""".replace("BUS",bus.get_unique_name())
loop=GLib.MainContext.default()
def tick(seconds):
    until=time.monotonic()+seconds
    while time.monotonic()<until:
        while loop.pending():loop.iteration(False)
        time.sleep(.002)
def run_script(key,script):
    with tempfile.NamedTemporaryFile(suffix='.js',mode='w') as f:
        f.write(script)
        f.flush()
        sid=int(api.loadScript(f.name,key,signature="ss"))
        assert sid>=0
        dbus.Interface(bus.get_object("org.kde.KWin","/Scripting/Script"+str(sid)),"org.kde.kwin.Script").run()
        tick(.15)

with tempfile.TemporaryDirectory(prefix="portal-launch-") as tmp:
    root=Path(tmp)
    document=root/(token+'.txt')
    document.write_text("Portal opening test\n"*5000)
    page=root/'index.html'
    page.write_text('<title>'+token+'</title><h1>Portal Firefox opening test</h1>'+'<article>Desktop</article>'*5000)
    profile=root/'profile'
    profile.mkdir()
    (profile/'user.js').write_text('user_pref("browser.aboutwelcome.enabled", false);')
    children=[]
    results=[]
    run_script(token,listener)
    try:
        for name,argv in [('firefox',['--no-remote','--new-instance','--profile',str(profile),page.as_uri()]),
                          ('konsole',['--separate','--workdir',tmp,'-e','sleep','6']),
                          ('kate',['--new','--startanon',str(document)])]:
            start=time.monotonic_ns()
            child=subprocess.Popen([name,*argv],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,
                env=dict(os.environ,XDG_CONFIG_HOME=tmp+'/config',XDG_CACHE_HOME=tmp+'/cache',XDG_DATA_HOME=tmp+'/data'))
            children.append(child)
            while time.monotonic_ns()-start<12_000_000_000 and not any(name in app.lower() for app in mapped):
                tick(.005)
            seen=[(round((ns-start)/1e6,2),child.pid==pid) for app,(ns,pid) in mapped.items() if name in app.lower()]
            results.append(dict(app=name,window_added_ms=seen[0][0] if seen else None,launcher_pid_matches=seen[0][1] if seen else None))
            tick(.8)
        print(json.dumps(results),flush=True)
    finally:
        api.unloadScript(token)
        run_script(token+'close','workspace.windowList().forEach(function(w){if (w.caption.indexOf("'+token+'")>=0) w.closeWindow();});')
        api.unloadScript(token+'close')
        tick(1)
        for child in children:
            if child.poll() is None:
                child.terminate()
                try:child.wait(timeout=5)
                except subprocess.TimeoutExpired:child.kill();child.wait()
