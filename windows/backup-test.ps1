# Backup, restore and repair on Windows (started by backup-test.bat).
#  1. a new network of four validators in backup-test-<time>\, with keys made for this test only:
#     blocks damaged under a running validator are repaired; its folder is lost, restored from a backup, and it signs again only later;
#     the older qchain.exe in this folder does not start on the restored folder
#  2. backup.ps1: a backup of the chains on this laptop, each executed again from genesis
# Nothing that was there is changed or deleted. Result: logs\backup-test.log
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$LogDir = Join-Path $Root 'logs'
$Log = Join-Path $LogDir 'backup-test.log'
New-Item -ItemType Directory -Force $LogDir | Out-Null
"[$(Get-Date -Format s)] backup test start" | Set-Content $Log
. (Join-Path $Root 'duo-common.ps1')
$script:Failed = 0
trap { Say ("SCRIPT ERROR: " + $_.Exception.Message + " (line " + $_.InvocationInfo.ScriptLineNumber + ")"); StopAll; Say 'BACKUP TEST: FAILED'; exit 1 }
KeepAwake
function Ok($c, $m) { if ($c) { Say "  PASS: $m" } else { Say "  FAIL: $m"; $script:Failed++ } }
$Port = 9650
function Api($i, $path) { try { return Invoke-RestMethod -Uri "http://127.0.0.1:$($Port+100+$i)/api/$path" -TimeoutSec 5 } catch { return $null } }
function Height($i) { $s = Api $i 'status'; if ($s) { return [int]$s.height } return -1 }
function WaitFor($secs, $f) { $t = Get-Date; while (((Get-Date) - $t).TotalSeconds -lt $secs) { if (& $f) { return $true }; Start-Sleep -Milliseconds 300 }; return $false }
function Node($i, $more, $n = 0) {
    return Run $Exe "node --dir `"$D`" --key val$i --listen 127.0.0.1:$($Port+$i) --seeds 127.0.0.1:$Port,127.0.0.1:$($Port+1),127.0.0.1:$($Port+2) --http 127.0.0.1:$($Port+100+$i) $more" (Join-Path $D "log$i-$n.txt")
}
function Bytes($path) {  # of a file another process writes to
    $f = New-Object IO.FileStream($path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]'ReadWrite,Delete')
    try { $b = New-Object byte[] $f.Length; $at = 0; while ($at -lt $b.Length) { $n = $f.Read($b, $at, $b.Length - $at); if ($n -eq 0) { break }; $at += $n }; return ,$b } finally { $f.Close() }
}
function Sum($b, $n) { $h = [Security.Cryptography.SHA256]::Create(); return [BitConverter]::ToString($h.ComputeHash($b, 0, $n)) }

if (@(Get-Process qchain -ErrorAction SilentlyContinue).Count) { throw 'qchain is running: stop the testnet first (testnet-down.bat)' }
$Exe = $env:QCHAIN_EXE; if (-not $Exe) { $Exe = BuildQchain }
$env:QCHAIN_IDLE_BLOCK_MS = '1000'
$D = Join-Path $Root ("backup-test-" + (Get-Date -Format 'yyyyMMdd-HHmmss'))
New-Item -ItemType Directory $D | Out-Null
$tmp = Join-Path $D 'out.txt'
if ((Q $Exe "init --plaintext --dir `"$D`" --validators 4 --wallets alice,bob" $tmp) -ne 0) { throw "init: $($script:Out)" }

Say '1. blocks go bad on disk under a running validator'
$others = @(0, 1, 2) | ForEach-Object { Node $_ '' }
$v3 = Node 3 '--scrub-hours 0.0014 --scrub-mb-s 100'
Ok (WaitFor 60 { (Height 3) -ge 3 }) 'four validators make blocks'
$null = Q $Exe "loadtest --dir `"$D`" --node 127.0.0.1:$Port --from alice --txs 150" $tmp
Ok (WaitFor 90 { (Height 3) -ge 15 }) "$(Height 3) blocks"
$seg = Join-Path $D 'node-val3\blocks\seg-000000.qlog'
$good = Bytes $seg
$places = @(0.2, 0.45, 0.7) | ForEach-Object { [int]($good.Length * $_) }
$f = New-Object IO.FileStream($seg, [IO.FileMode]::Open, [IO.FileAccess]::ReadWrite, [IO.FileShare]'ReadWrite,Delete')
foreach ($a in $places) { $f.Position = $a; $f.WriteByte($good[$a] -bxor 4) }
$f.Close()
Ok (WaitFor 60 { $s = Api 3 'status'; $s.stored_blocks.repaired -ge 1 -and $s.stored_blocks.damaged -eq 0 }) "found and repaired: $((Api 3 'status').stored_blocks.repaired) blocks"
Ok ((Sum (Bytes $seg) $good.Length) -eq (Sum $good $good.Length)) "the block file is as before ($($good.Length) bytes compared)"

Say '2. the folder is lost, and comes back from a backup'
$bk = Join-Path $D 'val3.qbak'
$rc = Q $Exe "db backup --dir `"$D`" --key val3 --out `"$bk`"" $tmp
Ok ($rc -eq 0) ("backup while the node runs: " + ($script:Out -split "`n" | Where-Object { $_ -match 'blocks, to block' }))
$v3.Kill(); $v3.WaitForExit()
Rename-Item (Join-Path $D 'node-val3') 'lost-disk'
$rc = Q $Exe "db restore --from `"$bk`" --dir `"$D`" --key val3 --role validator" $tmp
Ok ($rc -eq 0 -and (Test-Path (Join-Path $D 'node-val3\RESTORED'))) 'restored, and marked not to sign yet'
$older = Join-Path $Root 'qchain.exe'; if ($env:OLD_EXE) { $older = $env:OLD_EXE }
if (Test-Path $older) {
    $p = Run $older "node --dir `"$D`" --key val3 --listen 127.0.0.1:$($Port+3) --seeds 127.0.0.1:$Port" (Join-Path $D 'older.txt')
    $ended = $p.WaitForExit(20000)
    if (-not $ended) { $p.Kill(); $p.WaitForExit() }
    $said = @(Get-Content (Join-Path $D 'older.txt'), (Join-Path $D 'older.txt.err') -ErrorAction SilentlyContinue)
    Ok ($ended -and $p.ExitCode -ne 0 -and -not ($said -match 'FINAL #')) ("the older qchain.exe does not start on it: " + ($said | Where-Object { $_ -match 'refus|FATAL|panicked|rror' } | Select-Object -First 1))
} else { Say '  no older qchain.exe here: not tried' }
$v3 = Node 3 '' 1
Ok (WaitFor 40 { (Height 3) -ge (Height 0) - 1 -and (Height 3) -gt 0 }) "it follows the chain (block $(Height 3))"
Ok ((Api 3 'status').restored_waiting -eq $true) 'it signs nothing yet'
Ok (WaitFor 120 { (Api 3 'status').restored_waiting -eq $false }) 'the wait ends by itself'
$h = Height 0
$null = WaitFor 60 { (Height 0) -ge $h + 6 }
$log3 = (Get-Content (Join-Path $D 'log3-1.txt')) -join "`n"
$first = 0; if ($log3 -match 'block (\d+) was made after this node was restored') { $first = [int]$Matches[1] }
$me = ''; if ($log3 -match 'node up  addr=([0-9a-f]+)') { $me = $Matches[1] }
$signed = @(); foreach ($b in ($first - 8)..($first + 5)) { $x = Api 0 "block/$b"; if (@($x.voters | Where-Object { $_.StartsWith($me) }).Count) { $signed += $b } }
Ok ($first -gt 0 -and $me -and $signed.Count -gt 0 -and ($signed | Measure-Object -Minimum).Minimum -gt $first) "it signed after block $first, not before: $($signed -join ', ')"
$all = 0..2 | ForEach-Object { Get-Content (Join-Path $D "log$_-0.txt") }
Ok (-not ($all -match 'SLASHED|EQUIVOCATION')) 'nobody saw a double signature, nobody was slashed'
StopAll
$rc = Q $Exe "db verify --dir `"$D`" --key val3 --deep" $tmp
Ok ($rc -eq 0) ("db verify --deep: " + ($script:Out.Trim() -split "`n" | Select-Object -Last 1))
Ok (-not (Test-Path (Join-Path $D 'node-val3\blocks.bin'))) 'what kept older versions off is gone'
$x = Bytes (Join-Path $D 'node-val0\blocks\seg-000000.qlog'); $y = Bytes $seg; $k = [Math]::Min($x.Length, $y.Length)
Ok ((Sum $x $k) -eq (Sum $y $k)) "its block file is the same as validator 0's ($k bytes)"

Say '3. a backup of the chains on this laptop'
$env:QCHAIN_EXE = $Exe
$ps = (Get-Process -Id $PID).Path
& $ps -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root 'backup.ps1')
Ok ($LASTEXITCODE -eq 0) 'backup.ps1 (logs\backup.log)'
if ($script:Failed) { Say "BACKUP TEST: $($script:Failed) FAILED"; exit 1 }
Say 'BACKUP TEST: ALL PASS'
