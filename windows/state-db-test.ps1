# The state on disk (--state-db and --low-memory) on Windows. Started by state-db-test.bat. Builds qchain from
# qchain-statedb-5c.tar.gz in its own
# folder, runs the storage unit tests, then a new 3-validator chain on 127.0.0.1 (ports 9790-9792, 8790-8792)
# in statedb-test-<time>: one validator with --state-db, one with --low-memory, one without; transfers and a contract;
# the --low-memory one killed and restarted 5 times, then its trees.redb damaged; `db verify --deep` on all; then examples\state_db_bench.
# Log: logs\state-db-test.log. Ends with STATE DB TEST: ALL PASS or FAILED. Nothing is deleted.
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$LogDir = Join-Path $Root 'logs'
$Log = Join-Path $LogDir 'state-db-test.log'
New-Item -ItemType Directory -Force $LogDir | Out-Null
"[$(Get-Date -Format s)] state-db test start" | Set-Content $Log
$script:Failed = 0
$script:Procs = @{}
function Say($m) { $m | Add-Content $Log; Write-Host $m }
function Check($ok, $what) { if ($ok) { Say "  PASS: $what" } else { Say "  FAIL: $what"; $script:Failed++ } }
function StopAll { foreach ($p in @($script:Procs.Values)) { try { if (-not $p.HasExited) { $p.Kill(); $p.WaitForExit() } } catch {} } }
trap { Say ("SCRIPT ERROR: " + $_.Exception.Message + " (line " + $_.InvocationInfo.ScriptLineNumber + ")"); StopAll; Say 'STATE DB TEST: FAILED (script error)'; exit 1 }

# build
$Tc = 'stable-x86_64-pc-windows-gnu'
$env:PATH = "$env:USERPROFILE\.rustup\toolchains\$Tc\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;$env:USERPROFILE\.cargo\bin;$env:PATH"
$Src = Join-Path $Root 'qchain-statedb-5c'
$Exe = Join-Path $Src 'target\release\qchain.exe'
if (-not (Test-Path $Src)) {
    Push-Location $Root; tar -xzf 'qchain-statedb-5c.tar.gz'; $rc = $LASTEXITCODE; Pop-Location
    if ($rc -ne 0) { Say 'EXTRACT FAILED'; Say 'STATE DB TEST: FAILED'; exit 1 }
}
Say 'building (several minutes)...'
function Cargo($cargoArgs, $out) {
    Push-Location $Src
    cmd /c "cargo +$Tc $cargoArgs > `"$LogDir\$out`" 2>&1"
    $rc = $LASTEXITCODE; Pop-Location
    return $rc
}
if ((Cargo 'build --release --examples --bins' 'state-db-build.log') -ne 0) { Say 'BUILD FAILED (logs\state-db-build.log)'; Say 'STATE DB TEST: FAILED'; exit 1 }
Say "source: $(Get-Content (Join-Path $Src 'COMMIT.txt'))"

# unit tests of the storage code
$rc = Cargo 'test --release --lib -- state accounts storage code mirror smt store tree space' 'state-db-unit.log'
$sum = (Select-String -Path (Join-Path $LogDir 'state-db-unit.log') -Pattern '^test result' | Select-Object -Last 1).Line
Check ($rc -eq 0) "storage unit tests ($sum)"

# a new chain of its own
$D = Join-Path $Root ("statedb-test-" + (Get-Date -Format 'yyyyMMdd-HHmmss'))
New-Item -ItemType Directory $D | Out-Null
$env:QCHAIN_IDLE_BLOCK_MS = '1000'
Remove-Item Env:QCHAIN_STATE_DB -ErrorAction SilentlyContinue
$script:N = 0
function Q($qargs) {  # one command; output in $script:Out, returns the exit code
    $script:N++
    $f = Join-Path $D ("cmd-{0:d3}.txt" -f $script:N)
    cmd /c "`"$Exe`" $qargs > `"$f`" 2>&1"
    $rc = $LASTEXITCODE
    $script:Out = (Get-Content $f -ErrorAction SilentlyContinue) -join "`n"
    return $rc
}
Check ((Q "init --plaintext --dir `"$D`" --validators 3 --wallets alice,bob") -eq 0) 'new test chain'
$script:Runs = @{ 0 = 0; 1 = 0; 2 = 0 }
function StartNode($i, $extra) {
    $script:Runs[$i]++
    $out = Join-Path $D ("node{0}-run{1}.txt" -f $i, $script:Runs[$i])
    $a = "node --dir `"$D`" --key val$i --listen 127.0.0.1:$(9790 + $i) --seeds 127.0.0.1:9790,127.0.0.1:9791 --http 127.0.0.1:$(8790 + $i) $extra"
    $script:Procs[$i] = Start-Process -FilePath $Exe -ArgumentList $a -NoNewWindow -PassThru -RedirectStandardOutput $out -RedirectStandardError "$out.err"
    return $out
}
function Status($i) { try { return Invoke-RestMethod -TimeoutSec 5 "http://127.0.0.1:$(8790 + $i)/api/status" } catch { return $null } }
function WaitUp($i) { for ($k = 0; $k -lt 120; $k++) { if (Status $i) { break }; Start-Sleep -Milliseconds 500 }; Start-Sleep 3 }
$logs = @()
$logs += StartNode 0 '--state-db'; $logs += StartNode 1 '--low-memory'; $logs += StartNode 2 ''
WaitUp 0; WaitUp 2
for ($k = 1; $k -le 10; $k++) { $null = Q "send --dir `"$D`" --node 127.0.0.1:$(9790 + $k % 3) --from alice --to bob --amount $k" }
Check ($script:Out -match 'FINALIZED') 'transfers finalized'
$null = Q "deploy --dir `"$D`" --node 127.0.0.1:9790 --from alice --wasm `"$Src\contracts\build\token.wasm`" --arg u64:1000000 --arg str:T --name t"
Check ($script:Out -match 'contract SUCCEEDED') 'contract deployed'
for ($r = 1; $r -le 5; $r++) {
    $script:Procs[1].Kill(); $script:Procs[1].WaitForExit()
    Start-Sleep 1
    $o = StartNode 1 '--low-memory'; $logs += $o
    WaitUp 1
    $line = (Select-String -Path $o -Pattern 'state on disk' | Select-Object -First 1).Line
    Say "    $line"
    # the state is written up to 65 blocks behind the newest block (mirror.rs, MAX_LAG)
    Check ($line -match 'matches the stored blocks.*re-executing the (\d+) blocks' -and [int]$Matches[1] -le 65) "kill ${r}: started from the state on disk"
    $null = Q "call --dir `"$D`" --node 127.0.0.1:9791 --from alice --contract t --method transfer --arg addr:bob --arg u64:$r"
    Check ($script:Out -match 'contract SUCCEEDED') "kill ${r}: a contract call through it is finalized"
}
# random bytes of the state file changed while the node is down: it must come back with the right state
$script:Procs[1].Kill(); $script:Procs[1].WaitForExit(); Start-Sleep 1
$tf = Join-Path $D 'node-val1\trees.redb'
$fs = [IO.File]::Open($tf, 'Open', 'ReadWrite'); $rnd = New-Object Random 5
for ($k = 0; $k -lt 300; $k++) { $null = $fs.Seek($rnd.Next([int]$fs.Length), 'Begin'); $fs.WriteByte($rnd.Next(256)) }
$fs.Close()
for ($try = 1; $try -le 3; $try++) {
    $o = StartNode 1 '--low-memory'; $logs += $o; WaitUp 1
    $null = Q "call --dir `"$D`" --node 127.0.0.1:9790 --from alice --contract t --method transfer --arg addr:bob --arg u64:$try"
    Start-Sleep 5
    if (-not $script:Procs[1].HasExited) { break }
    Say "    stopped with exit code $($script:Procs[1].ExitCode) (3 = damage found while running); starting again"
}
foreach ($l in @(Select-String -Path ($logs + ($logs | ForEach-Object { "$_.err" })) -Pattern 'state on disk not used' | Select-Object -Last 1)) { Say "    $($l.Line)" }
Check (-not $script:Procs[1].HasExited) 'after 300 damaged bytes the node runs again'
Start-Sleep 3
$s = @(0, 1, 2 | ForEach-Object { Status $_ })
Say "    heights: $(($s | ForEach-Object { $_.height }) -join ' ')  slowest step: $($s[0].state_db.slowest_ms) ms"
$h = @($s | ForEach-Object { [int64]$_.height } | Sort-Object)
Check ($h.Count -eq 3 -and $h[2] - $h[0] -le 1) 'all three at the same height (within one block)'
StopAll
Start-Sleep 2
$off = @(Select-String -Path ($logs + ($logs | ForEach-Object { "$_.err" })) -Pattern 'STATE-DB OFF|panicked at src')
foreach ($l in $off) { Say "    $($l.Line)" }
Check ($off.Count -eq 0) 'no node switched the state on disk off, no panic'
foreach ($i in 0, 1, 2) {
    $rc = Q "db verify --dir `"$D`" --key val$i --deep"
    $w = ($script:Out -split "`n" | Where-Object { $_ -match 'state-db|PROBLEM|problem|deep: state' }) -join ' | '
    Say "    val${i}: $w"
    $want = if ($i -eq 2) { $rc -eq 0 } else { $rc -eq 0 -and $script:Out -match 'state on disk equals' }
    Check $want "val${i}: db verify --deep clean"
}

# how fast it is here, with a large state
foreach ($b in '--accounts 200000 --keys 50000', '--accounts 1000 --storage 200000 --changes 0 --writes 4000 --blocks 30',
    '--accounts 200000 --keys 50000 --low-memory 1', '--accounts 1000 --storage 200000 --changes 0 --writes 4000 --reads 47000 --blocks 30 --low-memory 1') {
    $f = Join-Path $D 'bench.txt'
    cmd /c "`"$Src\target\release\examples\state_db_bench.exe`" $b --dir `"$D\bench`" > `"$f`" 2>&1"
    $rc = $LASTEXITCODE
    foreach ($l in Get-Content $f) { Say "    $l" }
    Check ($rc -eq 0) "state_db_bench $b"
}
if ($script:Failed -eq 0) { Say 'STATE DB TEST: ALL PASS' } else { Say "STATE DB TEST: FAILED ($script:Failed)" }
Say "test chain and outputs kept in $D"
