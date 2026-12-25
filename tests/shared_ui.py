#!/usr/bin/env python3
"""Shared wallets (the contract `multisig`) in three people's wallets, in headless Chrome: making one, joining by link and by address,
paying coins and tokens with two of three, taking a yes back, a node that lies about what is to be approved, a call the page cannot explain,
changing the owners, and contracts that only look like a shared wallet. What happened is checked through the node's API.
usage: bash tests/web_net.sh shared_ui.py     or, with that network running: API=… DIR=<its folder> B=<qchain> python3 tests/shared_ui.py
[SHOTS=<folder>] writes pictures. needs python playwright, google-chrome."""
import hashlib,json,os,subprocess,urllib.request
from playwright.sync_api import sync_playwright
A=os.environ.get("API","http://127.0.0.1:8590"); S=os.environ.get("SHOTS"); D=os.environ["DIR"]; B=os.environ["B"]; NODE=os.environ.get("NODE","127.0.0.1:9590"); T=["--dir",D,"--node",NODE]
def api(p,body=None): return json.load(urllib.request.urlopen(urllib.request.Request(A+"/api/"+p,data=body and json.dumps(body).encode())))
C=api("status")["coin"]
def cli(*a):
    r=subprocess.run([B,*a],capture_output=True,text=True); assert r.returncode==0 and "FAILED" not in r.stdout and "rejected" not in r.stdout,r.stdout+r.stderr
W=lambda n: next(l.split()[2] for l in open(D+"/init.txt") if l.startswith("wallet "+n))
N=lambda n: open(f"{D}/contracts/{n}").read().strip()
RUPI,CTR,TRAP,OLD=map(N,("rupi","ctr","trap","qtk")); DAVE=W("dave")
view=lambda c,m,i="": bytes.fromhex(api("view",{"contract":c,"method":m,"input":i})["return"])
def coins(a): n=api("account/"+a)["balance"]/C; return int(n) if n==int(n) else n
rupi=lambda a: int.from_bytes(view(RUPI,"balance_of",a),"little")
with sync_playwright() as pw:
    br=pw.chromium.launch(executable_path="/usr/bin/google-chrome",args=["--no-sandbox"]); errs=[]
    def until(p,js,secs=30):
        for _ in range(secs*10):
            if p.evaluate(js): return
            p.wait_for_timeout(100)
        raise SystemExit("timeout: "+js+" | "+p.inner_text("#m-act")+" | "+p.inner_text("#t-shared")[:1500])
    def person(name):
        p=br.new_context(viewport={"width":1280,"height":900},permissions=["clipboard-read","clipboard-write"]).new_page(); p.on("dialog",lambda d:d.accept())
        p.on("console",lambda m: errs.append(name+": "+m.text) if m.type=="error" and "Failed to load resource" not in m.text else None); p.on("pageerror",lambda e: errs.append(name+" JS "+str(e)))
        p.goto(A+"/wallet"); p.click("#b-new"); p.check("#saved"); p.fill("#pw1","correct horse"); p.fill("#pw2","correct horse"); p.click("#b-create"); p.wait_for_selector("#v-main:not(.hide)",timeout=60000)
        me=p.evaluate("keys.address"); cli("send",*T,"--from","alice","--to",me,"--amount","9000"); return p,me
    (a,PA),(b,PB),(c,PC)=map(person,("ann","ben","cat"))
    shot=lambda p,n: S and p.screenshot(path=f"{S}/s-{n}.png",full_page=True)
    msg=lambda p: p.inner_text("#m-act")
    def clear(p): p.evaluate("say('m-act','')")
    def bad(p,sel,why): clear(p); p.click(sel); until(p,"document.getElementById('m-act').className.includes('bad')"); assert why in msg(p),msg(p)
    def go(p,sel,*need):
        "press, read what is to be signed, sign, wait until it is final"
        clear(p); p.click(sel); p.wait_for_selector("#cf[open]"); t=p.inner_text("#cf")
        for x in need: assert x in t,(x,t)
        p.click("#cf-yes"); until(p,"/ (ok|bad)$/.test(document.getElementById('m-act').className.trim())"); return msg(p)
    # making one
    for p in (a,b,c): until(p,"document.getElementById('bal').textContent==='9,000'")
    a.click("[data-t=shared]"); shot(a,"empty"); a.click("#g-make summary"); a.fill("#g-name","Family")
    bad(a,"#b-g-make","at least one more owner"); a.fill("#g-others",PB+"\n12ab"); bad(a,"#b-g-make","is not an address"); a.fill("#g-others",f"{PB}\n{PB}"); bad(a,"#b-g-make","named twice")
    a.fill("#g-others",f"{PB}\n{PC}"); assert a.input_value("#g-need")=="2"; a.select_option("#g-need","1"); assert "everything alone" in a.inner_text("#g-risk"); a.select_option("#g-need","3"); assert "loses the key" in a.inner_text("#g-risk"); a.select_option("#g-need","2"); shot(a,"make")
    m=go(a,"#b-g-make","2 of 3",PA,PB,PC,"2 coins"); assert '"Family" is ready' in m,m; until(a,"!!groupData")
    G=a.evaluate("group"); i=api("contract/"+G); assert i["admin"] is None and view(G,"owners_of").hex()==(2).to_bytes(8,"little").hex()+PA+PB+PC; print("made: 2 of 3, nobody can replace its code")
    a.click("#b-g-in"); assert a.input_value("#s-to")==G; until(a,"document.getElementById('s-who').textContent.includes('Family')"); a.fill("#s-amt","5000"); go(a,"#b-send","5,000",G); assert coins(G)==5000
    # joining
    a.click("[data-t=shared]"); a.click("#g-head [data-copy*=shared]"); link=a.evaluate("navigator.clipboard.readText()"); assert link==f"{A}/wallet#shared-{G}"
    b.goto("about:blank"); b.goto(link); b.fill("#upw","correct horse"); b.click("#b-unlock"); until(b,"!!keys"); assert b.input_value("#g-addr")==G; b.fill("#g-addname","Family"); b.click("#b-g-add"); until(b,"!!groupData"); assert "5,000" in b.inner_text("#g-worth")
    c.click("[data-t=shared]"); c.click("#g-add summary")
    for x,why in ((OLD,"not a shared wallet that this page knows"),(TRAP,"can replace its code and take everything"),(DAVE,"No contract"),("zz","64 characters")): c.fill("#g-addr",x); bad(c,"#b-g-add",why)
    c.fill("#g-addr",G); c.click("#b-g-add"); until(c,"!!groupData"); print("the others joined; contracts that only look like one are refused")
    # paying with two of three
    a.click("#g-pay summary"); a.fill("#g-to",DAVE); a.fill("#g-amt","5001"); bad(a,"#b-g-pay","It has only 5,000 coins"); a.fill("#g-to",G); bad(a,"#b-g-pay","the shared wallet itself")
    a.fill("#g-to",DAVE); a.fill("#g-amt","1250"); d0=coins(DAVE); m=go(a,"#b-g-pay","1,250 coins",DAVE,"Family",*(["Deposit for storage"] if api("status")["deposit_per_byte"] else [])); assert "1 more owner must agree" in m,m
    card="document.querySelectorAll('#g-open .prop').length"
    until(b,card+"===1"); t=b.inner_text("#g-open"); assert "1,250 coins" in t and DAVE in t and t.count("agreed")>=1 and b.locator("[data-do=execute]").count()==0,t; shot(b,"asked")
    assert coins(DAVE)==d0; m=go(b,"[data-do=approve]","1,250",DAVE); assert "it can be carried out" in m,m
    until(c,"!!document.querySelector('[data-do=execute]')"); shot(c,"enough"); m=go(c,"[data-do=execute]","1,250",DAVE); assert "Paid 1,250 coins" in m,m; assert (coins(DAVE)-d0,coins(G))==(1250,3750); until(a,card+"===0"); print("paid 1,250 with two of three")
    # tokens
    cli("call",*T,"--from","alice","--contract",RUPI,"--method","transfer","--arg","addr:"+G,"--arg","u64:10000")
    until(a,"document.getElementById('g-worth').textContent.includes('1 other token')"); a.click("#tok-add summary"); a.fill("#tok-a",RUPI); a.click("#b-tok"); until(a,"document.getElementById('g-worth').textContent.includes('100 RUPI')")
    a.select_option("#g-what",RUPI); a.fill("#g-to",DAVE); a.fill("#g-amt","12.345"); bad(a,"#b-g-pay","at most 2 digits"); a.fill("#g-amt","100.01"); bad(a,"#b-g-pay","It has only 100 RUPI"); a.fill("#g-amt","12.5"); r0=rupi(DAVE); go(a,"#b-g-pay","12.5 RUPI",DAVE,RUPI)
    until(c,card+"===1"); assert "12.5 RUPI" in c.inner_text("#g-open"); go(c,"[data-do=approve]","12.5 RUPI",RUPI); until(c,"!!document.querySelector('[data-do=execute]')"); m=go(c,"[data-do=execute]","12.5 RUPI"); assert "Paid 12.5 RUPI" in m,m; assert (rupi(DAVE)-r0,rupi(G))==(1250,8750); print("paid 12.5 tokens")
    # what a shared wallet pays is in the receiver's list, with its name
    a.select_option("#g-what",""); a.fill("#g-to",PB); a.fill("#g-amt","33"); go(a,"#b-g-pay","33 coins",PB); until(c,card+"===1"); go(c,"[data-do=approve]","33 coins"); until(c,"!!document.querySelector('[data-do=execute]')"); go(c,"[data-do=execute]","33 coins")
    until(b,"document.getElementById('hist').textContent.includes('+33')"); t=b.inner_text("#hist"); assert "from Family" in t.split("+33")[0],t; x=api("account/"+PB+"/contract-payments"); assert x["from_block"]==1 and [(p["from"],p["to"],p["amount"]) for p in x["payments"]]==[(G,PB,33*C)]; assert api("tx/"+x["payments"][0]["tx"])["receipt"]["sent"]==[{"from":G,"to":PB,"amount":33*C}]; print("the receiver sees it")
    # a yes taken back
    a.select_option("#g-what",""); a.fill("#g-to",DAVE); a.fill("#g-amt","7"); go(a,"#b-g-pay","7 coins"); until(a,card+"===1"); go(a,"[data-do=revoke]","removes it"); until(a,card+"===0")
    # a node that lies to ben: it shows another receiver than the chain has
    a.fill("#g-to",DAVE); a.fill("#g-amt","9"); go(a,"#b-g-pay","9 coins"); lie={"digest":False}
    def liar(route):
        q=json.loads(route.request.post_data)
        if q["method"]!="proposal": return route.continue_()
        h=bytes.fromhex(api("view",q)["return"]); h=h[:88]+bytes.fromhex(PB)+h[120:]
        if lie["digest"]: h=hashlib.sha3_256(b"qchain/multisig/v1"+bytes.fromhex(q["contract"]+q["input"])+h[72:81]+h[88:]).digest()+h[32:]
        route.fulfill(json={"ok":True,"return":h.hex(),"error":""})
    b.route("**/api/view",liar); until(b,"document.getElementById('g-open').textContent.includes('Do not use this node')"); assert b.locator("[data-do]").count()==0; shot(b,"liar")
    lie["digest"]=True; until(b,"!!document.querySelector('[data-do=approve]')"); m=go(b,"[data-do=approve]",PB); assert "this is not the proposal you were shown" in m,m; b.unroute("**/api/view"); print("a lying node gets no approval")
    pid=int.from_bytes(view(G,"open","ff"*8)[8:16],"little"); assert int.from_bytes(view(G,"proposal",pid.to_bytes(8,"little").hex())[64:72],"little")==1
    until(b,f"document.getElementById('g-open').textContent.includes('{DAVE}')")
    # a call this page cannot explain
    a.click("[data-t=contract]"); a.fill("#c-addr",G); a.fill("#c-meth","propose_call"); a.fill("#c-args",f"addr:{CTR}\nu64:0\nu64:9\nstr:increment"); go(a,"#b-call"); until(b,"document.getElementById('g-open').textContent.includes('cannot say what this does')"); assert "increment" in b.inner_text("#g-open"); shot(b,"call")
    # other owners: cat leaves; what was open is void
    a.click("[data-t=shared]"); a.click("#g-owners summary"); until(a,"document.getElementById('g-new').value!==''"); assert a.input_value("#g-new").split()==[PA,PB,PC]; bad(a,"#b-g-own","the owners it has now"); a.fill("#g-new",f"{PA}\n{PB}"); a.select_option("#g-newneed","2"); go(a,"#b-g-own","2 of 2","Leaves",PC,"loses the key","becomes void")
    until(b,card+"===3"); go(b,"[data-p]:has-text('New owners') [data-do=approve]",PA,PB); until(b,"!!document.querySelector('[data-do=execute]')"); m=go(b,"[data-do=execute]"); assert "owners are changed" in m,m; until(b,card+"===0")
    until(c,"document.getElementById('g-own').textContent.includes('not an owner')"); assert c.is_hidden("#g-act"); print("owners changed, the one who left can only look")
    h=a.inner_text("#hist"); assert "Asked to pay: Family" in h and "Asked for new owners: Family" in h,h
    # pictures, locking, a phone's width, the explorer
    a.fill("#g-to",DAVE); a.fill("#g-amt","20"); go(a,"#b-g-pay"); until(a,card+"===1"); shot(a,"ann"); a.set_viewport_size({"width":390,"height":844}); a.wait_for_timeout(300); assert a.evaluate("document.documentElement.scrollWidth")==390; shot(a,"phone"); a.click("#theme"); a.set_viewport_size({"width":1280,"height":900}); a.wait_for_timeout(300); shot(a,"dark")
    a.click("#b-lock"); a.wait_for_selector("#v-unlock:not(.hide)"); t=a.evaluate("document.getElementById('v-main').textContent"); assert "Family" not in t and G not in t and a.evaluate("group===null")
    a.fill("#upw","correct horse"); a.click("#b-unlock"); until(a,"!!keys"); a.click("[data-t=shared]"); until(a,"!!groupData"); a.click("#b-g-forget"); until(a,"!group"); assert a.is_visible("#g-none")
    a.goto(A+"/#/address/"+G); until(a,"document.querySelector('#stage h1')?.textContent.trim()==='Shared wallet'"); t=a.evaluate("document.getElementById('page').textContent"); assert "2 of 2 owners" in t and "−1,250" in t and "−33" in t,t; a.wait_for_timeout(300); shot(a,"explorer"); a.goto(A+"/#/address/"+TRAP); until(a,"document.getElementById('page').textContent.includes('Not safe')")
    assert not errs,errs
print("SHARED WALLETS: ALL PASS")
