#!/usr/bin/env python3
"""Tokens (QTS-1) in the wallet and the explorer, in headless Chrome: a token somebody sends is not in the list before it is kept, one
with the same symbol is told apart, a payment in tokens like one in coins with every mistake refused before it is signed, the
activity, adding a token by its address, events that lie, and the explorer's pages. Every amount is checked against the
contract, asked through the node's API.
usage: bash tests/web_net.sh token_ui.py     or, with that network running: API=… DIR=<its folder> B=<qchain> python3 tests/token_ui.py
[SHOTS=<folder>] writes pictures. needs python playwright, google-chrome."""
import json,os,subprocess,time,urllib.request
from playwright.sync_api import sync_playwright
A=os.environ.get("API","http://127.0.0.1:8590"); S=os.environ.get("SHOTS"); D=os.environ["DIR"]; B=os.environ["B"]; NODE=os.environ.get("NODE","127.0.0.1:9590")
def api(p,body=None): return json.load(urllib.request.urlopen(urllib.request.Request(A+"/api/"+p,data=body and json.dumps(body).encode())))
ST=api("status"); C=ST["coin"]
T=lambda n: open(f"{D}/contracts/{n}").read().strip()
RUPI,COPY,OLD,CTR,EVIL=map(T,("rupi","copy","qtk","ctr","evil"))
def held(t,a): return int.from_bytes(bytes.fromhex(api("view",{"contract":t,"method":"balance_of","input":a})["return"]),"little")
def cli(who,token,to,n):
    r=subprocess.run([B,"call","--dir",D,"--node",NODE,"--from",who,"--contract",token,"--method","transfer","--arg","addr:"+to,"--arg",f"u64:{n}"],capture_output=True,text=True); assert "SUCCEEDED" in r.stdout,r.stdout+r.stderr
with sync_playwright() as pw:
    br=pw.chromium.launch(executable_path="/usr/bin/google-chrome",args=["--no-sandbox"]); errs=[]
    def page(w,h,dark=False):
        p=br.new_context(viewport={"width":w,"height":h},color_scheme="dark" if dark else "light").new_page()
        p.on("console",lambda m: errs.append(m.text) if m.type=="error" and "Failed to load resource" not in m.text else None); p.on("pageerror",lambda e: errs.append("JS "+str(e))); return p
    def until(p,js,secs=30):
        for _ in range(secs*10):
            if p.evaluate(js): return
            p.wait_for_timeout(100)
        raise SystemExit("timeout: "+js+" | "+p.inner_text("body")[:900])
    p=page(1280,900); s=lambda n: S and p.screenshot(path=f"{S}/t-{n}.png",full_page=True)
    msg=lambda: p.inner_text("#m-act")
    p.goto(A+"/wallet"); p.click("#b-new"); p.check("#saved"); p.fill("#pw1","correct horse"); p.fill("#pw2","correct horse"); p.click("#b-create"); p.wait_for_selector("#v-main:not(.hide)",timeout=60000)
    me=p.evaluate("keys.address"); p.click("#b-faucet"); until(p,"document.getElementById('bal').textContent!=='0'"); until(p,"document.getElementById('tok-list').textContent.includes('None yet')"); assert p.is_hidden("#s-what")
    # sent by others: shown apart, not offered for sending
    cli("alice",RUPI,me,50025); cli("bob",COPY,me,5)
    until(p,"document.querySelectorAll('#tok-new-list [data-keep]').length===2"); assert "None yet" in p.inner_text("#tok-list") and p.is_hidden("#s-what"); assert p.inner_text("#hist").count("a token new to you")==2,p.inner_text("#hist")
    p.click("#tok-new summary"); s("new"); p.click(f"[data-keep='{RUPI}']"); assert "500.25" in p.inner_text(f"[data-tok='{RUPI}']") and "Not the one you know" in p.inner_text("#tok-new-list"); print("two tokens with one name: only the one that was kept can be sent")
    assert p.locator("#s-what button").count()==2
    # choosing it, and what is refused before anything is signed
    p.click(f"[data-tok='{RUPI}']"); assert p.inner_text("#s-unit")=="How many RUPI?" and p.evaluate("document.activeElement.id")=="s-to"; p.click("#b-max"); assert p.input_value("#s-amt")=="500.25"
    n0=api("account/"+me)["nonce"]
    def refuse(to,amt,why):
        p.fill("#s-to",to); p.fill("#s-amt",amt); p.evaluate("say('m-act','')"); p.click("#b-send"); until(p,"document.getElementById('m-act').className.includes('bad')"); assert why in msg(),msg()
    to="cd"*32
    refuse(to,"12.345","at most 2 digits after the point"); refuse(to,"500.26","You have only 500.25 RUPI"); refuse(to,"","Enter how many"); refuse(to,"0.00","Enter how many"); refuse(to,"1e3","Enter how many"); refuse(RUPI,"1","the token itself"); refuse("cd","1","64 characters"); assert api("account/"+me)["nonce"]==n0; print("mistakes are refused, nothing signed")
    def review(to,amt):
        p.fill("#s-to",to); p.fill("#s-amt",amt); p.click("#b-send"); p.wait_for_selector("#cf[open]"); return p.inner_text("#cf")
    r=review(CTR,"1"); assert "This address is a contract" in r,r; p.click("#cf button[value=no]")
    r=review(to,"1,2.50"); assert "Send 12.5 RUPI?" in r and "two tokens called RUPI" in r and "Nobody has used" in r and RUPI in r and to in r and (" coins" if C>1 else "1 coin") in r,r; s("review")
    c0=api("account/"+me)["balance"]; p.click("#cf-yes"); until(p,"document.getElementById('m-act').className.includes('ok')"); assert "You sent 12.5 RUPI. Final in block" in msg(),msg(); assert (held(RUPI,to),held(RUPI,me))==(1250,48775) and (api("account/"+me)["balance"]==c0-1 if C==1 else C/5<c0-api("account/"+me)["balance"]<C); print("sent:",msg().replace("\n"," "))
    until(p,f"document.querySelector(\"[data-tok='{RUPI}'] .amt\").textContent==='487.75'"); until(p,"document.getElementById('hist').textContent.includes('−12.5 RUPI')"); h=p.inner_text("#hist"); assert "Called transfer" not in h and "+500.25 RUPI" in h; s("sent")
    p.click("[data-what='']"); assert p.inner_text("#s-unit")=="How many coins?" and p.input_value("#s-amt")==""
    assert p.locator("#s-known button").count()==1; print("an address paid in tokens is offered again")
    # hidden for good, also from the activity
    p.click(f"[data-drop='{COPY}']"); until(p,"!document.getElementById('hist').textContent.includes('new to you')",8); assert p.is_hidden("#tok-new")
    # events are only words: one that says I sent something, one of a contract that is no token
    fake={"tx":"ee"*32,"time":int(time.time()*1000),"height":10**6,"from":me,"to":to,"amount":"99"}; got=p.evaluate("([a,b])=>{const was=moves,k=tokens;tokens=[...k,{address:a.token,symbol:'RUPI',decimals:0,balance:'0'}];moves=[a,b];const r=withTokens([]).length;moves=was;tokens=k;return r}",[{**fake,"token":"aa"*32},{**fake,"token":"bb"*32,"from":to,"to":me}]); assert got==0,got; print("invented movements are not shown")
    # by address
    p.click("#tok-add summary"); add=lambda a: (p.evaluate("say('m-tok','')"),p.fill("#tok-a",a),p.keyboard.press("Enter"),until(p,"document.getElementById('m-tok').textContent!==''"),p.inner_text("#m-tok"))[-1]
    assert "does not answer like a token" in add(CTR); assert "No contract" in add("cd"*32); assert "QTK is in your list" in add(OLD); assert "<img" in add(EVIL) and p.evaluate("window.BAD")is None; assert "another token that is also called RUPI" in add(COPY); s("added")
    p.click("#b-lock"); p.wait_for_selector("#v-unlock:not(.hide)"); assert p.evaluate("tokens.length+moves.length")==0 and "RUPI" not in p.evaluate("document.getElementById('v-main').textContent")
    p.fill("#upw","correct horse"); p.keyboard.press("Enter"); until(p,"document.querySelectorAll('#tok-list .row').length===4"); p.set_viewport_size({"width":390,"height":844}); p.wait_for_timeout(300); assert p.evaluate("document.documentElement.scrollWidth")==390; s("phone"); p.set_viewport_size({"width":1280,"height":900}); p.click("#theme"); p.click(f"[data-tok='{RUPI}']"); p.wait_for_timeout(300); s("dark")
    # the explorer
    tx=api(f"account/{me}/token-transfers")["transfers"]; mine=next(x for x in tx if x["from"]==me)
    for w,h,dark in ((1440,900,False),(390,844,False),(1440,900,True)):
        q=page(w,h,dark); shot=lambda n: S and q.screenshot(path=f"{S}/t-x-{n}-{w}{'-dark' if dark else ''}.png",full_page=True)
        def go(u): q.goto(A+"/#/faucet"); q.goto(A+"/#/"+u); q.wait_for_timeout(900); assert q.evaluate("document.documentElement.scrollWidth<=innerWidth"),(u,w); return q.inner_text("body")+" "+q.evaluate("document.getElementById('page').textContent") # rows further down are not laid out yet
        t=go("tx/"+mine["tx"]); assert "Token payment" in t and q.inner_text(".flow .mid b")=="12.5" and "RUPI" in q.inner_text(".flow .mid") and q.locator(f".flow .end a[href='#/address/{to}']").count()==1,t; shot("tx")
        t=go("address/"+RUPI); f=t.replace("\n"," "); gone=[x for x in ("Digital Rupi","1,000,007.27 RUPI","newly made","destroyed","Who can make more") if x not in f]; assert not gone,(w,gone,t); shot("token")
        t=go("address/"+me); assert "487.75" in t and "Tokens in and out" in t and "−12.5 RUPI" in t and "+500.25 RUPI" in t,t; shot("holder")
        t=go("address/"+EVIL); assert "<img" in t and q.evaluate("window.BAD") is None
        q.close()
    sup=int(api("token/"+RUPI)["token"]["supply"]); assert sup==100_000_000+777-50
    assert not errs,errs
print("TOKEN PAGES: ALL PASS")
