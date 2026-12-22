# How long does a block wait for its state on this disk (--state-db)? Started by disk-test.bat.
# Builds qchain-statedb, then runs examples\state_db_bench with a block a second. Works in its own folder,
# disk-test-data. (examples\disk_probe shows what the file system does without the database.)
# Log: logs\disk-test.log
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$LogDir = Join-Path $Root 'logs'
$Log = Join-Path $LogDir 'disk-test.log'
$Src = Join-Path $Root 'qchain-statedb'
$D = Join-Path $Root 'disk-test-data'
New-Item -ItemType Directory -Force $D | Out-Null
"[$(Get-Date -Format s)] disk test start" | Set-Content $Log
function Say($m) { $m | Add-Content $Log; Write-Host $m }
trap { Say ("SCRIPT ERROR: " + $_.Exception.Message + " (line " + $_.InvocationInfo.ScriptLineNumber + ")"); Say 'DISK TEST: FAILED'; exit 1 }
$Tc = 'stable-x86_64-pc-windows-gnu'
$env:PATH = "$env:USERPROFILE\.rustup\toolchains\$Tc\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;$env:USERPROFILE\.cargo\bin;$env:PATH"
Say "source: $(Get-Content (Join-Path $Src 'COMMIT.txt'))"
try { foreach ($p in Get-PhysicalDisk) { Say "disk: $($p.MediaType) $($p.BusType)" } } catch { Say 'disk: type not available' }
Push-Location $Src
cmd /c "cargo +$Tc build --release --example state_db_bench > `"$LogDir\disk-test-build.log`" 2>&1"
$rc = $LASTEXITCODE; Pop-Location
if ($rc -ne 0) { Say 'BUILD FAILED (logs\disk-test-build.log)'; Say 'DISK TEST: FAILED'; exit 1 }
$Ex = Join-Path $Src 'target\release\examples'
$script:Bad = 0
function Run($exe, $a) {
    $f = Join-Path $D 'out.txt'
    cmd /c "`"$Ex\$exe.exe`" $a > `"$f`" 2>&1"
    if ($LASTEXITCODE -ne 0) { $script:Bad++; Say "  EXIT CODE $LASTEXITCODE" }
    foreach ($l in Get-Content $f) { Say "  $l" }
}
# --pace 1000: a block a second, as on a chain. "block log" is what the block itself writes and syncs.
$St = '--accounts 1000 --storage 200000 --changes 0'
$Runs = @(
    @('nothing changes (the disk alone)', "$St --writes 0 --blocks 60 --pace 1000"),
    @('4000 storage writes per block', "$St --writes 4000 --blocks 60 --pace 1000"),
    @('600 account updates per block', '--accounts 200000 --keys 50000 --blocks 60 --pace 1000'),
    @('4000 storage writes per block, again', "$St --writes 4000 --blocks 60 --pace 1000"),
    @('4000 storage writes, blocks as fast as they go', "$St --writes 4000 --blocks 60")
)
foreach ($r in $Runs) {
    Say "--- $($r[0])"
    Run 'state_db_bench' "$($r[1]) --dir `"$D\bench`""
}
Say "[$(Get-Date -Format s)] end"
if ($script:Bad -eq 0) { Say 'DISK TEST: DONE' } else { Say 'DISK TEST: FAILED' }
