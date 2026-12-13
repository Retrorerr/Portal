"""Guest-side, isolated Firefox navigation, scrolling and concurrent app launches."""
from http.server import HTTPServer, BaseHTTPRequestHandler
import json, os, subprocess, tempfile, time, threading, secrets, sys
from pathlib import Path

key = secrets.token_hex(12)
clock = time.monotonic_ns
pages = []
reports = []
openings = []
page = """<!doctype html><meta charset=utf-8><title>Portal browser test</title>
<style>
body{margin:0;background:#e0e9ef;font:17px sans-serif;color:#142c3c}
header{position:sticky;top:0;padding:24px 8%;background:#163146e8;color:white;backdrop-filter:blur(10px);z-index:1}
main{width:85%;margin:auto;display:grid;grid-template-columns:repeat(3,1fr);gap:18px}
article{background:white;box-shadow:0 4px 14px #2343;border-radius:12px;overflow:hidden;padding:16px}
figure{height:160px;margin:0;border-radius:10px;background:radial-gradient(at 60% 40%,#fd4,transparent 50%),linear-gradient(40deg,#008498,#8584bb);filter:hue-rotate(var(--h))}
p{line-height:1.55}
</style><header>Portal • Firefox performance test / PAGE</header><main>CARDS</main>
<script>
const start=performance.now(), a=[],positions=new Set();
function frame(t) {
  if (t<start+500) return requestAnimationFrame(frame);
  a.push(t); scrollTo(0, Math.floor((t-start-500)*2.4)); positions.add(scrollY);
  if(t<start+6500) return requestAnimationFrame(frame);
  const gaps=a.slice(1).map((x,i)=>x-a[i]).sort((x,y)=>x-y);
  const nav=performance.getEntriesByType('navigation')[0];
  fetch('report',{method:'POST',body:JSON.stringify({page:PAGE,frames:a.length,positions:positions.size,
    width:innerWidth,height:innerHeight,loaded:nav.loadEventEnd,
    intervals:[.5,.95,.99,1].map(q=>gaps[Math.floor(q*(gaps.length-1))]),
    distance:scrollY,visible:document.visibilityState})}).then(()=>{if(PAGE===1)location.href='2'});
}
requestAnimationFrame(frame)
</script>"""
for n in (1,2):
    cards = ''.join(f'<article><figure style="--h:{i*37+n*57}deg"></figure><h3>Article {i}</h3><p>' +
                    'Desktop rendering, input and app responsiveness. '*(n+1)+'</p></article>' for i in range(600))
    pages.append(page.replace('CARDS',cards).replace('PAGE',str(n)).encode())

class Handler(BaseHTTPRequestHandler):
    def log_message(self,*args): pass
    def do_GET(self):
        if self.path not in ('/'+key+'/1','/'+key+'/2'):
            self.send_error(404);return
        body=pages[int(self.path[-1])-1]
        openings.append(clock())
        self.send_response(200)
        self.send_header('Content-Type','text/html; charset=utf-8')
        self.send_header('Content-Length',str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def do_POST(self):
        if self.path != '/'+key+'/report':
            self.send_error(404);return
        item=json.loads(self.rfile.read(min(int(self.headers['Content-Length']),4096)))
        item['end']=clock()
        reports.append(item)
        self.send_response(204)
        self.end_headers()

with tempfile.TemporaryDirectory(prefix='portal-browser-') as tmp, HTTPServer(('127.0.0.1',0), Handler) as server:
    worker=threading.Thread(target=server.serve_forever,daemon=True)
    worker.start()
    p=Path(tmp)
    (p/'user.js').write_text('user_pref("browser.shell.checkDefaultBrowser", false);\nuser_pref("browser.aboutwelcome.enabled", false);\nuser_pref("browser.startup.homepage_override.mstone","ignore");\n')
    repeats = '--revisit' in sys.argv
    if repeats:
        pages[1] = pages[1].replace(b"if(2===1)location.href='2'", b"if(!sessionStorage.again){sessionStorage.again=1;location.href='1'}")
    url=f'http://127.0.0.1:{server.server_port}/{key}/1'
    start=clock()
    browser=subprocess.Popen(['firefox','--no-remote','--new-instance','--profile',tmp,url],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
    jobs=[]
    try:
        expected = 4 if repeats else 2
        while len(reports)<expected and clock()-start<(46 if repeats else 31)*10**9:
            if browser.poll() is not None:break
            time.sleep(.04)
        assert len(reports)==expected and len(openings)==expected,(browser.poll(),len(reports),len(openings))
        end=clock()
        for exe,args in ([] if repeats else [('konsole',['--separate','--workdir',tmp,'-e','sleep','4']),('kate',['--new','--block','--startanon'])]):
            jobs.append(subprocess.Popen([exe,*args],cwd=tmp,env=dict(os.environ,XDG_CONFIG_HOME=tmp+'/settings',XDG_DATA_HOME=tmp+'/data',XDG_CACHE_HOME=tmp+'/cache'),stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL))
            time.sleep(1.6)
        time.sleep(2)
        print(json.dumps(dict(mode='apps',flow_start_ns=openings[0],flow_end_ns=end,
             first_request_ms=(openings[0]-start)/1e6,pages=reports,requests=openings,
             app_status=[j.poll() for j in jobs])),flush=True)
    finally:
        for child in jobs+[browser]:
            if child.poll() is None:
                child.terminate()
                try:child.wait(timeout=4)
                except subprocess.TimeoutExpired:child.kill();child.wait()
        server.shutdown()
