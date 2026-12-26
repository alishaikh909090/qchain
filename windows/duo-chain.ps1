# One chain of the new rules (protocol 5, a draft) on two laptops for some days (started by duo-chain.bat). Two validators here, two at the friend's;
# every block needs votes from both sides, so the chain rests while one laptop is off and goes on when both are there again.
#  First time: makes keys here, packs qchain-chain-friend.zip, waits for the friend's public keys, makes the chain in duo-chain\net.
#  Every later time: goes on with the same chain. The link of the tunnel is a new one each time, so the friend needs the new chain-invite.txt.
#  Meanwhile: starts a node again that stopped, makes a new link if the tunnel ended, sends 100 payments every hour, writes a line every hour.
#  Enter ends it: both nodes are stopped and what they stored is checked. Nothing is deleted.
# Only val0's port is reachable, through a Cloudflare quick tunnel, while this runs. Keys are not encrypted: coins without value.
# For duo-chain-test.ps1: QCHAIN_EXE, CLOUDFLARED, DUO_STOP_FILE, DUO_HOUR (seconds).
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$LogDir = Join-Path $Root 'logs'
$Log = Join-Path $LogDir 'duo-chain.log'
New-Item -ItemType Directory -Force $LogDir | Out-Null
"[$(Get-Date -Format s)] duo chain start" | Add-Content $Log
. (Join-Path $Root 'duo-common.ps1')
trap { Say ("SCRIPT ERROR: " + $_.Exception.Message + " (line " + $_.InvocationInfo.ScriptLineNumber + ")"); StopAll; Say 'DUO CHAIN: FAILED (script error)'; exit 1 }
KeepAwake
$Cf = FindTunnel
$Exe = $env:QCHAIN_EXE; if (-not $Exe) { $Exe = BuildQchain }
$Hour = 3600; if ($env:DUO_HOUR) { $Hour = [int]$env:DUO_HOUR }
$D = Join-Path $Root 'duo-chain'
$Net = Join-Path $D 'net'
$K = Join-Path $Net 'keys'
$Files = Join-Path $D 'out'
New-Item -ItemType Directory -Force $D, $Net, $Files | Out-Null
$Stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
function C($arguments) { return Q $Exe $arguments (Join-Path $Files 'cmd.txt') }

# the friend's package, once for each version of the program
$sum = (Get-FileHash $Exe).Hash
$Packed = Join-Path $D 'packed.txt'
$Zip = Join-Path $Root 'qchain-chain-friend.zip'
if (-not (Test-Path $Zip) -or -not (Test-Path $Packed) -or (Get-Content $Packed) -ne $sum) {
    $Pack = Join-Path $D "pack-$Stamp\qchain-chain"
    New-Item -ItemType Directory -Force $Pack | Out-Null
    Copy-Item $Exe $Pack
    Copy-Item (Join-Path $Root 'duo-chain-friend.ps1'), (Join-Path $Root 'duo-common.ps1'), (Join-Path $Root 'install-cloudflared.bat') $Pack
    Copy-Item (Join-Path $Root 'duo-chain-friend.bat') (Join-Path $Pack 'START.bat')
    Copy-Item (Join-Path $Root 'duo-chain-friend.txt') (Join-Path $Pack 'README.txt')
    Compress-Archive -Path $Pack -DestinationPath $Zip -Force
    $sum | Set-Content -Encoding ascii $Packed
    Ask "Ye file dost ko bhejein: $Zip"
}

function OpenTunnel {  # the link; Cloudflare sometimes refuses for a while
    for ($try = 1; $try -le 100; $try++) {
        $o = Join-Path $Files "tunnel-$(Get-Date -Format 'yyyyMMdd-HHmmss').txt"
        $script:Tunnel = Run $Cf 'tunnel --no-autoupdate --url tcp://127.0.0.1:9720' $o
        for ($s = 0; $s -lt 30; $s++) {
            Start-Sleep 1
            $m = @(Select-String -Path $o, "$o.err" -Pattern 'https://[a-z0-9-]+\.trycloudflare\.com' -ErrorAction SilentlyContinue | Where-Object { $_.Line -notmatch 'api\.trycloudflare' })
            if ($m.Count) { return $m[0].Matches[0].Value }
        }
        Forget $script:Tunnel
        Say 'Cloudflare ne link nahi diya, 5 minute baad dobara'
        Start-Sleep 300
    }
    throw 'Cloudflare se link nahi mila'
}
function Forget($p) { try { if (-not $p.HasExited) { $p.Kill() } } catch {}; $script:Procs = @($script:Procs | Where-Object { $_.Id -ne $p.Id }) }
function Invite {
    $script:Link = OpenTunnel
    $f = Join-Path $Root 'chain-invite.txt'
    @('qchain-chain-invite-1', $script:Link, (Get-Content (Join-Path $D 'friend2.pub')).Substring(0, 64), [Convert]::ToBase64String([IO.File]::ReadAllBytes((Join-Path $Net 'genesis.bin')))) | Set-Content -Encoding ascii $f
    Ask "Ye nayi file dost ko bhejein: $f"
    if (-not $env:DUO_STOP_FILE) { try { Start-Process explorer.exe "/select,`"$f`"" } catch {} }
}

if (-not (Test-Path (Join-Path $Net 'genesis.bin'))) {
    foreach ($v in 'val0', 'val1') { if (-not (Test-Path (Join-Path $K "$v.pub"))) { if ((C "keygen --plaintext --dir `"$Net`" --name $v") -ne 0) { throw "keygen: $($script:Out)" } } }
    Ask 'Dost START.bat chalaye aur friend-chain-keys.txt aap ko bheje: usay Downloads mein ya is folder mein save karein.'
    $keys = $null; $since = (Get-Item $Packed).LastWriteTime
    while (-not $keys) {
        Start-Sleep 2
        $f = Arrived 'friend-chain-keys*.txt' $since @($Root, (Join-Path ([Environment]::GetFolderPath('UserProfile')) 'Downloads'))
        if (-not $f) { continue }
        $t = @(Get-Content $f | ForEach-Object { $_.Trim() } | Where-Object { $_ })
        if ($t.Count -eq 3 -and $t[0] -eq 'qchain-friend-chain-keys-1' -and $t[1] -match '^[0-9a-fA-F]+$' -and $t[2] -match '^[0-9a-fA-F]+$') { $keys = $t }
    }
    Say 'dost ki public keys mil gayin'
    $keys[1] | Set-Content -Encoding ascii (Join-Path $D 'friend2.pub')
    $keys[2] | Set-Content -Encoding ascii (Join-Path $D 'friend3.pub')
    $pubs = @((Join-Path $K 'val0.pub'), (Join-Path $K 'val1.pub'), (Join-Path $D 'friend2.pub'), (Join-Path $D 'friend3.pub')) -join ','
    if ((C "init --plaintext --dir `"$Net`" --pubkeys `"$pubs`" --wallets alice,bob,faucet --chain-id 20270101 --protocol 5") -ne 0) { throw "init: $($script:Out)" }
    Say 'nayi chain ban gayi (protocol 5, chain 20270101)'
}
Invite
$script:Nodes = @{}
function StartNode($i) {
    $extra = ''; if ($i -eq 0) { $extra = ' --faucet faucet' }
    $script:Nodes[$i] = Run $Exe "node --dir `"$Net`" --key val$i --listen 127.0.0.1:$(9720 + $i) --seeds 127.0.0.1:9720,127.0.0.1:9721 --http 127.0.0.1:$(8720 + $i)$extra" (Join-Path $Files "node$i-$(Get-Date -Format 'yyyyMMdd-HHmmss').txt")
}
foreach ($i in 0, 1) { StartNode $i }
for ($s = 0; $s -lt 120 -and (Height 8720) -lt 0; $s++) { Start-Sleep 1 }
$last = Height 8720
if ($last -lt 0) { throw 'val0 did not start, see duo-chain\out' }
Say "chal raha hai, block $last. Explorer: http://127.0.0.1:8720  Ye window khuli rehne dein; khatam karne ke liye Enter."
$begin = $last; $since = Get-Date; $mark = Get-Date; $markAt = $last; $gap = 0.0; $away = $false; $restarts = 0; $met = $false; $loads = 0; $loadsOk = 0; $shown = Get-Date
while ($true) {
    if ($env:DUO_STOP_FILE) { if (Test-Path $env:DUO_STOP_FILE) { break } }
    elseif ([Console]::KeyAvailable) { if ([Console]::ReadKey($true).Key -eq 'Enter') { break } }
    foreach ($i in 0, 1) {
        if ($script:Nodes[$i].HasExited) { Say "val$i band ho gaya (exit $($script:Nodes[$i].ExitCode)), dobara chalata hoon"; Forget $script:Nodes[$i]; $restarts++; Start-Sleep 5; StartNode $i }
    }
    if ($script:Tunnel.HasExited) { Say 'tunnel khatam ho gaya, naya link banta hai'; Forget $script:Tunnel; Invite }
    $h = Height 8720
    if ($h -gt $last) {
        $g = ((Get-Date) - $since).TotalSeconds
        if ($away -or -not $met) { Say "dono laptop jure hue hain, block $h"; $away = $false; $met = $true } else { $gap = [Math]::Max($gap, $g) }
        $last = $h; $since = Get-Date
    } elseif ($met -and -not $away -and ((Get-Date) - $since).TotalSeconds -gt 120) { Say "2 minute se koi block nahi (block $last): dost ka laptop ya internet band hai. Chain intezar karti hai."; $away = $true }
    if (((Get-Date) - $mark).TotalSeconds -ge $Hour) {
        $now = Get-Date
        if ($met -and -not $away) {
            $loads++
            $null = C "loadtest --dir `"$Net`" --node 127.0.0.1:9720 --from alice --txs 100"
            if ($script:Out -match 'FINALIZED (\d+)/(\d+)' -and $Matches[1] -eq $Matches[2]) { $loadsOk++ } else { Say '  100 payments poori final nahi huin' }
        }
        Say "block $last, is ghante $($last - $markAt) blocks, sab se lamba waqfa $([Math]::Round($gap, 1)) s"
        $mark = $now; $markAt = $last; $gap = 0.0
    }
    if (((Get-Date) - $shown).TotalSeconds -ge 30) { Write-Host "  block $last"; $shown = Get-Date }
    Start-Sleep -Seconds 1
}
$h = Height 8720
$hashes = @()
if ($h -gt 0) { foreach ($n in @(@(1..[Math]::Max(1, [int][Math]::Floor($h / 500)) | ForEach-Object { $_ * 500 }) + $h | Where-Object { $_ -le $h } | Select-Object -Unique)) { $hashes += "$n $((Invoke-RestMethod -TimeoutSec 5 "http://127.0.0.1:8720/api/block/$n").hash)" } }
$hashes | Set-Content -Encoding ascii (Join-Path $D 'hashes.txt')
StopAll
$bad = 0
foreach ($v in 'val0', 'val1') {
    if ((C "db verify --dir `"$Net`" --key $v --deep") -ne 0) { $bad++; Say "  $v`: $(@($script:Out -split "`n" | Where-Object { $_ })[-1])" }
}
$logs = Join-Path $Files 'node*.txt*'
if (@(Select-String -Path $logs -Pattern 'panicked|FATAL|SLASHED|equivocat').Count) { $bad++; Say '  node ke log mein crash ya saza hai, duo-chain\out dekhein' }
$late = @(Select-String -Path (Join-Path $Files 'node0-*.txt') -Pattern 'FINAL #\d+ .*round=[1-9]').Count
Say "aakhri block $h, is dafa $($h - $begin) blocks; pehle leader ke baghair bane: $late; payments: $loadsOk/$loads dafa poori; node dobara chale: $restarts"
if ($hashes.Count) { Say "  $($hashes[-1])" }
if ($bad) { Say "DUO CHAIN: $bad FAILED" } else { Say 'DUO CHAIN: CHECKS PASS' }
Say 'Aage chalane ke liye duo-chain.bat dobara chalayein.'
