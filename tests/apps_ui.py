#!/usr/bin/env python3
"""Swapping and collections in two people's wallets, in headless Chrome: making a pool of coins and a token and filling it, joining by link,
swapping both ways with every amount compared with the contract's own answer, an order too large for the pool, a price that moved further than
allowed, taking a part out, contracts that only look like a pool; then a collection: making things from files, telling the right file from a
changed one, giving one away. And addresses with a typing mistake in every field.
usage: bash tests/web_net.sh apps_ui.py     or, with that network running: API=… DIR=<its folder> B=<qchain> python3 tests/apps_ui.py
[SHOTS=<folder>] writes pictures. needs python playwright, google-chrome."""
import hashlib,json,os,struct,subprocess,tempfile,urllib.request,zlib
from playwright.sync_api import sync_playwright
A=os.environ.get("API","http://127.0.0.1:8590"); S=os.environ.get("SHOTS"); D=os.environ["DIR"]; B=os.environ["B"]; NODE=os.environ.get("NODE","127.0.0.1:9590"); T=["--dir",D,"--node",NODE]
def api(p,body=None): return json.load(urllib.request.urlopen(urllib.request.Request(A+"/api/"+p,data=body and json.dumps(body).encode())))
ST=api("status"); C=ST["coin"]
def cli(*a):
    r=subprocess.run([B,*a],capture_output=True,text=True); assert r.returncode==0 and "FAILED" not in r.stdout and "rejected" not in r.stdout,r.stdout+r.stderr
W=lambda n: next(l.split()[2] for l in open(D+"/init.txt") if l.startswith("wallet "+n))
N=lambda n: open(f"{D}/contracts/{n}").read().strip()
RUPI,TRAP,DAVE=N("rupi"),N("trap"),W("dave"); u=lambda n: struct.pack("<Q",n).hex()
def view(c,m,i=""):
    r=api("view",{"contract":c,"method":m,"input":i}); assert r["ok"],r; return bytes.fromhex(r["return"])
num=lambda b: int.from_bytes(b,"little")
coins=lambda a: api("account/"+a)["balance"]; rupi=lambda a: num(view(RUPI,"balance_of",a))
def inpool(p): v=view(p,"pool"); return [num(v[64+8*i:72+8*i]) for i in range(3)]
def png(w,h,f):
    raw=b"".join(b"\0"+b"".join(bytes(f(x,y)) for x in range(w)) for y in range(h)); c=lambda t,d: struct.pack(">I",len(d))+t+d+struct.pack(">I",zlib.crc32(t+d))
    return b"\x89PNG\r\n\x1a\n"+c(b"IHDR",struct.pack(">IIBBBBB",w,h,8,2,0,0,0))+c(b"IDAT",zlib.compress(raw))+c(b"IEND",b"")
with sync_playwright() as pw, tempfile.TemporaryDirectory() as tmp:
    br=pw.chromium.launch(executable_path="/usr/bin/google-chrome",args=["--no-sandbox"]); errs=[]
    def until(p,js,secs=30):
        for _ in range(secs*10):
            if p.evaluate(js): return
            p.wait_for_timeout(100)
        raise SystemExit("timeout: "+js+" | "+p.inner_text("#m-act")+" | "+p.inner_text("#acts")[:1500])
    def person(name):
        p=br.new_context(viewport={"width":1280,"height":900},permissions=["clipboard-read","clipboard-write"]).new_page(); p.on("dialog",lambda d:d.accept())
        p.on("console",lambda m: errs.append(name+": "+m.text) if m.type=="error" and "Failed to load resource" not in m.text else None); p.on("pageerror",lambda e: errs.append(name+" JS "+str(e)))
        p.goto(A+"/wallet"); p.click("#b-new"); p.check("#saved"); p.fill("#pw1","correct horse"); p.fill("#pw2","correct horse"); p.click("#b-create"); p.wait_for_selector("#v-main:not(.hide)",timeout=60000)
        me=p.evaluate("keys.address"); cli("send",*T,"--from","alice","--to",me,"--amount","9000"); until(p,"document.getElementById('bal').textContent==='9,000'"); return p,me
    shot=lambda p,n: S and (p.wait_for_timeout(200),p.screenshot(path=f"{S}/a-{n}.png",full_page=True))
    msg=lambda p: p.inner_text("#m-act")
    def bad(p,sel,why): p.evaluate("say('m-act','')"); p.click(sel); until(p,"document.getElementById('m-act').className.includes('bad')"); assert why in msg(p),msg(p)
    def go(p,sel,*need,steps=1):
        "press, read what is to be signed, sign, wait until it is final; for each of its transactions"
        p.evaluate("say('m-act','')"); p.click(sel)
        for i in range(steps):
            p.wait_for_selector("#cf[open]",timeout=30000); t=p.inner_text("#cf")
            for x in need if i==steps-1 else []: assert x in t,(x,t)
            if i==steps-1: shot(p,"sign")
            p.click("#cf-yes"); p.wait_for_selector("#cf:not([open])",state="attached")
        until(p,"!document.getElementById('cf').open&&/ (ok|bad)$/.test(document.getElementById('m-act').className.trim())&&!/last step/.test(document.getElementById('m-act').textContent)"); return msg(p)
    (a,PA),(b,PB)=map(person,("ann","ben"))
    cli("call",*T,"--from","alice","--contract",RUPI,"--method","transfer","--arg","addr:"+PA,"--arg","u64:2000000")
    # the address as it is handed out: capitals that show a mistake
    a.click("[data-t=receive]"); shown=a.inner_text("#addr"); assert shown.lower()==PA and shown!=PA and shown==api("account/"+PA)["address_checked"]; i=next(i for i,c in enumerate(shown) if c.isupper()); typo=shown[:i]+shown[i].lower()+shown[i+1:]
    b.fill("#s-to",typo); until(b,"document.getElementById('s-who').textContent.includes('typing mistake')"); b.fill("#s-amt","1"); bad(b,"#b-send","typing mistake")
    b.fill("#s-to",shown); until(b,"document.getElementById('s-who').textContent.includes('in use')"); b.fill("#s-to",""); b.fill("#s-amt","")
    for q,ok in ((typo,False),(shown,True),(PA.upper(),True)):
        try: r=api("search/"+q); assert ok and r=={"kind":"address","id":PA},(q,r)
        except urllib.error.HTTPError as e: assert not ok and "typing mistake" in e.read().decode()
    assert "typing mistake" in subprocess.run([B,"balance",*T,"--who",typo],capture_output=True,text=True).stderr; print("an address with one wrong letter is refused in the wallet, the search and the command line")
    # a pool of coins and a token
    a.click("[data-t=swap]"); assert a.is_visible("#w-none") and a.is_hidden("#w-one"); shot(a,"empty"); a.click("#w-make summary"); assert "need a token" in a.inner_text("#w-kinds"); bad(a,"#b-w-make","must be different")
    a.click("#tok-add summary"); a.fill("#tok-a",RUPI); a.click("#b-tok"); until(a,"[...document.getElementById('w-kb').options].some(o=>o.text.includes('RUPI'))"); a.select_option("#w-kb",RUPI)
    m=go(a,"#b-w-make","Coins",RUPI,"RUPI"); assert "The pool is there" in m,m; until(a,"!!poolData"); P=a.evaluate("pool"); con=api("contract/"+P); assert con["admin"] is None and con["known"]["name"]=="exchange" and view(P,"name")==b"COIN RUPI pool",con; assert a.is_hidden("#w-swap") and "sets the price" in a.inner_text("#w-head"); shot(a,"new-pool")
    a.fill("#w-a","9001"); a.fill("#w-b","10,000"); bad(a,"#b-w-add","You have only"); a.fill("#w-a","2000"); a.fill("#w-b","10000.001"); bad(a,"#b-w-add","at most 2 digits"); a.fill("#w-b","10000")
    m=go(a,"#b-w-add","2,000 coins","10,000 RUPI","You set the price",steps=2); assert "in the pool" in m,m; assert inpool(P)[:2]==[2000*C,1000000]; until(a,"document.getElementById('w-head').textContent.includes('1 coin is about 5 RUPI')"); assert "100% of the pool" in a.inner_text("#w-mine") or "% of the pool" in a.inner_text("#w-mine"); shot(a,"pool"); print("a pool of coins and a token, filled in two steps")
    # ben comes by the link; contracts that are none are refused
    b.click("[data-t=swap]"); b.click("#w-add summary")
    for x,why in ((RUPI,"not a pool that this page knows"),(TRAP,"not a pool that this page knows"),(DAVE,"No contract"),("zz","64 characters"),(typo,"typing mistake")): b.fill("#w-in",x); bad(b,"#b-w-add2",why)
    cli("deploy",*T,"--from","bob","--wasm","contracts/build/exchange.wasm","--admin","bob","--arg","hex:"+"0"*64,"--arg","addr:"+RUPI,"--arg","str:FAKE Fake pool","--name","fakepool"); b.fill("#w-in",N("fakepool")); bad(b,"#b-w-add2","can replace its code and take everything")
    b.goto("about:blank"); b.goto(f"{A}/wallet#pool-{P}"); b.fill("#upw","correct horse"); b.click("#b-unlock"); until(b,"!!keys&&document.getElementById('w-in').value!==''"); b.click("#b-w-add2"); until(b,"!!poolData"); assert "Compare the token contracts" in msg(b)
    # coins for tokens: what the page says is what the contract says and pays
    b.fill("#w-amt","99999"); assert "You have only 9,000 coins" in b.inner_text("#w-why"); b.fill("#w-amt","100"); want=num(view(P,"quote",u(0)+u(100*C))); out=lambda p: int(p.inner_text("#w-out").replace(",","").replace(".","").ljust(1)) if "." in p.inner_text("#w-out") else int(p.inner_text("#w-out").replace(",",""))*100
    t=b.inner_text("#w-out"); assert abs(float(t.replace(",",""))*100-want)<1e-6,(t,want); shot(b,"order")
    m=go(b,"#b-w-swap","100 coins","RUPI","At least"); assert f"You swapped 100 coins for {want/100:g} RUPI" in m,m; assert rupi(PB)==want and inpool(P)[:2]==[2100*C,1000000-want]; until(b,"document.getElementById('tok-list').textContent.includes('RUPI')"); print("swapped 100 coins for",want/100,"RUPI, as the contract had said")
    # the other way round: two steps, and the allowance is used up
    b.click("#b-w-turn"); until(b,"document.getElementById('w-give').textContent==='RUPI'"); b.fill("#w-amt","200"); want=num(view(P,"quote",u(1)+u(20000))); have=coins(PB); m=go(b,"#b-w-swap","200 RUPI","coins","Step 2 of 2",steps=2); assert "You swapped 200 RUPI" in m,m; assert num(view(RUPI,"allowance",PB+P))==0 and have-coins(PB)+want<=12*C and inpool(P)[0]==2100*C-want; print("and back, with an allowance for exactly this order")
    # too large for the pool; and a price that moves while ben reads
    b.click("#b-w-turn"); b.fill("#w-amt","4000"); until(b,"!document.getElementById('w-worse').classList.contains('hide')"); assert "less than the price above" in b.inner_text("#w-worse"); shot(b,"large")
    b.fill("#w-amt","50"); b.evaluate("say('m-act','')"); b.click("#b-w-swap"); b.wait_for_selector("#cf[open]"); cli("call",*T,"--from","alice","--contract",P,"--method","swap","--arg","u64:0","--arg",f"u64:{500*C}","--arg","u64:1","--arg","u64:99999999","--amount","500")
    was=(rupi(PB),inpool(P)); b.click("#cf-yes"); until(b,"/ (ok|bad)$/.test(document.getElementById('m-act').className.trim())"); assert "less than you asked for" in msg(b),msg(b); assert (rupi(PB),inpool(P))==was; print("the price moved meanwhile: nothing was swapped")
    # ann earned from the swaps; a second filling follows the price, half of it comes out
    a.click("[data-t=swap]"); until(a,f"poolData&&String(poolData.has[0])==='{inpool(P)[0]}'"); a.click("#w-addbox summary"); a.fill("#w-a","26"); h=inpool(P); assert abs(float(a.input_value("#w-b").replace(",",""))*100-26*C*h[1]/h[0])<=1; go(a,"#b-w-add","26 coins","cheaper",steps=2); s0=num(view(P,"balance_of",PA)); k=inpool(P); assert k[2]>h[2] and k[0]*k[1]//k[2]**2>=h[0]*h[1]//h[2]**2
    m=go(a,"#w-part [data-part='50']","You get about","Take 50%"); assert "You took out" in m,m; assert num(view(P,"balance_of",PA))==s0-s0*50//100; m=go(a,"#w-part [data-part='100']"); assert num(view(P,"balance_of",PA))==0 and inpool(P)[2]==1000 and min(inpool(P)[:2])>0; until(a,"document.getElementById('w-outbox').classList.contains('hide')"); print("filled again at the price of the pool, then everything taken out")
    # a collection
    files=[]
    for i,(x,y,z) in enumerate(((3,1,2),(1,4,2),(5,2,1))):
        files.append(f"{tmp}/bird{i}.png"); open(files[-1],"wb").write(png(96,96,lambda X,Y:((X*x+Y)%256,(Y*y+X)%256,((X*Y>>5)*z*20)%256)))
    a.click("[data-t=items]"); assert a.is_visible("#o-none"); a.click("#o-make summary"); a.fill("#o-name","Hundred Birds"); a.fill("#o-symbol","bi rd"); a.fill("#o-most","2"); bad(a,"#b-o-make","1 to 10 letters"); a.fill("#o-symbol","bird"); m=go(a,"#b-o-make","Hundred Birds","BIRD"); assert "Hundred Birds is there" in m,m; until(a,"!!collData"); O=a.evaluate("coll"); assert api("contract/"+O)["known"]["name"]=="collection"
    bad(a,"#b-o-mint","Choose a file"); a.set_input_files("#o-new",files[0]); a.fill("#o-link","two words"); bad(a,"#b-o-mint","no spaces"); a.fill("#o-link","https://example.org/bird0.png"); m=go(a,"#b-o-mint","bird0.png",PA); assert "It is made" in m,m; h=hashlib.sha3_256(open(files[0],"rb").read()).digest(); assert view(O,"item",u(0))==bytes.fromhex(PA)+bytes(32)+h+b"https://example.org/bird0.png"
    until(a,"!document.getElementById('o-mint').open"); a.click("#o-mint summary"); a.set_input_files("#o-new",files[1]); a.fill("#o-for",typo); bad(a,"#b-o-mint","typing mistake"); a.fill("#o-for",PB); go(a,"#b-o-mint","bird1.png",PB); assert view(O,"owner_of",u(1)).hex()==PB; until(a,"document.getElementById('o-mint').classList.contains('hide')"); assert "never more than 2" in a.inner_text("#o-head"); print("two things made from files; there can be no third")
    # the right file, a changed one, and giving it away
    a.click("[data-id='0']"); a.set_input_files("#o-file",files[0]); until(a,"document.getElementById('o-same').textContent.includes('The right file')"); assert a.locator("#o-same img").count()==1; shot(a,"thing")
    d=bytearray(open(files[0],"rb").read()); d[-20]^=1; open(f"{tmp}/changed.png","wb").write(d); a.set_input_files("#o-file",f"{tmp}/changed.png"); until(a,"document.getElementById('o-same').textContent.includes('Another file')")
    a.fill("#o-to",O); bad(a,"#b-o-send","the collection itself"); a.fill("#o-to",PB); m=go(a,"#b-o-send","BIRD 0",PB); assert "new owner" in m,m; assert view(O,"owner_of",u(0)).hex()==PB; until(a,"document.getElementById('o-items').textContent.includes('You have none')")
    b.goto("about:blank"); b.goto(f"{A}/wallet#items-{O}"); b.fill("#upw","correct horse"); b.click("#b-unlock"); until(b,"!!keys&&document.getElementById('o-in').value!==''"); b.click("#b-o-add"); until(b,"document.querySelectorAll('#o-items .thing').length===2"); assert "You have 2 of them" in msg(b); shot(b,"things"); b.click("#o-add summary"); b.fill("#o-in",RUPI); bad(b,"#b-o-add","does not keep things that exist once"); print("given away; the other one finds it by the link")
    # the explorer's pages, a phone's width, dark, locking
    b.set_viewport_size({"width":390,"height":844}); b.wait_for_timeout(300); assert b.evaluate("document.documentElement.scrollWidth")==390; shot(b,"things-phone"); b.click("[data-t=swap]"); until(b,"!!poolData"); b.wait_for_timeout(200); assert b.evaluate("document.documentElement.scrollWidth")==390; shot(b,"swap-phone"); b.click("#theme"); b.set_viewport_size({"width":1280,"height":900}); shot(b,"swap-dark")
    b.click("#b-lock"); b.wait_for_selector("#v-unlock:not(.hide)"); t=b.evaluate("document.getElementById('v-main').textContent"); assert O not in t and P not in t and "RUPI" not in t,t
    a.goto(A+"/#/address/"+P); until(a,"document.querySelector('#stage h1')?.textContent.trim()==='Pool'"); t=a.inner_text("#page"); assert "RUPI" in t and "Open it in the wallet" in t,t; shot(a,"explorer-pool"); a.goto(A+"/#/address/"+O); until(a,"document.querySelector('#stage h1')?.textContent.trim()==='Hundred Birds'"); until(a,"document.querySelectorAll('#page .thing').length===2"); shot(a,"explorer-things")
    assert not errs,errs
print("SWAPPING AND COLLECTIONS: ALL PASS")
