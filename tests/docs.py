#!/usr/bin/env python3
"""Do the documents still say what the program does? Compared with the built binary and the source:
commands and options in the documents and scripts, files and links they name, constants in PROTOCOL_SPEC.md, the version where the
current one is named, environment variables, and lists that must be complete (modules, fuzz targets, test scripts).
What a sentence claims it cannot check.   usage: cargo build --release; python3 tests/docs.py"""
import glob, os, re, subprocess, sys

os.chdir(os.path.dirname(os.path.abspath(__file__)) + "/..")
Q = os.path.abspath(os.environ.get("B", "target/release/qchain"))
bad = []
rd = lambda f: open(f, errors="replace").read()
hlp = lambda *a: subprocess.run([Q, *a, "--help"], capture_output=True, text=True).stdout
subs = lambda h: re.findall(r"^  ([a-z][a-z0-9-]+)(?: |$)", h[h.index("Commands:"):], re.M)
opts = {c: set(re.findall(r"--[a-z][a-z0-9-]+", hlp(c))) for c in subs(hlp())}
opts |= {"db " + c: set(re.findall(r"--[a-z][a-z0-9-]+", hlp("db", c))) for c in subs(hlp("db"))}
opts["node"].add("--peers")  # another name for --seeds
opts = {c: o | {"--help", "--version"} for c, o in opts.items()}
files = [f for f in subprocess.run(["git", "ls-files", "-co", "--exclude-standard"], capture_output=True, text=True).stdout.split() if os.path.exists(f) and not f.startswith("vendor/")]
docs = [f for f in files if f.endswith(".md") or f == "windows/README.txt"]
history = ("docs/RELEASE_NOTES.md", "docs/REVIEW_v0.16.2.md")  # say what was true then
scripts = [f for f in files if f.endswith((".sh", ".bat", ".ps1"))]

# commands and options
for f in docs + scripts:
    if f in history:
        continue
    text = re.sub(r"[\\^]\r?\n\s*", " ", rd(f))
    text = re.sub(r'start "[^"]+"', "start", text)  # a window's title
    for m in re.finditer(r"(?:(?<![\w/.-])qchain(?:\.exe)?|\"?\$(?:B|Q|Exe)\"?) +((?:db +)?[a-z][a-z0-9-]*)([^\n`|;#]*)", text):
        c = " ".join(m[1].split())
        if c not in opts:
            c = c.split()[0]
        if c not in opts:
            if f in scripts or "--" in m[2]:
                if "--" in m[2]:
                    bad.append(f"{f}: no such command: {m[0][:80]}")
            continue
        for o in re.findall(r"(?<![\w-])--[a-z][a-z0-9-]+", m[2]):
            if o not in opts[c] and not (c == "db migrate" and "," in m[2]):
                bad.append(f"{f}: `qchain {c}` has no {o}: {m[0][:90]}")
# files and links
names = {os.path.basename(f) for f in files}
for f in docs:
    if f in history:
        continue
    for p in set(re.findall(r"(?<![\w/.-])((?:[\w-]+/)*[\w-]+\.(?:sh|bat|ps1|py|rs|md|toml))\b", rd(f))):
        if not os.path.exists(p) and not os.path.exists(os.path.join(os.path.dirname(f), p)) and not os.path.exists("src/" + p) and ("/" in p or p not in names):
            bad.append(f"{f}: names a file that is not here: {p}")
    for l in re.findall(r"\]\((?!http)([^)#\s]+)", rd(f)):
        if not os.path.exists(os.path.join(os.path.dirname(f), l)):
            bad.append(f"{f}: broken link: {l}")
# constants
src = "".join(rd(f) for f in files if f.startswith("src/") and f.endswith(".rs"))
spec, n = rd("docs/PROTOCOL_SPEC.md"), 0
for left, right in re.findall(r"^\| *(`[A-Z][A-Z0-9_]+`[^|]*)\| *([^|]+)\|", spec, re.M):
    for k, v in zip(re.findall(r"`([A-Z][A-Z0-9_]+)`", left), re.split(r" / ", right)):
        m = re.search(rf"const {k}: \w+ = ([^;]+);", src)
        v = re.match(r"[\d,]+(?!\^)", v.strip("` "))
        if not m:
            bad.append(f"PROTOCOL_SPEC.md: {k} is not in the source")
        elif v and re.fullmatch(r"[\d_ *<]+", m[1]) and "<<" not in m[1]:
            n += 1
            if eval(m[1]) != int(v[0].replace(",", "")):
                bad.append(f"PROTOCOL_SPEC.md: {k} is {m[1]}, not {v[0]}")
if n < 15:
    bad.append(f"only {n} constants compared: has the table changed?")
# the version, where the current one is meant
ver = re.search(r'^version = "([\d.]+)"', rd("Cargo.toml"), re.M)[1]
for f, pat in {f: r"\A# .*\(.*?v([\d.]+)\)" for f in ("README.md", "docs/ARCHITECTURE.md", "docs/PROTOCOL_SPEC.md", "docs/SECURITY.md", "docs/STORAGE.md", "docs/WHITEPAPER.md")}.items():
    m = re.match(pat, rd(f))
    if not m or m[1] != ver:
        bad.append(f"{f}: its title does not say v{ver}")
for f, pat in (("docs/AUDIT_PREP.md", r"– v([\d.]+)\)"), ("docs/BENCHMARKS.md", r"– v([\d.]+)\)"), ("docs/TESTNET_PLAN.md", r"Status \(v([\d.]+)\)"), ("docs/ROADMAP.md", r"v([\d.]+)\. A prototype"),
               ("DEPLOY.md", r"now ([\d.]+\d);"), ("windows/README.txt", r"qchain v([\d.]+) on"), ("windows/update.bat", r"set VER=([\d.]+)"), ("windows/duo-test.ps1", r"\$Ver = '([\d.]+)'"),
               ("windows/migrate-test.ps1", r"\$Ver = '([\d.]+)'"), ("windows/duo-common.ps1", r"'qchain-v([\d.]+)'")):
    m = re.search(pat, rd(f))
    if not m or m[1] != ver:
        bad.append(f"{f}: says {m and m[1]}, not {ver}")
# lists that must be complete
alldocs = "".join(rd(f) for f in docs)
for v in sorted(set(re.findall(r'"(QCHAIN_[A-Z_]+)"', src))):
    if v not in alldocs:
        bad.append(f"{v} is in no document")
arch = rd("docs/ARCHITECTURE.md")
bad += [f"ARCHITECTURE.md does not name src/{os.path.basename(f)}" for f in glob.glob("src/*.rs") if os.path.basename(f) not in arch]
bad += [f"fuzz/run-all.sh does not run {os.path.basename(f)[:-3]}" for f in glob.glob("fuzz/fuzz_targets/*.rs") if "run " + os.path.basename(f)[:-3] not in rd("fuzz/run-all.sh")]
bad += [f"README.md does not name {f}" for f in glob.glob("tests/*.sh") + glob.glob("tests/*.py") + glob.glob("testnet*.sh") if os.path.basename(f) not in rd("README.md")]
bad += [f"windows/README.txt does not name {f}" for f in glob.glob("windows/*.bat") if os.path.basename(f) not in rd("windows/README.txt")]
# test names in documents exist
for f in docs:
    if f not in history:
        for t in set(re.findall(r"cargo test (?:--release )?([a-z_]+)\b", rd(f))):
            if t not in src:
                bad.append(f"{f}: no test {t}")
print("\n".join("  FAIL: " + b for b in bad))
print(f"{len(docs)} documents, {len(scripts)} scripts, {len(opts)} commands, {n} constants")
print("DOCS: FAILED" if bad else "DOCS: ALL PASS")
sys.exit(bool(bad))
