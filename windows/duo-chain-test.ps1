# duo-chain.ps1 and duo-chain-friend.ps1 against each other on this laptop, in a folder of their own, with short "hours". The two files that people send
# each other are carried by this script. A stop and a new start of each side, a node that is killed, then the checks of both.
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$LogDir = Join-Path $Root 'logs'
$Log = Join-Path $LogDir 'duo-chain-test.log'
New-Item -ItemType Directory -Force $LogDir | Out-Null
"[$(Get-Date -Format s)] duo chain test start" | Set-Content $Log
. (Join-Path $Root 'duo-common.ps1')
$script:Failed = 0
function Check($ok, $what) { if ($ok) { Say "  PASS: $what" } else { Say "  FAIL: $what"; $script:Failed++ } }
$T = Join-Path $Root ('duo-chain-test-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
$A = Join-Path $T 'a'; $B = Join-Path $T 'b\qchain-chain'
New-Item -ItemType Directory -Force $A, "$T\b" | Out-Null
function End { foreach ($s in "$T\stop-a", "$T\stop-b") { 'x' | Set-Content $s }; Start-Sleep 8; foreach ($p in $script:Sides.Values) { try { if (-not $p.HasExited) { $null = taskkill /PID $p.Id /T /F } } catch {} } }
$script:Sides = @{}
trap { Say ("SCRIPT ERROR: " + $_.Exception.Message + " (line " + $_.InvocationInfo.ScriptLineNumber + ")"); End; Say 'DUO CHAIN TEST: FAILED (script error)'; exit 1 }
KeepAwake
$env:QCHAIN_EXE = BuildQchain
$env:CLOUDFLARED = FindTunnel
$env:DUO_HOUR = '45'
$env:QCHAIN_IDLE_BLOCK_MS = '3000'
Copy-Item (Join-Path $Root 'duo-chain*.*'), (Join-Path $Root 'duo-common.ps1'), (Join-Path $Root 'install-cloudflared.bat') $A
function Side($name, $file) {
    if (Test-Path "$T\stop-$name") { Remove-Item "$T\stop-$name" }
    $env:DUO_STOP_FILE = "$T\stop-$name"
    $script:Sides[$name] = Start-Process powershell -ArgumentList "-NoProfile -ExecutionPolicy Bypass -File `"$file`"" -WindowStyle Hidden -PassThru
    $null = $script:Sides[$name].Handle
}
function StopSide($name) { 'x' | Set-Content "$T\stop-$name"; return $script:Sides[$name].WaitForExit(180000) }
function Until($secs, [scriptblock]$f) { $t = Get-Date; while (((Get-Date) - $t).TotalSeconds -lt $secs) { if (& $f) { return $true }; Start-Sleep 1 }; return $false }
$LogA = "$A\logs\duo-chain.log"; $LogB = "$B\friend-chain-result.txt"
function Has($file, $text) { return (Test-Path $file) -and @(Select-String -Path $file -Pattern $text).Count -gt 0 }
function Carry { $f = "$A\chain-invite.txt"; Copy-Item $f $B; (Get-Item "$B\chain-invite.txt").LastWriteTime = Get-Date }
Side 'a' "$A\duo-chain.ps1"
Check (Until 90 { (Test-Path "$A\qchain-chain-friend.zip") -and (Test-Path "$A\duo-chain\net\keys\val1.pub") }) 'the package for the friend is there'
Start-Sleep 3
Expand-Archive "$A\qchain-chain-friend.zip" "$T\b"
Check (@(Get-ChildItem $B -Recurse | Where-Object { $_.Name -match '\.seed$|\.pub$' }).Count -eq 0 -and (Test-Path "$B\START.bat")) 'no keys in it'
Side 'b' "$B\duo-chain-friend.ps1"
Check (Until 60 { Test-Path "$B\friend-chain-keys.txt" }) 'the friend made keys'
Start-Sleep 2
Copy-Item "$B\friend-chain-keys.txt" $A; (Get-Item "$A\friend-chain-keys.txt").LastWriteTime = Get-Date
Check (Until 400 { Test-Path "$A\chain-invite.txt" }) 'an invitation with a link'
Start-Sleep 2; Carry
Check (Until 120 { (Height 8720) -ge 3 -and (Height 8732) -ge 3 }) "blocks on both sides: $(Height 8720), $(Height 8732)"
$s = Invoke-RestMethod -TimeoutSec 5 'http://127.0.0.1:8720/api/status'
Check ($s.protocol -eq 5 -and $s.chain_id -eq 20270101) "protocol $($s.protocol), chain $($s.chain_id)"
Check (Until 150 { Has $LogA 'is ghante' }) 'a line for the hour, after 100 payments'
Check (-not (Has $LogA 'poori final nahi')) 'all of them final'

$h = Height 8720
Check (StopSide 'b') 'the friend stops'
Check (Has $LogB 'FRIEND: CHECKS PASS') "the friend's checks"
Start-Sleep 20
$stand = Height 8720; Start-Sleep 10
Check ((Height 8720) -eq $stand) "no blocks without the friend (block $stand)"
Side 'b' "$B\duo-chain-friend.ps1"
Check (Until 120 { (Height 8720) -gt ($stand + 2) }) "the friend starts again with the same link, and the chain goes on: block $(Height 8720)"

$p = @(Get-CimInstance Win32_Process -Filter "Name='qchain.exe'" | Where-Object { $_.CommandLine -match 'key val1 ' -and $_.CommandLine -match [regex]::Escape($A) })
Check ($p.Count -eq 1) 'val1 found'
if ($p.Count -eq 1) { Stop-Process -Id $p[0].ProcessId -Force }
Check (Until 60 { Has $LogA 'val1 band ho gaya' }) 'a killed node is noticed'
Check (Until 60 { (Height 8721) -gt 0 }) 'and runs again'

$old = Get-Content "$A\chain-invite.txt"
Check (StopSide 'a') 'this side stops'
Check (Has $LogA 'DUO CHAIN: CHECKS PASS') 'its checks'
$h = [int](@(Get-Content "$A\duo-chain\hashes.txt")[-1] -split ' ')[0]
Side 'a' "$A\duo-chain.ps1"
Check (Until 400 { (Test-Path "$A\chain-invite.txt") -and (Get-Content "$A\chain-invite.txt")[1] -ne $old[1] }) 'it starts again with a new link'
Start-Sleep 2; Carry
Check ((Get-Content "$A\chain-invite.txt")[3] -eq $old[3]) 'the same chain'
Check (Until 30 { Has $LogB 'naya link' }) 'the friend takes the new link while it runs'
Check (Until 150 { (Height 8720) -gt ($h + 3) -and (Height 8732) -gt ($h + 3) }) "the chain goes on after block ${h}: $(Height 8720), $(Height 8732)"
$n = [Math]::Min((Height 8720), (Height 8732))
Check ((Invoke-RestMethod "http://127.0.0.1:8720/api/block/$n").hash -eq (Invoke-RestMethod "http://127.0.0.1:8732/api/block/$n").hash) "the same block $n on both sides"
$okB = StopSide 'b'; $okA = StopSide 'a'
Check ($okA -and $okB -and @(Select-String -Path $LogA -Pattern 'DUO CHAIN: CHECKS PASS').Count -eq 2 -and @(Select-String -Path $LogB -Pattern 'FRIEND: CHECKS PASS').Count -eq 2) 'both end with their checks passed'
Check (-not (Has $LogA 'SCRIPT ERROR') -and -not (Has $LogB 'SCRIPT ERROR')) 'no script error'
Check (@(Get-CimInstance Win32_Process -Filter "Name='qchain.exe'" | Where-Object { $_.CommandLine -match [regex]::Escape($T) }).Count -eq 0) 'nothing left running'
if ($script:Failed -eq 0) { Say 'DUO CHAIN TEST: ALL PASS' } else { Say "DUO CHAIN TEST: $($script:Failed) FAILED" }
Say "files: $T"
