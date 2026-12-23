# Backup of the laptop's chains (started by backup.bat). For pubnet and, if they are here, the two old chains:
#  1. checks that the four nodes of a chain have the same blocks (then one backup is enough for all four)
#  2. writes backups\<chain>-<date>.qbak with the new qchain, and executes it again from genesis
# Nothing is changed or deleted. A backup holds no keys: keys\ and secrets\ must be kept separately.
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$LogDir = Join-Path $Root 'logs'
$Log = Join-Path $LogDir 'backup.log'
New-Item -ItemType Directory -Force $LogDir | Out-Null
"[$(Get-Date -Format s)] backup start" | Set-Content $Log
. (Join-Path $Root 'duo-common.ps1')
$script:Failed = 0
$skipped = @()
trap { Say ("SCRIPT ERROR: " + $_.Exception.Message + " (line " + $_.InvocationInfo.ScriptLineNumber + ")"); Say 'BACKUP: FAILED'; exit 1 }
KeepAwake

$Exe = $env:QCHAIN_EXE
if (-not $Exe) { $Exe = BuildQchain }
# a chain in the v0.20 layout has no lock that shows a running node
if (@(Get-Process qchain -ErrorAction SilentlyContinue).Count) { throw 'qchain is running: stop the testnet first (testnet-down.bat)' }
$To = Join-Path $Root 'backups'
New-Item -ItemType Directory -Force $To | Out-Null
$day = Get-Date -Format 'yyyyMMdd-HHmmss'
foreach ($chain in 'pubnet', 'pubnet-protocol2', 'net') {
    $dir = Join-Path $Root $chain
    if (-not (Test-Path (Join-Path $dir 'genesis.bin'))) { continue }
    Say "--- $chain"
    # the v0.20 layout keeps all blocks in blocks.bin: equal files are equal chains
    $sums = @(0..3 | ForEach-Object { Join-Path $dir "node-val$_\blocks.bin" } | Where-Object { Test-Path $_ } | ForEach-Object { (Get-FileHash -Algorithm SHA256 -LiteralPath $_).Hash })
    if ($sums.Count) {
        $n = @($sums | Sort-Object -Unique).Count
        if ($n -eq 1) { Say "  the $($sums.Count) nodes have the same blocks: one backup is enough" } else { Say "  note: the nodes' block files differ ($n kinds); this backup is of val0 only" }
    }
    $file = Join-Path $To "$chain-$day.qbak"
    $rc = Q $Exe "db backup --dir `"$dir`" --key val0 --out `"$file`"" (Join-Path $LogDir "backup-$chain.txt")
    Say ('  ' + ($script:Out -replace "`r?`n", "`n  ").Trim())
    if ($rc -ne 0) { Say "  FAIL: $chain was not backed up"; $script:Failed++; continue }
    $rc = Q $Exe "db check-backup `"$file`" --deep" (Join-Path $LogDir "backup-$chain-check.txt")
    Say ('  ' + ($script:Out -replace "`r?`n", "`n  ").Trim())
    if ($rc -eq 0) { Say "  PASS: $chain" }
    elseif ($script:Out -match 'made before v0\.15') {
        Rename-Item $file "$chain-$day.cannot-be-restored.qbak"
        Say "  NOT BACKED UP: $chain was made before v0.15 and this qchain cannot execute it. Keep the folder $chain itself."
        $skipped += $chain
    } else { Say "  FAIL: the backup of $chain does not check"; $script:Failed++ }
}
Say ''
Say 'Copy the folder backups\ to a USB stick or another disk. It holds no keys: keep keys\ and secrets\ of each chain separately.'
if ($script:Failed) { Say "BACKUP: $($script:Failed) FAILED"; exit 1 }
if ($skipped.Count) { Say "BACKUP: OK, but not for: $($skipped -join ', ')" } else { Say 'BACKUP: OK' }
