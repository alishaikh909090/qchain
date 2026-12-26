# Two laptops, one chain (started by duo-test.bat). Each side makes its own keys; only public keys are exchanged.
#  1. builds qchain v0.32.0 if needed and packs qchain-friend.zip for the friend (no secrets in it)
#  2. waits for friend-keys.txt, makes the genesis block, writes invite.txt (link and genesis) for the friend
#  3. runs val0 and val1 here, and when the friend's two have joined, tests over the real internet: idle blocks,
#     transfers, a contract, the friend's WiFi off and on again, ten steady minutes, db verify --deep
# A block needs votes from both laptops (3 of 4), so every block has crossed the internet between them.
# Only val0's port is reachable, through a Cloudflare quick tunnel with a random address, while this runs. Keys are not
# encrypted: throwaway test chain, coins without value. Nothing is deleted.
# For testing the script itself: QCHAIN_EXE, QCHAIN_WASM, CLOUDFLARED, DUO_STEADY (seconds), DUO_TXS.
$ErrorActionPreference = 'Stop'
$Ver = '0.32.0'
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$LogDir = Join-Path $Root 'logs'
$Log = Join-Path $LogDir 'duo-test.log'
New-Item -ItemType Directory -Force $LogDir | Out-Null
"[$(Get-Date -Format s)] two-laptop test start" | Set-Content $Log
. (Join-Path $Root 'duo-common.ps1')
$script:Failed = 0
function Check($ok, $what) { if ($ok) { Say "  PASS: $what" } else { Say "  FAIL: $what"; $script:Failed++ } }
trap { Say ("SCRIPT ERROR: " + $_.Exception.Message + " (line " + $_.InvocationInfo.ScriptLineNumber + ")"); StopAll; Say 'DUO TEST: FAILED (script error)'; exit 1 }
KeepAwake
$Cf = FindTunnel

$Exe = $env:QCHAIN_EXE
$Src = Join-Path $Root "qchain-v$Ver"
if (-not $Exe) {
    $Exe = Join-Path $Src 'target\release\qchain.exe'
    if (-not (Test-Path $Exe)) {
        if (-not (Test-Path $Src)) {
            Push-Location $Root; tar -xzf "qchain-v$Ver.tar.gz"; $rc = $LASTEXITCODE; Pop-Location
            if ($rc -ne 0) { throw "qchain-v$Ver.tar.gz could not be extracted" }
        }
        $Tc = 'stable-x86_64-pc-windows-gnu'
        $env:PATH = "$env:USERPROFILE\.rustup\toolchains\$Tc\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;$env:USERPROFILE\.cargo\bin;$env:PATH"
        Say "qchain v$Ver ban raha hai (5-8 minute)..."
        Push-Location $Src
        cmd /c "cargo +$Tc build --release > `"$LogDir\duo-build.log`" 2>&1"
        $rc = $LASTEXITCODE; Pop-Location
        if ($rc -ne 0) { throw 'build failed, see logs\duo-build.log' }
    }
}
$Start = Get-Date
$D = Join-Path $Root ('duo-test-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
$Net = Join-Path $D 'net'
$Pack = Join-Path $D 'qchain-friend'
New-Item -ItemType Directory $D, $Net, $Pack | Out-Null
$script:N = 0
function C($arguments) { $script:N++; return Q $Exe $arguments (Join-Path $D ('cmd-{0:d3}.txt' -f $script:N)) }
$null = C '--version'
if ($script:Out -notmatch [regex]::Escape($Ver)) { throw "wrong program: $($script:Out)" }

# the friend's package
Copy-Item $Exe $Pack
Copy-Item (Join-Path $Root 'duo-friend.ps1'), (Join-Path $Root 'duo-common.ps1'), (Join-Path $Root 'install-cloudflared.bat') $Pack
Copy-Item (Join-Path $Root 'duo-friend.bat') (Join-Path $Pack 'START.bat')
Copy-Item (Join-Path $Root 'duo-friend.txt') (Join-Path $Pack 'README.txt')
$Zip = Join-Path $Root 'qchain-friend.zip'
Compress-Archive -Path $Pack -DestinationPath $Zip -Force

# the link; Cloudflare sometimes refuses for a while
$link = $null
for ($try = 1; $try -le 12 -and -not $link; $try++) {
    $o = Join-Path $D "tunnel-$try.txt"
    $t = Run $Cf 'tunnel --no-autoupdate --url tcp://127.0.0.1:9710' $o
    for ($k = 0; $k -lt 30 -and -not $link; $k++) {
        Start-Sleep 1
        $m = @(Select-String -Path $o, "$o.err" -Pattern 'https://[a-z0-9-]+\.trycloudflare\.com' -ErrorAction SilentlyContinue | Where-Object { $_.Line -notmatch 'api\.trycloudflare' })
        if ($m.Count) { $link = $m[0].Matches[0].Value }
    }
    if (-not $link) {
        try { $t.Kill() } catch {}
        $script:Procs = @($script:Procs | Where-Object { $_.Id -ne $t.Id })
        if ($try -lt 12) { Say "Cloudflare ne link nahi diya, 5 minute baad dobara ($try/12)"; Start-Sleep 300 }
    }
}
if (-not $link) { throw 'Cloudflare se link nahi mila' }

foreach ($v in 'val0', 'val1') { if ((C "keygen --plaintext --dir `"$Net`" --name $v") -ne 0) { throw "keygen: $($script:Out)" } }
Ask "Ye file dost ko bhejein (WhatsApp document ya Google Drive): $Zip"
Ask 'Dost README.txt parhe aur START.bat chalaye. Wo aap ko friend-keys.txt bhejega: usay Downloads mein ya is folder mein save karein.'
$folders = @($Root, (Join-Path ([Environment]::GetFolderPath('UserProfile')) 'Downloads'))
$keys = $null
while (-not $keys) {
    Start-Sleep 2
    $f = Arrived 'friend-keys*.txt' $Start $folders
    if (-not $f) { continue }
    $t = @(Get-Content $f | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    if ($t.Count -eq 3 -and $t[0] -eq 'qchain-friend-keys-1' -and $t[1] -match '^[0-9a-fA-F]+$' -and $t[2] -match '^[0-9a-fA-F]+$') { $keys = $t }
}
Say 'dost ki public keys mil gayin'
$K = Join-Path $Net 'keys'
$keys[1] | Set-Content -Encoding ascii (Join-Path $D 'friend2.pub')
$keys[2] | Set-Content -Encoding ascii (Join-Path $D 'friend3.pub')
$pubs = @((Join-Path $K 'val0.pub'), (Join-Path $K 'val1.pub'), (Join-Path $D 'friend2.pub'), (Join-Path $D 'friend3.pub')) -join ','
if ((C "init --plaintext --dir `"$Net`" --pubkeys `"$pubs`" --wallets alice,bob") -ne 0) { throw "init: $($script:Out)" }
$Invite = Join-Path $Root 'invite.txt'
@('qchain-invite-1', $link, $keys[1].Substring(0, 64), [Convert]::ToBase64String([IO.File]::ReadAllBytes((Join-Path $Net 'genesis.bin')))) | Set-Content -Encoding ascii $Invite

$env:QCHAIN_IDLE_BLOCK_MS = '1000'
$nodes = @()
foreach ($i in 0, 1) { $nodes += Run $Exe "node --dir `"$Net`" --key val$i --listen 127.0.0.1:$(9710 + $i) --seeds 127.0.0.1:9710,127.0.0.1:9711 --http 127.0.0.1:$(8710 + $i)" (Join-Path $D "node$i.txt") }
for ($k = 0; $k -lt 60 -and (Height 8710) -lt 0; $k++) { Start-Sleep 1 }
if ((Height 8710) -lt 0) { throw 'val0 did not start, see node0.txt' }
Ask "Ab ye file dost ko bhejein: $Invite"
try { Start-Process explorer.exe "/select,`"$Invite`"" } catch {}
Say 'dost ke validators ka intezar...'
while ((Height 8710) -lt 3) {
    foreach ($p in $nodes) { if ($p.HasExited) { throw 'a node here stopped, see node0.txt / node1.txt' } }
    Start-Sleep 2
}
Check $true "dono laptop jur gaye, block $(Height 8710) final"

function Watch($seconds) {  # blocks made, longest time without one
    $a = Height 8710; $last = $a; $t = Get-Date; $since = $t; $gap = 0.0
    while (((Get-Date) - $t).TotalSeconds -lt $seconds) {
        Start-Sleep -Milliseconds 200
        $h = Height 8710
        if ($h -gt $last) { $gap = [Math]::Max($gap, ((Get-Date) - $since).TotalSeconds); $since = Get-Date; $last = $h }
    }
    $gap = [Math]::Max($gap, ((Get-Date) - $since).TotalSeconds)
    return @{ Blocks = ($last - $a); Gap = [Math]::Round($gap, 1) }
}
$P0 = '127.0.0.1:9710'; $P1 = '127.0.0.1:9711'
$w = Watch 60
Check ($w.Blocks -ge 10) "60 second khali chain: $($w.Blocks) blocks, sab se lamba waqfa $($w.Gap) s"
$txs = 2000; if ($env:DUO_TXS) { $txs = [int]$env:DUO_TXS }
$null = C "loadtest --dir `"$Net`" --node $P0 --from alice --txs $txs"
$line = "$(@($script:Out -split "`n" | Where-Object { $_ -match 'FINALIZED' })[-1])"
Check ($line -match 'FINALIZED (\d+)/(\d+)' -and $Matches[1] -eq $Matches[2]) "transfers: $line"
$token = "$Src\contracts\build\token.wasm"; if ($env:QCHAIN_WASM) { $token = $env:QCHAIN_WASM }
$null = C "deploy --dir `"$Net`" --node $P0 --from alice --wasm `"$token`" --arg u64:1000000 --arg str:T --name t"
$ok = $script:Out -match 'contract SUCCEEDED'
$null = C "call --dir `"$Net`" --node $P1 --from alice --contract t --method transfer --arg addr:bob --arg u64:5"
Check ($ok -and $script:Out -match 'contract SUCCEEDED') 'smart contract deploy aur call'

Ask 'DOST se kahein: apna WiFi BAND kare (sirf wo, aap nahi).'
$last = Height 8710; $since = Get-Date; $t0 = Get-Date
while (((Get-Date) - $since).TotalSeconds -lt 30 -and ((Get-Date) - $t0).TotalMinutes -lt 20) { Start-Sleep -Milliseconds 500; $h = Height 8710; if ($h -gt $last) { $last = $h; $since = Get-Date } }
$stopped = ((Get-Date) - $since).TotalSeconds -ge 30
Check $stopped "dost ke baghair koi block final nahi hua (block $last par ruka, 30 s dekha)"
if ($stopped) {
    Start-Sleep 15
    Check ((Height 8710) -eq $last) 'aur 15 second baad bhi wahin'
    Ask 'DOST se kahein: WiFi WAPAS ON kare.'
    $t0 = Get-Date
    while ((Height 8710) -le ($last + 2) -and ((Get-Date) - $t0).TotalMinutes -lt 20) { Start-Sleep -Milliseconds 500 }
    Check ((Height 8710) -gt ($last + 2)) "chain khud wapas chal pari, block $(Height 8710) ($([int]((Get-Date) - $t0).TotalSeconds) s, WiFi on karne ka waqt shamil)"
    $null = C "send --dir `"$Net`" --node $P0 --from alice --to bob --amount 7"
    Check ($script:Out -match 'FINALIZED') 'us ke baad payment final'
}
$steady = 600; if ($env:DUO_STEADY) { $steady = [int]$env:DUO_STEADY }
Say "ab $([Math]::Round($steady / 60, 1)) minute kuch nahi karna, dono laptop on rakhein..."
$w = Watch $steady
Check ($w.Blocks -ge $steady / 6) "$steady second: $($w.Blocks) blocks, sab se lamba waqfa $($w.Gap) s"
$h = Height 8710
Say "block $h hash $((Invoke-RestMethod -TimeoutSec 5 "http://127.0.0.1:8710/api/block/$h").hash)"
StopAll
foreach ($v in 'val0', 'val1') {
    $rc = C "db verify --dir `"$Net`" --key $v --deep"
    Check ($rc -eq 0) "$v`: db verify --deep: $(@($script:Out -split "`n" | Where-Object { $_ })[-1])"
}
$x = @(Select-String -Path (Join-Path $D 'node*.txt*') -Pattern 'panicked|FATAL|slash|equivocat')
Check ($x.Count -eq 0) "log mein koi crash ya double-sign nahi $(if ($x.Count) { $x[0].Line })"
Ask 'DOST se kahein: apni window mein Enter dabaye (ya 2 minute ruke, khud ho jata hai) aur friend-result.txt aap ko bheje.'
if ($script:Failed -eq 0) { Say 'DUO TEST: ALL PASS' } else { Say "DUO TEST: $($script:Failed) FAILED" }
Say "files: $D"
