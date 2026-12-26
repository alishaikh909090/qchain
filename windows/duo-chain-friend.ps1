# The friend's side of the chain for some days (START.bat in the package). First time: makes two keys here (only the public halves leave this
# laptop) and waits for the invitation. Later: goes on with the same chain. The other side's link changes when it starts again; a new
# chain-invite.txt in this folder or in Downloads is taken while this runs. Enter ends it and checks what is stored. Connects outwards only.
# For duo-chain-test.ps1: CLOUDFLARED, DUO_STOP_FILE.
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$Log = Join-Path $Root 'friend-chain-result.txt'
. (Join-Path $Root 'duo-common.ps1')
"[$(Get-Date -Format s)] friend side start" | Add-Content $Log
trap { Say ("SCRIPT ERROR: " + $_.Exception.Message + " (line " + $_.InvocationInfo.ScriptLineNumber + ")"); StopAll; Say 'FRIEND: FAILED (script error)'; exit 1 }
KeepAwake
$Exe = Join-Path $Root 'qchain.exe'
$Cf = FindTunnel
$D = Join-Path $Root 'chain'
$Net = Join-Path $D 'net'
$Files = Join-Path $D 'out'
New-Item -ItemType Directory -Force $D, $Net, $Files | Out-Null
$Genesis = Join-Path $Net 'genesis.bin'
$LinkFile = Join-Path $D 'link.txt'
$KeyFile = Join-Path $Root 'friend-chain-keys.txt'
function C($arguments) { return Q $Exe $arguments (Join-Path $Files 'cmd.txt') }
if (-not (Test-Path $KeyFile)) {
    $keys = @('qchain-friend-chain-keys-1')
    foreach ($v in 'val2', 'val3') {
        $pub = Join-Path (Join-Path $Net 'keys') "$v.pub"
        if (-not (Test-Path $pub)) { if ((C "keygen --plaintext --dir `"$Net`" --name $v") -ne 0) { throw "keygen: $($script:Out)" } }
        $keys += "$(Get-Content $pub -Raw)".Trim()
    }
    $keys | Set-Content -Encoding ascii $KeyFile
}
$Mine = @(Get-Content $KeyFile)[1].Substring(0, 64)
$script:Seen = (Get-Item $KeyFile).LastWriteTime
if (Test-Path $LinkFile) { $script:Seen = (Get-Item $LinkFile).LastWriteTime }
function NewInvite {  # the link of an invitation that came since the last one, or nothing
    $f = Arrived 'chain-invite*.txt' $script:Seen @($Root, (Join-Path ([Environment]::GetFolderPath('UserProfile')) 'Downloads'))
    if (-not $f) { return $null }
    $at = (Get-Item $f).LastWriteTime
    $t = @(Get-Content $f | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    if ($t.Count -lt 4 -or $t[0] -ne 'qchain-chain-invite-1' -or $t[1] -notmatch '^https://[a-z0-9-]+\.trycloudflare\.com$') { return $null }
    $script:Seen = $at
    if ($t[2] -ne $Mine) { Say "ye invite kisi aur ki keys ke liye hai: $f"; return $null }
    if (Test-Path $Genesis) {
        if ([Convert]::ToBase64String([IO.File]::ReadAllBytes($Genesis)) -ne $t[3]) { Say "ye invite kisi aur chain ka hai: $f"; return $null }
    } else { [IO.File]::WriteAllBytes($Genesis, [Convert]::FromBase64String($t[3])) }
    $t[1] | Set-Content -Encoding ascii $LinkFile
    (Get-Item $LinkFile).LastWriteTime = $at
    return $t[1]
}
if (-not (Test-Path $Genesis)) {
    Ask "Ye file dost ko bhejein (WhatsApp ya email): $KeyFile"
    if (-not $env:DUO_STOP_FILE) { try { Start-Process explorer.exe "/select,`"$KeyFile`"" } catch {} }
    Ask 'Phir dost ki chain-invite.txt ka intezar karein, aur usay isi folder mein ya Downloads mein save karein.'
    while (-not (NewInvite)) { Start-Sleep 2 }
} else { $null = NewInvite }
$script:Tunnel = $null
function Connect {
    if ($script:Tunnel) { try { if (-not $script:Tunnel.HasExited) { $script:Tunnel.Kill() } } catch {}; $script:Procs = @($script:Procs | Where-Object { $_.Id -ne $script:Tunnel.Id }) }
    $script:Tunnel = Run $Cf "access tcp --hostname $(Get-Content $LinkFile) --url 127.0.0.1:9730" (Join-Path $Files "tunnel-$(Get-Date -Format 'yyyyMMdd-HHmmss').txt")
}
Connect
Start-Sleep 3
$script:Nodes = @{}
function StartNode($i) { $script:Nodes[$i] = Run $Exe "node --dir `"$Net`" --key val$i --listen 127.0.0.1:$(9730 + $i) --seeds 127.0.0.1:9730,127.0.0.1:$(9735 - $i) --http 127.0.0.1:$(8730 + $i)" (Join-Path $Files "node$i-$(Get-Date -Format 'yyyyMMdd-HHmmss').txt") }
foreach ($i in 2, 3) { StartNode $i }
for ($s = 0; $s -lt 120 -and (Height 8732) -lt 0; $s++) { Start-Sleep 1 }
$last = Height 8732
if ($last -lt 0) { throw 'val2 did not start, see chain\out' }
Say "chal raha hai, block $last. Explorer aur wallet: http://127.0.0.1:8732  Ye window khuli rehne dein; khatam karne ke liye Enter."
$since = Get-Date; $away = $false; $met = $false; $shown = Get-Date; $restarts = 0
while ($true) {
    if ($env:DUO_STOP_FILE) { if (Test-Path $env:DUO_STOP_FILE) { break } }
    elseif ([Console]::KeyAvailable) { if ([Console]::ReadKey($true).Key -eq 'Enter') { break } }
    if (NewInvite) { Say 'naya link mil gaya, jurta hoon'; Connect }
    if ($script:Tunnel.HasExited) { Start-Sleep 10; Connect }
    foreach ($i in 2, 3) {
        if ($script:Nodes[$i].HasExited) { $p = $script:Nodes[$i]; Say "val$i band ho gaya (exit $($p.ExitCode)), dobara chalata hoon"; $script:Procs = @($script:Procs | Where-Object { $_.Id -ne $p.Id }); $restarts++; Start-Sleep 5; StartNode $i }
    }
    $h = Height 8732
    if ($h -gt $last) {
        if ($away -or -not $met) { Say "dono laptop jure hue hain, block $h"; $away = $false; $met = $true }
        $last = $h; $since = Get-Date
    } elseif (-not $away -and ((Get-Date) - $since).TotalSeconds -gt 120) { Say "2 minute se koi block nahi (block $last): dost ka laptop band hai, ya us ki nayi chain-invite.txt chahiye"; $away = $true }
    if (((Get-Date) - $shown).TotalSeconds -ge 30) { Write-Host "  block $last"; $shown = Get-Date }
    Start-Sleep -Seconds 1
}
$h = Height 8732
$hashes = @()
if ($h -gt 0) { foreach ($n in @(@(1..[Math]::Max(1, [int][Math]::Floor($h / 500)) | ForEach-Object { $_ * 500 }) + $h | Where-Object { $_ -le $h } | Select-Object -Unique)) { $hashes += "$n $((Invoke-RestMethod -TimeoutSec 5 "http://127.0.0.1:8732/api/block/$n").hash)" } }
StopAll
$bad = 0
foreach ($v in 'val2', 'val3') { if ((C "db verify --dir `"$Net`" --key $v --deep") -ne 0) { $bad++; Say "  $v`: $(@($script:Out -split "`n" | Where-Object { $_ })[-1])" } }
if (@(Select-String -Path (Join-Path $Files 'node*.txt*') -Pattern 'panicked|FATAL|SLASHED|equivocat').Count) { $bad++; Say '  node ke log mein crash ya saza hai' }
Say "aakhri block $h; node dobara chale: $restarts"
foreach ($x in $hashes) { Say "  $x" }
if ($bad) { Say "FRIEND: $bad FAILED" } else { Say 'FRIEND: CHECKS PASS' }
Say 'Aage chalane ke liye START.bat dobara chalayein.'
Ask "Ye file dost ko bhej dein: $Log"
