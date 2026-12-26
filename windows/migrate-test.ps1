# Migration test on COPIES of the laptop's chain folders (pubnet, pubnet-protocol2).
# Started by migrate-test.bat. It never writes to the original folders: it copies genesis.bin and each
# node-valN folder (no keys) into a new migtest-<time> folder, then on each copy runs
#   qchain db migrate, qchain db verify --deep, qchain db export-legacy
# with a qchain.exe built from qchain-v<version>.tar.gz (the installed qchain.exe is not replaced), and
# checks with SHA-256 that the moved-aside and exported files equal the originals and that the
# originals did not change. Log: logs\migrate-test.log. Ends with MIGRATE TEST: ALL PASS or FAILED.
$ErrorActionPreference = 'Stop'
trap { ("SCRIPT ERROR: " + $_.Exception.Message + " (line " + $_.InvocationInfo.ScriptLineNumber + ")") | Add-Content (Join-Path (Split-Path -Parent $PSCommandPath) 'logs\migrate-test.log'); Write-Host $_; 'MIGRATE TEST: FAILED (script error)' | Add-Content (Join-Path (Split-Path -Parent $PSCommandPath) 'logs\migrate-test.log'); exit 1 }
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$Ver = '0.32.0'
$Log = Join-Path $Root 'logs\migrate-test.log'
New-Item -ItemType Directory -Force (Join-Path $Root 'logs') | Out-Null
"[$(Get-Date -Format s)] migrate test v$Ver start" | Set-Content $Log
function Say($m) { $m | Add-Content $Log; Write-Host $m }
$script:Failed = 0
function Check($ok, $what) {
    if ($ok) { Say "  PASS: $what" } else { Say "  FAIL: $what"; $script:Failed++ }
}
function Sha($p) { if (Test-Path -LiteralPath $p) { (Get-FileHash -Algorithm SHA256 -LiteralPath $p).Hash } else { 'missing' } }

# 1. nothing may be running on these folders
if (Get-Process -Name qchain -ErrorAction SilentlyContinue) {
    Say 'qchain.exe is running: stop the testnet first (testnet-down.bat), then start this again.'
    Say 'MIGRATE TEST: NOT RUN'; exit 1
}

# 2. build that version next to the installed binary, without replacing it
$Tc = 'stable-x86_64-pc-windows-gnu'
$env:PATH = "$env:USERPROFILE\.rustup\toolchains\$Tc\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;$env:USERPROFILE\.cargo\bin;$env:PATH"
$Src = Join-Path $Root "qchain-v$Ver"
$Exe = Join-Path $Src 'target\release\qchain.exe'
if (-not (Test-Path $Exe)) {
    Say "building qchain v$Ver from qchain-v$Ver.tar.gz (installed qchain.exe is not touched)..."
    if (-not (Test-Path $Src)) {
        Push-Location $Root; tar -xzf "qchain-v$Ver.tar.gz"; $rc = $LASTEXITCODE; Pop-Location
        if ($rc -ne 0) { Say 'EXTRACT FAILED'; Say 'MIGRATE TEST: FAILED'; exit 1 }
    }
    Push-Location $Src
    cmd /c "cargo +$Tc build --release > `"$Root\logs\build-v$Ver.log`" 2>&1"
    $rc = $LASTEXITCODE; Pop-Location
    if ($rc -ne 0) { Say "BUILD FAILED (logs\build-v$Ver.log)"; Say 'MIGRATE TEST: FAILED'; exit 1 }
}
Say "binary: $(& $Exe --version)"
cmd /c "`"$Exe`" selftest > `"$Root\logs\selftest-v$Ver.log`" 2>&1"  # cmd: stderr of a native tool must not become a PowerShell error
Check ($LASTEXITCODE -eq 0) "selftest of the v$Ver binary (logs\selftest-v$Ver.log)"

# runs one qchain command, records its output, exit code, wall time and peak memory
function Run($name, [string[]]$qargs, $out) {
    $t0 = Get-Date
    $p = Start-Process -FilePath $Exe -ArgumentList $qargs -NoNewWindow -PassThru `
        -RedirectStandardOutput $out -RedirectStandardError "$out.err"
    $null = $p.Handle  # keeps the exit code readable
    $peak = 0
    while (-not $p.HasExited) {
        try { $p.Refresh(); if ($p.PeakWorkingSet64 -gt $peak) { $peak = $p.PeakWorkingSet64 } } catch {}
        Start-Sleep -Milliseconds 250
    }
    $p.WaitForExit()
    $secs = [math]::Round(((Get-Date) - $t0).TotalSeconds, 1)
    $last = (Get-Content $out, "$out.err" -ErrorAction SilentlyContinue | Where-Object { $_ } | Select-Object -Last 1)
    Say ("    {0}: exit {1}, {2} s, peak memory {3} MB: {4}" -f $name, $p.ExitCode, $secs, [math]::Round($peak / 1MB), $last)
    return $p.ExitCode
}

# 3. which nodes: all of them if there is room, else node-val0 of each chain
$Chains = @('pubnet', 'pubnet-protocol2') | Where-Object { Test-Path (Join-Path $Root "$_\genesis.bin") }
$Nodes = @()
foreach ($c in $Chains) {
    foreach ($d in Get-ChildItem -Directory (Join-Path $Root $c) -Filter 'node-*') {
        if (Test-Path (Join-Path $d.FullName 'blocks.bin')) { $Nodes += [pscustomobject]@{ Chain = $c; Dir = $d } }
    }
}
$need = 0; foreach ($n in $Nodes) { $need += 3.2 * (Get-Item (Join-Path $n.Dir.FullName 'blocks.bin')).Length }
$free = (Get-PSDrive -Name ($Root.Substring(0, 1))).Free
Say ("free space {0:N1} GB; all {1} nodes need about {2:N1} GB" -f ($free / 1GB), $Nodes.Count, ($need / 1GB))
if ($free -lt $need + 2GB) {
    $Nodes = $Nodes | Where-Object { $_.Dir.Name -eq 'node-val0' }
    $need = 0; foreach ($n in $Nodes) { $need += 3.2 * (Get-Item (Join-Path $n.Dir.FullName 'blocks.bin')).Length }
    Say ("not enough room for all: testing node-val0 of each chain only ({0:N1} GB)" -f ($need / 1GB))
    if ($free -lt $need + 2GB) { Say 'not enough free disk space even for that'; Say 'MIGRATE TEST: NOT RUN'; exit 1 }
}

# 4. fingerprints of every original file, before anything else happens
$Files = @('blocks.bin', 'tip.bin', 'consensus.bin')
$Before = @{}
foreach ($c in $Chains) { $Before["$c\genesis.bin"] = Sha (Join-Path $Root "$c\genesis.bin") }
foreach ($n in $Nodes) { foreach ($f in $Files) { $k = "$($n.Chain)\$($n.Dir.Name)\$f"; $Before[$k] = Sha (Join-Path $n.Dir.FullName $f) } }
foreach ($n in $Nodes) {
    $s = (Get-ChildItem -LiteralPath $n.Dir.FullName -Name) -join ', '
    Say "original $($n.Chain)\$($n.Dir.Name): $s; blocks.bin $((Get-Item (Join-Path $n.Dir.FullName 'blocks.bin')).Length) bytes, sha256 $($Before["$($n.Chain)\$($n.Dir.Name)\blocks.bin"])"
}

# 5. copy, migrate, verify, export back, compare
$Test = Join-Path $Root ("migtest-" + (Get-Date -Format 'yyyyMMdd-HHmmss'))
Say "copies go to $Test (delete it yourself afterwards)"
$Roots = @{}
foreach ($n in $Nodes) {
    $c = $n.Chain; $key = $n.Dir.Name -replace '^node-', ''
    $cd = Join-Path $Test $c
    if (-not (Test-Path $cd)) { New-Item -ItemType Directory -Force $cd | Out-Null; Copy-Item (Join-Path $Root "$c\genesis.bin") $cd }
    $nd = Join-Path $cd $n.Dir.Name
    Say "== $c $key"
    Copy-Item -LiteralPath $n.Dir.FullName -Destination $nd -Recurse
    Check ((Sha (Join-Path $nd 'blocks.bin')) -eq $Before["$c\$($n.Dir.Name)\blocks.bin"]) 'copy of blocks.bin equals the original'
    $o = Join-Path $Test "$c-$key"
    $rc = Run 'db migrate' @('db', 'migrate', '--dir', "`"$cd`"", '--key', $key) "$o-migrate.txt"
    Check ($rc -eq 0 -and (Test-Path (Join-Path $nd 'STORAGE'))) 'db migrate exit 0, STORAGE written'
    Check ((Sha (Join-Path $nd 'legacy-v0.20\blocks.bin')) -eq $Before["$c\$($n.Dir.Name)\blocks.bin"]) 'moved-aside legacy-v0.20\blocks.bin equals the original'
    Check ((Sha (Join-Path $nd 'tip.bin')) -eq $Before["$c\$($n.Dir.Name)\tip.bin"]) 'tip.bin unchanged by the migration'
    $rc = Run 'db verify --deep' @('db', 'verify', '--dir', "`"$cd`"", '--key', $key, '--deep') "$o-verify.txt"
    Check ($rc -eq 0) 'db verify --deep: no problems'
    # (PowerShell names are not case-sensitive: never call a variable $root here, it is $Root)
    $rootLine = Select-String -Path "$o-verify.txt" -Pattern 'state root (\w+)' | Select-Object -Last 1
    $blocksLine = Select-String -Path "$o-verify.txt" -Pattern 're-executed (\d+) blocks' | Select-Object -Last 1
    if ($rootLine -and $blocksLine) { $Roots["$c $key"] = "$($blocksLine.Matches[0].Groups[1].Value) blocks, state root $($rootLine.Matches[0].Groups[1].Value)" }
    $rc = Run 'db export-legacy' @('db', 'export-legacy', '--dir', "`"$cd`"", '--key', $key) "$o-export.txt"
    Check ($rc -eq 0) 'db export-legacy exit 0'
    Check ((Sha (Join-Path $nd 'blocks.bin')) -eq $Before["$c\$($n.Dir.Name)\blocks.bin"]) 'exported blocks.bin equals the original byte for byte'
    Check ((Sha (Join-Path $nd 'tip.bin')) -eq $Before["$c\$($n.Dir.Name)\tip.bin"]) 'tip.bin still equals the original'
}

# 6. the nodes of one chain must agree, and the originals must be exactly as before
foreach ($c in $Chains) {
    $mine = $Roots.Keys | Where-Object { $_ -like "$c *" }
    $mine | ForEach-Object { Say "  $_ -> $($Roots[$_])" }
    # nodes of one chain at the same height must have the same state root
    $byHeight = $mine | Group-Object { ($Roots[$_] -split ' ')[0] }
    foreach ($g in $byHeight) {
        $distinct = @($g.Group | ForEach-Object { $Roots[$_] } | Sort-Object -Unique)
        Check ($distinct.Count -eq 1) "$c, $($g.Name) blocks: all $($g.Count) node(s) re-execute to the same state root"
    }
}
foreach ($k in $Before.Keys) {
    $now = Sha (Join-Path $Root $k)
    Check ($now -eq $Before[$k]) "original $k unchanged"
}
foreach ($n in $Nodes) {
    Check (-not (Test-Path (Join-Path $n.Dir.FullName 'STORAGE'))) "no STORAGE written into the original $($n.Chain)\$($n.Dir.Name)"
}
if ($script:Failed -eq 0) { Say 'MIGRATE TEST: ALL PASS' } else { Say "MIGRATE TEST: $script:Failed FAILED" }
Say "[$(Get-Date -Format s)] done"
