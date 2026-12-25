#!/usr/bin/env python3
"""Contracts that describe themselves (contracts/ABOUT.md) in the explorer and the wallet, in headless Chrome: forms with the method's own
names, answers and transactions read by name, mistakes refused before anything is signed, a link from the explorer to the
wallet's form, writing by hand as before, and a contract whose description tries to be HTML. Numbers are checked against the contract.
usage: bash tests/web_net.sh about_ui.py     or, with that network running: API=… DIR=<its folder> B=<qchain> python3 tests/about_ui.py
[SHOTS=<folder>] writes pictures. needs python playwright, google-chrome."""
import json,os,subprocess,time,urllib.request
from playwright.sync_api import sync_playwright
A=os.environ.get("API","http://127.0.0.1:8590"); S=os.environ.get("SHOTS"); D=os.environ["DIR"]; B=os.environ["B"]; NODE=os.environ.get("NODE","127.0.0.1:9590")
def api(p,body=None): return json.load(urllib.request.urlopen(urllib.request.Request(A+"/api/"+p,data=body and json.dumps(body).encode())))
C=api("status")["coin"] # units in a coin: 1, from protocol 5 on 1,000,000
T=lambda n: open(f"{D}/contracts/{n}").read().strip()
def cli(*a):
    r=subprocess.run([B,a[0],"--dir",D,"--node",NODE,*a[1:]],capture_output=True,text=True); assert "SUCCEEDED" in r.stdout,r.stdout+r.stderr; return r.stdout
u=lambda *n: "".join(x.to_bytes(8,"little").hex() for x in n)
def view(c,m,i=""): r=api("view",{"contract":c,"method":m,"input":i}); assert r["ok"],r; return r["return"]
n1=lambda h: int.from_bytes(bytes.fromhex(h[:16]),"little")
FAR=10**9; Z="0"*64; W="contracts/build/"; RUPI=T("rupi")
cli("deploy","--from","alice","--wasm",W+"escrow.wasm","--name","escrow")
cli("deploy","--from","alice","--wasm",W+"collection.wasm","--arg","u64:9","--arg","str:BIRD Nine Birds","--name","birds")
cli("deploy","--from","alice","--wasm",W+"exchange.wasm","--arg","hex:"+Z,"--arg","hex:"+RUPI,"--arg","str:LP Rupi Pool","--name","pool")
POOL,ESC,BIRDS=map(T,("pool","escrow","birds"))
cli("call","--from","alice","--contract","rupi","--method","approve","--arg","hex:"+POOL,"--arg","u64:0","--arg","u64:500000")
cli("call","--from","alice","--contract","pool","--method","add","--amount","10000","--arg",f"u64:{10000*C}","--arg","u64:500000","--arg","u64:0","--arg",f"u64:{FAR}")
# a contract whose words try to be HTML: the counter with another description
EVIL="<img src=x onerror=BAD=1>"; about=f"qchain-about 1\n{EVIL}\nread count() -> n u64: {EVIL}\nwrite increment() -> n u64: {EVIL}\nread nothing_there()\n".encode()
def leb(n): return bytes([n&127|128,n>>7]) if n>127 else bytes([n])
body=bytes([12])+b"qchain.about"+about; open(D+"/liar.wasm","wb").write(open(W+"counter.wasm","rb").read()+b"\0"+leb(len(body))+body)
cli("deploy","--from","carol","--wasm",D+"/liar.wasm","--name","liar"); LIAR=T("liar")
with sync_playwright() as pw:
    br=pw.chromium.launch(executable_path="/usr/bin/google-chrome",args=["--no-sandbox"]); errs=[]
    def page(w,h,dark=False):
        p=br.new_context(viewport={"width":w,"height":h},color_scheme="dark" if dark else "light").new_page()
        p.on("console",lambda m: errs.append(m.text) if m.type=="error" and "Failed to load resource" not in m.text else None); p.on("pageerror",lambda e: errs.append("JS "+str(e))); return p
    def until(p,js,secs=30):
        for _ in range(secs*10):
            if p.evaluate(js): return
            p.wait_for_timeout(100)
        raise SystemExit("timeout: "+js+" | "+p.inner_text("body")[:1500])
    fits=lambda p: p.evaluate("document.documentElement.scrollWidth<=innerWidth")
    x=page(1280,1000); shot=lambda p,n: S and p.screenshot(path=f"{S}/a-{n}.png",full_page=True)
    meth=lambda m: f'#m-{m}'
    # explorer: the pool in its own words
    x.goto(A+"/#/address/"+POOL); x.wait_for_selector(meth("quote")); card=x.inner_text("#main")
    assert "What it can do" in card and "nobody has checked" not in card and "The same code as the example exchange in qchain v" in card and "A pool of two sides where anybody can change one into the other" in card,card[:900]
    assert not x.query_selector("#cv") and not x.query_selector(meth("init"))
    x.click(meth("pool")+" summary"); until(x,f"document.querySelector('{meth('pool')} .answer').textContent.includes('Has a')"); t=x.inner_text(meth("pool")+" .answer")
    assert "nobody (all zeros)" in t and f"{10000*C:,}" in t and "500,000" in t and x.query_selector(f'{meth("pool")} .answer a[href="#/address/{RUPI}"]'),t
    x.click(meth("quote")+" summary"); f=x.query_selector_all(meth("quote")+" input"); assert len(f)==2
    f[0].fill("0"); f[1].fill("ten"); x.click(meth("quote")+" button"); until(x,f"document.querySelector('{meth('quote')} .answer').textContent.includes('Amount: write a whole number')"); assert x.evaluate("document.activeElement.id")==f[1].get_attribute("id")
    f[1].fill("18446744073709551616"); x.click(meth("quote")+" button"); x.wait_for_timeout(200); assert "write a whole number" in x.inner_text(meth("quote")+" .answer")
    f[1].fill(f"{1000*C:,}"); x.click(meth("quote")+" button"); want=n1(view(POOL,"quote",u(0,1000*C))); until(x,f"document.querySelector('{meth('quote')} .answer').textContent.includes('{want:,}')"); shot(x,"explorer-pool")
    f[0].fill("7"); x.click(meth("quote")+" button"); until(x,f"document.querySelector('{meth('quote')} .answer').textContent.includes('the side must be 0 or 1')")
    # a contract without a description is asked as before; one with HTML in it shows the letters
    x.goto(A+"/#/address/"+T("qtk")); x.wait_for_selector("#cv-m"); assert "What it can do" not in x.inner_text("#main")
    x.fill("#cv-m","name"); x.click("#cv button"); until(x,"document.getElementById('cv-out').textContent.includes('QTK')") # reached inside the explorer: until v0.27.0 this form did nothing
    x.goto(A+"/#/address/"+LIAR); x.wait_for_selector(meth("count")); t=x.inner_text("#main"); assert t.count(EVIL)>=3 and "which nobody has checked" in t and "Unknown to this node" in t and "othing there" not in t,t[:800]
    x.click(meth("count")+" summary"); until(x,f"document.querySelector('{meth('count')} .answer').textContent.includes('N')"); assert not x.evaluate("window.BAD||0") and not x.query_selector("img")
    print("explorer: forms and answers by name, mistakes said, HTML shown as text")
    # wallet: from the explorer's link to the form
    p=page(1280,1000); msg=lambda: p.inner_text("#m-act")
    p.goto(A+"/wallet"); p.click("#b-new"); p.check("#saved"); p.fill("#pw1","correct horse"); p.fill("#pw2","correct horse"); p.click("#b-create"); p.wait_for_selector("#v-main:not(.hide)",timeout=60000)
    me=p.evaluate("keys.address"); p.click("#b-faucet"); until(p,"document.getElementById('bal').textContent!=='0'")
    x.goto(A+"/#/address/"+POOL); x.wait_for_selector(meth("swap")); x.click(meth("swap")+" summary"); href=x.get_attribute(meth("swap")+" a","href"); assert href==f"/wallet#contract-{POOL}-swap",href
    p.goto("about:blank"); p.goto(A+href); p.fill("#upw","correct horse"); p.click("#b-unlock"); p.wait_for_selector("#c-pick"); assert p.input_value("#c-pick")=="swap" and p.is_visible("#c-amt") and not p.is_visible("#c-meth")
    lab=p.inner_text("#c-fields"); assert all(w in lab for w in ("Side","Amount","Least","Last block")),lab; assert "This is the example exchange from qchain's own repository" in p.inner_text("#c-about")
    def fill(*v):
        for i,s in enumerate(v): p.fill(f"#cf-{i}",s)
    fill("0","1000","","99999999"); p.click("#b-call"); until(p,"document.getElementById('m-act').textContent.includes('Least: write a whole number')"); assert p.evaluate("document.activeElement.id")=="cf-2" and not p.evaluate("document.getElementById('cf').open")
    want=n1(view(POOL,"quote",u(0,1000*C))); fill("0",str(1000*C),str(want),"99999999"); p.fill("#c-amt","1000"); shot(p,"wallet-swap")
    p.click("#b-call"); p.wait_for_selector("#cf[open]"); r=p.inner_text("#cf"); assert "Call swap?" in r and "Side" in r and f"{want:,}" in r and "99,999,999" in r and "1,000" in r,r; shot(p,"wallet-review"); p.click("#cf-yes")
    until(p,"document.getElementById('m-act').textContent.includes('succeeded')",60); assert f"Out: {want:,}" in msg(),msg(); assert n1(view(RUPI,"balance_of",me))==want
    # reading: the button for it, nothing to sign
    p.select_option("#c-pick","pool"); assert p.is_hidden("#b-call") and p.is_hidden("#c-coins"); p.click("#b-view"); until(p,"document.getElementById('m-act').textContent.includes('Has a: "+f"{11000*C:,}"+"')"); assert "Shares" in msg()
    # an escrow, with an address, a hash and a try before
    p.fill("#c-addr",ESC); until(p,"document.getElementById('c-pick')&&!!document.querySelector('#c-pick option[value=dispute]')"); p.select_option("#c-pick","open")
    bob,carol=(api("contract/"+T(c))["deployer"] for c in ("ctr","copy")); fill(Z,str(50*C),bob,carol[:-1],"7"*64,"99999999","100"); p.fill("#c-amt","50"); p.click("#b-call"); until(p,"document.getElementById('m-act').textContent.includes('Arbiter: it needs 64 characters')")
    p.fill("#cf-3",carol); assert p.is_hidden("#b-view")
    p.click("#b-call"); p.wait_for_selector("#cf[open]"); r=p.inner_text("#cf"); assert bob in r and carol in r and "nobody (all zeros)" in r,r; p.click("#cf-yes"); until(p,"document.getElementById('m-act').textContent.includes('succeeded')",60); assert "Id: 0" in msg(),msg()
    p.select_option("#c-pick","deals_of"); fill(me,"0"); p.click("#b-view"); until(p,"document.getElementById('m-act').textContent.includes('Count: 1')")
    # by hand as before, also on a contract that says nothing
    p.fill("#c-addr",T("qtk")); until(p,"document.getElementById('c-hand').open&&document.getElementById('c-about').classList.contains('hide')"); p.fill("#c-meth","name"); p.click("#b-view"); until(p,"document.getElementById('m-act').textContent.includes('QTK')")
    p.fill("#c-addr",LIAR); until(p,"!!document.getElementById('c-pick')&&document.querySelectorAll('#c-pick option').length===2"); assert EVIL in p.inner_text("#c-about") and "Nobody has checked them" in p.inner_text("#c-about") and not p.evaluate("window.BAD||0") and not p.query_selector("#c-about img"); p.select_option("#c-pick","count"); assert EVIL in p.inner_text("#c-fields")
    print("wallet: the form from the link, a swap and an escrow by name, reading, by hand")
    # the transaction in the explorer, by name
    tx=[t for t in api(f"account/{me}/txs") if t["kind"].get("method")=="swap"][0]["id"]; x.goto(A+"/#/tx/"+tx); until(x,"document.getElementById('main').textContent.includes('What the contract did')"); t=x.inner_text("#main"); assert "Last block" in t and "99,999,999" in t and "Out" in t and f"{want:,}" in t and "The contract says" in t,t; shot(x,"explorer-tx")
    q=page(390,800,True); q.goto(A+"/#/address/"+POOL); q.wait_for_selector(meth("quote")); q.click(meth("quote")+" summary"); assert fits(q); shot(q,"phone")
    p.set_viewport_size({"width":390,"height":800}); p.fill("#c-addr",ESC); until(p,"!!document.querySelector('#c-pick option[value=dispute]')"); p.select_option("#c-pick","open"); assert fits(p); shot(p,"phone-wallet")
    assert not errs,errs; print("transactions by name, phones, no errors\nCONTRACTS THAT DESCRIBE THEMSELVES: ALL PASS")
