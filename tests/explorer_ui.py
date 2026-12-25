#!/usr/bin/env python3
"""The explorer in headless Chrome: every page at three widths and in both themes without errors or sideways scrolling, the row
of blocks on the first page moving by itself, a block under the pointer, walking along the chain with the arrow keys, following
links and going back, the search (also while a slow page is still coming), wrong addresses, a long list, and text from a contract that tries to be HTML. Checked
against the node's API.
usage: API=http://127.0.0.1:8080 [SHOTS=<folder>] python3 tests/explorer_ui.py
needs a running node with --role rpc whose chain has payments, a contract call and a block with more than 60 transactions
among its first 60 blocks; python playwright, google-chrome."""
import json,os,urllib.error,urllib.request
from playwright.sync_api import sync_playwright
A=os.environ.get("API","http://127.0.0.1:8080"); S=os.environ.get("SHOTS"); api=lambda p: json.load(urllib.request.urlopen(A+"/api/"+p))
C=api("status")["coin"]
kinds={}; big=None; hostile=[]
for h in range(1,min(60,api("status")["height"])+1):
    b=api(f"block/{h}"); big=h if b["txs"]>60 else big
    for t in b["transactions"]:
        if t["kind"]["type"]=="transfer" and t["kind"]["amount"]<100*C and "transfer" in kinds: continue
        kinds[t["kind"]["type"]]=t
        if "<" in str(t["kind"].get("method","")): hostile.append(t)
assert big and {"transfer","call","deploy"}<=set(kinds),(big,list(kinds))
pay,call=kinds["transfer"],kinds["call"]
PAGES={"home":"/","blocks":"/#/blocks","txs":"/#/txs","validators":"/#/validators","block":f"/#/block/{big}","payment":"/#/tx/"+pay["id"],"call":"/#/tx/"+call["id"],"contract":"/#/address/"+call["kind"]["to"],"address":"/#/address/"+pay["from"],"validator":"/#/address/"+api("validators")["validators"][0]["address"],"faucet":"/#/faucet"}
with sync_playwright() as pw:
    br=pw.chromium.launch(executable_path="/usr/bin/google-chrome",args=["--no-sandbox"]); errs=[]
    def page(w,h,dark=False):
        p=br.new_context(viewport={"width":w,"height":h},color_scheme="dark" if dark else "light").new_page()
        p.on("console",lambda m: errs.append(m.text) if m.type=="error" and "Failed to load resource" not in m.text else None); p.on("pageerror",lambda e: errs.append("JS "+str(e))); return p
    def until(p,js,secs=12):
        for _ in range(secs*10):
            if p.evaluate(js): return
            p.wait_for_timeout(100)
        raise SystemExit("timeout: "+js)
    for tag,w,h,dark in (("wide",1440,900,False),("dark",1440,900,True),("tablet",820,1100,False),("phone",390,844,False)):
        p=page(w,h,dark)
        for n,u in PAGES.items():
            p.goto(A+"/#/faucet"); p.goto(A+u); p.wait_for_timeout(900)
            assert p.evaluate("document.documentElement.scrollWidth<=innerWidth"),f"{n} at {w} px scrolls sideways"
            assert "Not found" not in p.inner_text("#stage"),n
            if S: p.screenshot(path=f"{S}/x-{n}-{tag}.png")
        print(tag,"ok")
    p=page(1440,900); p.goto(A+"/"); p.wait_for_timeout(900)
    # the row of blocks: moves on by itself, tells about a block, opens it
    top=p.evaluate("tip.height"); until(p,f"tip.height>{top} && document.querySelector('.scene a[data-i=\"0\"]')?.getAttribute('href')==='#/block/'+tip.height",40)
    until(p,"document.querySelectorAll('.scene .next .edge').length===5"); p.wait_for_timeout(1500)
    spot=p.evaluate("(()=>{const a=document.querySelector('.scene a[data-i=\"2\"]'),r=a.getBoundingClientRect();return [r.x+r.width*.6,r.y+r.height*.55]})()"); p.mouse.move(*spot); p.wait_for_timeout(150)
    n=int(p.inner_text("#card b").split()[1].replace(",","")); b=api(f"block/{n}"); assert ("No transactions" if not b["txs"] else f"{b['txs']:,} transaction") in p.inner_text("#card"),p.inner_text("#card")
    p.mouse.click(*spot); until(p,"location.hash.startsWith('#/block/')"); p.mouse.move(5,5)
    # the arrow keys, and the ends of the chain
    p.goto(A+f"/#/block/{big}"); p.wait_for_timeout(700); p.keyboard.press("ArrowRight"); until(p,f"document.querySelector('#stage h1')?.textContent==='Block '+({big}-1).toLocaleString('en-US')"); p.keyboard.press("ArrowLeft"); until(p,f"document.querySelector('#stage h1')?.textContent==='Block '+({big}).toLocaleString('en-US')")
    p.goto(A+"/#/block/0"); p.wait_for_timeout(600); p.keyboard.press("ArrowRight"); p.wait_for_timeout(400); assert p.url.endswith("/block/0")
    # a long list shows its beginning first
    p.goto(A+f"/#/block/{big}"); p.wait_for_timeout(600); assert p.locator("#page tbody tr").count()==50; p.click("#all"); assert p.locator("#page tbody tr").count()==api(f"block/{big}")["txs"]
    # a payment says what the node says; its stone leads to the address, and back
    p.goto(A+"/#/tx/"+pay["id"]); p.wait_for_timeout(700); assert p.inner_text(".flow .mid b")==f"{pay['kind']['amount']//C:,}" and p.locator(".steps .y").count()==3
    p.click(".flow .end:last-child a"); until(p,"location.hash.startsWith('#/address/') && !!document.querySelector('#stage .worth')"); a=pay["kind"]["to"]; x=api("account/"+a); assert p.url.endswith(a)
    want=x["balance"]+x["stake"]+sum(d["amount"] for d in x["delegations"])+sum(u["amount"] for u in x["unbonding"]); got=float(p.inner_text(".worth").split()[0].replace(",",""))*C; assert abs(got-want)<=5000*C,(got,want)
    p.go_back(); until(p,"document.querySelector('#stage h1')?.textContent==='Payment'")
    # the public key: the address is its fingerprint, the page shows and copies all of it, and says so where there is none
    import hashlib
    def status(path):
        try: return urllib.request.urlopen(A+"/api/"+path).status
        except urllib.error.HTTPError as e: return e.code
    f=pay["from"]; k=api(f"account/{f}/public-key"); K=k["public_key"]; assert k["scheme"]=="ML-DSA-65" and len(K)==3904 and hashlib.sha3_256(b"\1"+bytes.fromhex(K)).hexdigest()==f
    p.context.grant_permissions(["clipboard-read","clipboard-write"]); p.goto(A+"/#/address/"+f); until(p,"!!document.querySelector('.pk')"); assert not p.locator(".pk>.mono").is_visible() and K[:32] in p.inner_text(".pk summary")
    p.click(".pk summary"); assert p.inner_text(".pk>.mono")==K; p.click(".pk ~ .copy"); until(p,"[...document.querySelectorAll('.pk ~ .copy')].some(b=>b.textContent==='Copied')"); assert p.evaluate("navigator.clipboard.readText()")==K
    if S: p.locator(".pk").scroll_into_view_if_needed(); p.screenshot(path=f"{S}/x-key.png")
    first=next(t for t in api(f"account/{f}/txs")[::-1] if t["from"]==f) if api("account/"+f)["nonce"]<100 else next(t for h in range(1,60) for t in api(f"block/{h}")["transactions"] if t["from"]==f and t["nonce"]==0)
    assert api("tx/"+first["id"])["carries_pubkey"]; p.goto(A+"/#/tx/"+first["id"]); until(p,"document.getElementById('page').innerText.includes('first transaction, so') && !!document.querySelector('.pk')"); assert K[:32] in p.inner_text(".pk summary")
    if S: p.wait_for_timeout(900); p.locator(".pk").scroll_into_view_if_needed(); p.screenshot(path=f"{S}/x-key-tx.png")
    m=page(390,844); m.goto(A+"/#/address/"+f); until(m,"!!document.querySelector('.pk')"); m.click(".pk summary"); assert m.inner_text(".pk>.mono")==K and m.evaluate("document.documentElement.scrollWidth<=innerWidth"); m.context.close()
    nobody="12"*32; assert status(f"account/{nobody}/public-key")==404 and status("account/12/public-key")==400 and status(f"account/{call['kind']['to']}/public-key")==404
    p.goto(A+"/#/address/"+nobody); until(p,"document.body.innerText.includes('Not known yet')"); assert p.locator(".pk").count()==0
    p.goto(A+"/#/address/"+call["kind"]["to"]); until(p,"document.body.innerText.includes('None. Only the contract')"); assert p.locator(".pk").count()==0; print("public key ok")
    p.goto(A+"/#/tx/"+pay["id"]); until(p,"document.querySelector('#stage h1')?.textContent==='Payment'")
    # search
    p.keyboard.press("/"); p.keyboard.type(str(big)); p.keyboard.press("Enter"); until(p,f"location.hash==='#/block/{big}'"); p.fill("#q",a); p.keyboard.press("Enter"); until(p,f"location.hash==='#/address/{a}'")
    p.fill("#q","<img src=x onerror=BAD=1>"); p.keyboard.press("Enter"); until(p,"!!document.getElementById('none')"); assert "<img" in p.inner_text("#none")
    # a page that comes late does not wipe what was typed meanwhile, nor its answer; a new block does not either
    SLOW="(()=>{const f=window.fetch;window.fetch=(u,...x)=>String(u).includes('/account/')?new Promise(r=>setTimeout(r,1500)).then(()=>f(u,...x)):f(u,...x)})()"
    p.goto(A+"/"); p.wait_for_timeout(900); p.evaluate(SLOW); p.fill("#q",a); p.keyboard.press("Enter"); until(p,f"location.hash==='#/address/{a}'"); p.fill("#q","nothing here"); p.wait_for_timeout(2600)
    assert p.evaluate("!!document.querySelector('#stage .worth')") and p.input_value("#q")=="nothing here","the late page wiped the search"
    p.goto(A+"/"); p.wait_for_timeout(900); p.evaluate(SLOW); p.fill("#q",a); p.keyboard.press("Enter"); until(p,f"location.hash==='#/address/{a}'"); p.fill("#q","nothing here"); p.keyboard.press("Enter"); p.wait_for_timeout(2600)
    assert p.evaluate("!!document.querySelector('#stage .worth')") and "nothing here" in p.inner_text("#none"),"the late page wiped the answer"
    p.goto(A+"/"); p.wait_for_timeout(900); assert p.locator("#none").count()==0 and p.input_value("#q")==""
    p.fill("#q","nothing here"); p.keyboard.press("Enter"); until(p,"!!document.getElementById('none')"); h=api("status")["height"]; until(p,f"!document.getElementById('tip').textContent.includes('{h:,}')"); p.wait_for_timeout(300); assert p.locator("#none").count()==1,"a new block wiped the answer"
    p.fill("#q",str(big)); p.keyboard.press("Enter"); until(p,f"location.hash==='#/block/{big}'"); until(p,"!document.getElementById('none')")
    for u in ("/#/address/zz","/#/block/999999999","/#/tx/12"): p.goto(A+u); until(p,"document.querySelector('#stage h1')?.textContent==='Not found'")
    p.goto(A+"/#/constructor"); until(p,"document.querySelector('#stage h1')?.textContent?.includes('no such page')")
    # text from contracts stays text
    for t in hostile:
        for u in ("/#/tx/"+t["id"],"/#/address/"+t["kind"]["to"],"/#/block/%d"%api("tx/"+t["id"])["height"]):
            p.goto(A+u); p.wait_for_timeout(600); assert p.evaluate("window.BAD===undefined && !document.querySelector('main img, main svg[onload]')"),u
        assert "<img" in p.inner_text("main"),"the hostile name is not shown"
    print("text from contracts:",f"{len(hostile)} hostile calls shown as text" if hostile else "NOT TESTED, no such call on this chain")
    assert not errs,errs
print("EXPLORER UI: ALL PASS")
