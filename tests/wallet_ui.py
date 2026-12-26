#!/usr/bin/env python3
"""The wallet page from first visit to payment, in headless Chrome: 24 words, passwords, faucet, a payment that is declined and one
that is signed, too many coins, a delegation, the QR code read back, copying, showing the words, locking by hand and by
itself, bringing the wallet back from its words, a phone's width. Checked against the node's API where the chain changes.
usage: API=http://127.0.0.1:8080 [SHOTS=<folder>] python3 tests/wallet_ui.py
needs a running node with --faucet that has not paid this IP lately; python playwright, opencv, zxing-cpp, google-chrome."""
import json,math,os,time,urllib.request
from playwright.sync_api import sync_playwright
A=os.environ.get("API","http://127.0.0.1:8080"); S=os.environ.get("SHOTS"); api=lambda p: json.load(urllib.request.urlopen(A+"/api/"+p))
def waitf(p,js,timeout=30000):
    t=time.time()
    while not p.evaluate(js):
        if time.time()-t>timeout/1000: raise SystemExit("timeout: "+js+" | "+p.inner_text("#m-act"))
        p.wait_for_timeout(100)
with sync_playwright() as pw:
    br=pw.chromium.launch(executable_path="/usr/bin/google-chrome",args=["--no-sandbox"]); errs=[]
    c=br.new_context(viewport={"width":1280,"height":900},permissions=["clipboard-read","clipboard-write"]); p=c.new_page()
    p.on("console",lambda m: errs.append(m.text) if m.type=="error" else None); p.on("pageerror",lambda e: errs.append("JS "+str(e))); p.on("dialog",lambda d:d.accept())
    s=lambda n: S and p.screenshot(path=f"{S}/w-{n}.png")
    p.goto(A+"/wallet"); p.wait_for_timeout(600); s("welcome")
    p.click("#b-new"); p.wait_for_timeout(200); s("create"); words=p.locator("#words span").all_inner_texts(); assert len(words)==24
    p.click("#b-create"); assert "write down" in p.inner_text("#m-create")
    p.check("#saved"); p.fill("#pw1","correct horse"); p.fill("#pw2","correct hors"); p.click("#b-create"); assert "same" in p.inner_text("#m-create")
    p.fill("#pw2","correct horse"); p.click("#b-create"); p.wait_for_selector("#v-main:not(.hide)",timeout=60000)
    me=p.evaluate("keys.address"); p.wait_for_timeout(500); s("empty")
    p.click("#b-faucet"); waitf(p,"document.getElementById('bal').textContent!=='0'",timeout=30000)
    p.fill("#s-to","ab"*31); p.wait_for_timeout(200); print(p.inner_text("#s-who"))
    p.fill("#s-to","ab"*32); p.fill("#s-amt","1,250"); p.wait_for_timeout(600); print(p.inner_text("#s-who"),"|",p.inner_text("#s-left")); s("send")
    p.click("#b-send"); p.wait_for_selector("#cf[open]"); p.wait_for_timeout(200); s("review")
    n=api("account/"+me)["nonce"]; p.click("#cf button[value=no]"); p.wait_for_timeout(1500); assert api("account/"+me)["nonce"]==n; print("declined: nothing sent")
    p.click("#b-send"); p.wait_for_selector("#cf[open]"); p.click("#cf-yes"); waitf(p,"document.getElementById('m-act').className.includes('ok')",timeout=30000); print(p.inner_text("#m-act")); assert api("account/"+"ab"*32)["balance"]==1250*api("status")["coin"]
    v=api("validators")["validators"][0]["address"]
    p.fill("#s-to",v); p.fill("#s-amt","99999999"); p.click("#b-send"); waitf(p,"document.getElementById('m-act').className.includes('bad')"); print(p.inner_text("#m-act"))
    p.fill("#s-to","12"); p.focus("#s-amt"); p.keyboard.press("Enter"); waitf(p,"document.activeElement.id==='s-to' && document.getElementById('m-act').className.includes('bad')"); p.fill("#s-to",v)
    p.click("#b-max"); print("all:",p.input_value("#s-amt")); p.fill("#s-to",""); p.fill("#s-amt","")
    # many wait: the wallet pays more by itself and says so, but never more than ten times the lowest fee, whatever the node says
    low,coin=api("status")["min_fee"],api("status")["coin"]; show=lambda u:f"{u/coin:,.6f}".rstrip("0").rstrip("."); busy=[2500]
    def crowd(r): x=r.fetch(); j=x.json(); j["price"]=busy[0]; r.fulfill(response=x,json=j)
    p.route("**/api/account/"+me,crowd); have=api("account/"+me)
    for price,times,text in ((2500,2.5,"2.5"),(900000,10,"10")):
        busy[0]=price; fee=math.ceil(low*times); p.fill("#s-to","ab"*32); p.fill("#s-amt","1"); p.click("#b-send"); p.wait_for_selector("#cf[open]"); t=p.inner_text("#cf-rows"); want=3 if low==1 and price==2500 else fee
        assert f"{show(want)} coin" in t.split("Network fee")[1][:20] and f"pays {text} times the usual fee" in t,t; s("busy") if price==2500 else None
        if price!=2500: p.click("#cf button[value=no]"); continue
        p.click("#cf-yes"); waitf(p,"document.getElementById('m-act').className.includes('ok')",timeout=30000); assert api("account/"+me+"/txs")[0]["fee"]==want
    p.click("#b-max"); assert abs(float(p.input_value("#s-amt").replace(",",""))*coin-(api("account/"+me)["balance"]-10*low))<1; p.unroute("**/api/account/"+me); p.fill("#s-to",""); p.fill("#s-amt",""); p.wait_for_timeout(4500); print("many wait: the fee goes up, to ten times at most")
    p.click("[data-t=deleg]"); p.fill("#d-amt","500"); p.click("#b-deleg"); p.wait_for_selector("#cf[open]"); p.click("#cf-yes"); waitf(p,"document.getElementById('m-act').className.includes('bad')"); print(p.inner_text("#m-act")); p.fill("#d-amt","1500"); p.click("#b-deleg"); p.wait_for_selector("#cf[open]"); p.click("#cf-yes"); waitf(p,"document.getElementById('m-act').className.includes('ok')",timeout=30000); print(p.inner_text("#m-act")); p.wait_for_timeout(800); assert p.locator("#m-act .done .mark").count()==2 and "/#/tx/" in p.get_attribute("#m-act a","href") and "1,500" in p.inner_text("#d-val label:has(:checked)"); s("earn"); assert api("account/"+me)["delegations"][0]["amount"]==1500*api("status")["coin"]
    wait=api("status")["unbonding"]; p.fill("#d-amt","1500"); p.click("#b-undeleg"); p.wait_for_selector("#cf[open]"); assert f"after {wait}" in p.inner_text("#cf") and "come back" in p.inner_text("#cf"); p.click("#cf-yes"); waitf(p,"document.getElementById('m-act').className.includes('ok')"); u=api("account/"+me)["unbonding"]
    if u:  # on a busy network of protocol 3 the 20 blocks can be over already
        x=c.new_page(); x.goto(p.url.split("/wallet")[0]+"/#/address/"+me); waitf(x,"document.body.innerText.includes('On their way back')"); t=x.inner_text("body"); assert (time.strftime("%Y",time.gmtime(u[0]["release_ms"]/1000)) in t.split("free on")[1][:20] and abs(u[0]["release_ms"]/1000-time.time()-7*86400)<120) if "release_ms" in u[0] else "free at block" in t; S and x.screenshot(path=f"{S}/w-back.png"); x.close()
    print("taken back, free after",wait)
    p.focus("#tab-deleg"); p.keyboard.press("ArrowLeft"); assert p.evaluate("document.activeElement.id")=="tab-shared" and p.url.endswith("#shared"); [p.keyboard.press("ArrowLeft") for _ in range(3)]; assert p.evaluate("document.activeElement.id")=="tab-receive" and p.url.endswith("#receive"); p.wait_for_timeout(200); s("receive")
    import cv2, numpy as np, zxingcpp  # not OpenCV's own reader: it finds nothing in about 5% of good codes
    im=cv2.resize(cv2.imdecode(np.frombuffer(p.locator("#qr svg").screenshot(),np.uint8),1),None,fx=3,fy=3,interpolation=cv2.INTER_NEAREST); t=[r.text for r in zxingcpp.read_barcodes(im)]; assert t==[p.inner_text('#addr')] and t[0].lower()==me, t; print("QR code reads back as the address")
    p.click("#addr-copy button"); assert p.evaluate("navigator.clipboard.readText()")==t[0]
    assert not p.locator("#pk").is_visible(); p.click("#pk-box summary"); K=p.inner_text("#pk"); p.click("#pk-copy button"); assert p.evaluate("navigator.clipboard.readText()")==K==api(f"account/{me}/public-key")["public_key"] and len(K)==3904; s("key"); p.set_viewport_size({"width":390,"height":844}); assert p.evaluate("document.documentElement.scrollWidth")==390; s("key-m"); p.set_viewport_size({"width":1280,"height":900}); print("public key: the wallet's is the chain's")
    p.click("[data-t=contract]"); p.wait_for_timeout(200); s("contract")
    p.click("[data-t=safety]"); p.click("#b-phrase"); p.wait_for_selector("#pd[open]"); p.fill("#pd-pw","nope"); p.keyboard.press("Enter"); waitf(p,"document.getElementById('m-act').textContent.includes('not the password')")
    p.click("#b-phrase"); p.fill("#pd-pw","correct horse"); p.click("#pd-yes"); p.wait_for_selector("#phrase:not(.hide)"); assert p.locator("#phrase span").all_inner_texts()==words; s("safety")
    p.click("[data-t=send]"); assert p.inner_text("#phrase")==""
    p.click("#s-known button"); assert p.input_value("#s-to")=="ab"*32 and p.evaluate("document.activeElement.id")=="s-amt"; p.keyboard.type("1234567"); assert p.input_value("#s-amt")=="1,234,567"; print("an address paid before fills in with one click")
    p.click("#b-lock"); p.wait_for_selector("#v-unlock:not(.hide)"); assert p.evaluate("seed===null&&keys===null") and p.inner_text("#hist")=="" and p.inner_text("#s-known")=="" and p.input_value("#s-to")==""; s("unlock")
    p.fill("#upw","wrong one"); p.click("#b-unlock"); waitf(p,"document.getElementById('m-unlock').textContent.includes('not the password')")
    p.fill("#upw","correct horse"); p.keyboard.press("Enter"); p.wait_for_selector("#v-main:not(.hide)")
    p.evaluate("lastUse-=16*60*1000"); p.wait_for_selector("#v-unlock:not(.hide)",timeout=9000); print("locks itself")
    p.on("dialog",lambda d:None); p.click("summary"); p.click("#b-forget"); p.wait_for_selector("#v-welcome:not(.hide)")
    p.click("#b-import"); p.fill("#imp"," ".join(words).upper()); p.fill("#ipw1","another pass"); p.click("#b-doimport"); p.wait_for_selector("#v-main:not(.hide)",timeout=60000); assert p.evaluate("keys.address")==me; print("words bring it back")
    p.click("#theme"); p.wait_for_timeout(1500); s("dark"); p.set_viewport_size({"width":390,"height":844}); p.wait_for_timeout(300); s("m"); assert p.evaluate("document.documentElement.scrollWidth")==390; p.click("#theme"); p.evaluate("scrollTo(0,400)"); p.wait_for_timeout(200); s("m2")
    bad=[e for e in errs if "Failed to load resource" not in e]  # refusals tested above are 400s and 404s
    assert not bad, bad
print("WALLET UI: ALL PASS")
