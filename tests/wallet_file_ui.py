#!/usr/bin/env python3
"""The wallet as a file of its own (`qchain wallet-file`), opened from the disk in headless Chrome: it asks for a node and says what is wrong with
an address that is none, a node that is off, a node that is too old, and one that counts coins in another way than its network's rules; then a payment through
the node, checked there. On a node of another network it asks before it goes on. Nothing in the file is loaded from anywhere, and a script that a node
sends does not run, nor one written into the page.
usage: API=http://127.0.0.1:8080 B=<qchain> [SHOTS=<folder>] python3 tests/wallet_file_ui.py
needs a running node with --faucet that has not paid this IP lately; python playwright, google-chrome."""
import http.server,json,os,subprocess,tempfile,threading,time,urllib.error,urllib.request
from playwright.sync_api import sync_playwright
A=os.environ.get("API","http://127.0.0.1:8080"); S=os.environ.get("SHOTS"); B=os.environ.get("B","target/release/qchain"); api=lambda p,b=None: json.load(urllib.request.urlopen(urllib.request.Request(A+"/api/"+p,data=json.dumps(b).encode() if b else None)))
D=tempfile.mkdtemp(prefix="qchain-file-"); F=D+"/my wallet.html"; print(subprocess.run([B,"wallet-file","--out",F],capture_output=True,text=True,check=True).stdout.strip())
real=api("status"); lie={}
class Liar(http.server.BaseHTTPRequestHandler):
    "a node that passes everything on, except for what it lies about"
    def log_message(self,*a): pass
    def go(self,body=None):
        try: r=urllib.request.urlopen(urllib.request.Request(A+self.path,data=body)); c,t=r.status,r.read()
        except urllib.error.HTTPError as e: c,t=e.code,e.read()
        if self.path=="/api/status": t=json.dumps({k:v for k,v in (json.loads(t)|lie).items() if v is not None}).encode()
        self.send_response(c); self.send_header("Access-Control-Allow-Origin","*"); self.end_headers(); self.wfile.write(t)
    def do_GET(self): self.go()
    def do_POST(self): self.go(self.rfile.read(int(self.headers["Content-Length"])))
srv=http.server.ThreadingHTTPServer(("127.0.0.1",0),Liar); threading.Thread(target=srv.serve_forever,daemon=True).start(); L=f"http://127.0.0.1:{srv.server_port}"
# the faucet is not for other sites, what a wallet file needs is
def post(path,body,origin):
    try: r=urllib.request.urlopen(urllib.request.Request(A+path,data=json.dumps(body).encode(),headers={"Origin":origin})); return r.status,r.headers.get("Access-Control-Allow-Origin")
    except urllib.error.HTTPError as e: return e.code,e.headers.get("Access-Control-Allow-Origin")
for o in ("null","https://evil.example"):
    assert post("/api/faucet",{"address":"cd"*32},o)==(403,None),o; c=post("/api/tx",{"tx":"00"},o); assert c[0]!=403 and c[1]=="*",c
with sync_playwright() as pw:
    br=pw.chromium.launch(executable_path="/usr/bin/google-chrome",args=["--no-sandbox"]); errs=[]; asked=[]
    c=br.new_context(viewport={"width":1280,"height":900}); p=c.new_page(); s=lambda n: S and p.screenshot(path=f"{S}/f-{n}.png")
    p.on("pageerror",lambda e: errs.append("JS "+str(e))); p.on("console",lambda m: errs.append(m.text) if m.type=="error" and "Failed to load resource" not in m.text and "ERR_CONNECTION_REFUSED" not in m.text else None); p.on("request",lambda r: asked.append(r.url))
    def until(js,secs=30):
        for _ in range(secs*10):
            if p.evaluate(js): return
            p.wait_for_timeout(100)
        raise SystemExit(f"timeout: {js} | {p.inner_text('body')[:900]}")
    def node(url): p.fill("#n-url",url); p.click("#b-connect"); until("!/^Asking/.test(document.getElementById('m-node').textContent)"); return p.inner_text("#m-node") if p.locator("#v-node").is_visible() else ""
    p.goto("file://"+F.replace(" ","%20")); p.wait_for_selector("#v-welcome:not(.hide)"); assert "no node can change it" in p.inner_text("#v-welcome") and "comes from the node" not in p.inner_text("#v-welcome") and p.locator("#to-explorer").is_hidden(); s("welcome")
    assert p.evaluate("document.fonts.ready.then(()=>[...document.fonts].filter(f=>f.status==='loaded').length)")>=1
    p.click("#b-new"); p.check("#saved"); p.fill("#pw1","correct horse"); p.fill("#pw2","correct horse"); p.click("#b-create"); p.wait_for_selector("#v-node:not(.hide)",timeout=60000); me=p.evaluate("keys.address"); s("node")
    assert all(u.startswith(("file:","data:")) for u in asked),asked; print("made without a node, nothing loaded")
    for bad in ("","ftp://x","https://u:p@x.example","javascript:alert(1)","http://"): assert "not an address of a node" in node(bad),bad
    assert "No answer from http://127.0.0.1:1" in node("http://127.0.0.1:1/x")
    for l,want in (({"protocol":None},"too old"),({"protocol":9},"does not know"),({"coin":real["coin"]*10},"another way"),({"decimals":real["decimals"]+2},"another way"),({"min_fee":7},"another way"),({"gas_per_unit":5},"another way")):
        lie=l; t=node(L); assert want in t,(l,t)
    s("strange"); lie={}; t=node(A.replace("http://","")); assert not t,t; p.wait_for_selector("#v-main:not(.hide)"); print("connected to",A)
    # the faucet's page, with the address filled in
    with c.expect_page() as x: p.click("#b-faucet")
    x=x.value; x.wait_for_selector("#fa-a"); assert x.url==f"{A}/#/faucet/{me}" and x.input_value("#fa-a")==me and x.evaluate("opener")is None; x.click("#fa button"); until("acct&&acct.balance>0"); x.close()
    # a payment
    to="ab"*32; have=api("account/"+to)["balance"]; p.fill("#s-to",to); p.fill("#s-amt","12"); p.click("#b-send"); p.wait_for_selector("#cf[open]"); p.click("#cf-yes"); until("document.getElementById('m-act').className.includes('ok')"); assert api("account/"+to)["balance"]==have+12*real["coin"]
    links=p.evaluate("[...document.querySelectorAll('a[href]')].filter(a=>a.offsetParent&&!a.closest('.skip')&&!a.hash.startsWith('#main')).map(a=>[a.href,a.target,a.rel])"); assert len(links)>=3 and all(h.startswith(A+"/") and t=="_blank" and "noreferrer" in r for h,t,r in links),links; s("main"); print("paid through it:",p.inner_text("#m-act").split("\n")[0])
    # nothing but the file's own scripts runs
    p.evaluate("""()=>{window.BAD=0;const d=document.createElement('div');d.innerHTML='<img src=x onerror="BAD=1">';document.body.append(d);const e=document.createElement('script');e.textContent='BAD=2';document.body.append(e);const f=document.createElement('script');f.src='"""+A+"""/ui/ui.js';f.onload=()=>BAD=3;document.body.append(f)}"""); p.wait_for_timeout(800); assert p.evaluate("BAD")==0; n=len(errs); assert n and all("Content Security Policy" in e for e in errs),errs; errs.clear(); print("other scripts do not run")
    # it remembers the node; the node is on another network now
    p.reload(); p.fill("#upw","correct horse"); p.click("#b-unlock"); p.wait_for_selector("#v-main:not(.hide)",timeout=60000); assert p.evaluate("NODE")==A
    p.click("#b-node"); lie={"chain_id":4242}; t=node(L); assert "another network (4242)" in t and p.inner_text("#b-connect")=="Use network 4242",t; s("other")
    p.fill("#n-url",L+"/"); assert p.inner_text("#b-connect")=="Connect"; node(L); p.click("#b-connect"); p.wait_for_selector("#v-main:not(.hide)"); assert p.evaluate("chainId")==4242 and p.evaluate("NODE")==L
    lie={}; p.reload(); p.fill("#upw","correct horse"); p.click("#b-unlock"); p.wait_for_selector("#v-node:not(.hide)",timeout=60000); assert f"another network ({real['chain_id']})" in p.inner_text("#m-node"); print("asks before another network")
    p.set_viewport_size({"width":390,"height":844}); assert p.evaluate("document.documentElement.scrollWidth")==390; s("m")
    assert not errs,errs
print("WALLET FILE: ALL PASS")
