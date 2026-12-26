# Shared by duo-test.ps1, duo-friend.ps1, backup.ps1 and backup-test.ps1.
$script:Procs = @()
function Say($m) { "[$(Get-Date -Format 'HH:mm:ss')] $m" | Add-Content $Log; Write-Host $m }
function Ask($m) { "[$(Get-Date -Format 'HH:mm:ss')] KARNA HAI: $m" | Add-Content $Log; Write-Host ''; Write-Host "  >>> $m" -ForegroundColor Yellow; Write-Host '' }
function StopAll { foreach ($p in $script:Procs) { try { if (-not $p.HasExited) { $p.Kill(); $p.WaitForExit() } } catch {} } }
function KeepAwake {
    try {
        $k = Add-Type -Name P -Namespace W -PassThru -MemberDefinition '[DllImport("kernel32.dll")] public static extern uint SetThreadExecutionState(uint f);'
        $null = $k::SetThreadExecutionState([uint32]2147483649)
    } catch {}
}
function Run($exe, $arguments, $out) {  # in the background, until StopAll
    $p = Start-Process -FilePath $exe -ArgumentList $arguments -NoNewWindow -PassThru -RedirectStandardOutput $out -RedirectStandardError "$out.err"
    $null = $p.Handle
    $script:Procs += $p
    return $p
}
function Q($exe, $arguments, $out) {  # one command; output in $script:Out, returns the exit code
    $p = Start-Process -FilePath $exe -ArgumentList $arguments -NoNewWindow -PassThru -RedirectStandardOutput $out -RedirectStandardError "$out.err"
    $null = $p.Handle
    $p.WaitForExit()
    $script:Out = (@(Get-Content $out, "$out.err" -ErrorAction SilentlyContinue)) -join "`n"
    return $p.ExitCode
}
function FindTunnel {
    if ($env:CLOUDFLARED) { return $env:CLOUDFLARED }
    $c = @(Get-Command cloudflared -CommandType Application -ErrorAction SilentlyContinue)
    if ($c.Count) { return $c[0].Path }
    foreach ($d in $env:ProgramFiles, ${env:ProgramFiles(x86)}) { $f = "$d\cloudflared\cloudflared.exe"; if (Test-Path $f) { return $f } }
    throw 'cloudflared nahi mila: pehle install-cloudflared.bat double-click karein, phir ye dobara'
}
function Arrived($pattern, $since, $folders) {  # newest file with this name saved after $since
    foreach ($f in @($folders | Where-Object { Test-Path $_ } | ForEach-Object { Get-ChildItem $_ -File -Filter $pattern } | Sort-Object LastWriteTime -Descending)) {
        if ($f.LastWriteTime -gt $since -and $f.Length -gt 100 -and $f.Length -lt 1000000) { return $f.FullName }
    }
    return $null
}
function Height($port) { try { return [int](Invoke-RestMethod -TimeoutSec 5 "http://127.0.0.1:$port/api/status").height } catch { return -1 } }
function BuildQchain {  # the version with backup and restore, from its source next to this script; returns the .exe
    $name = @('qchain-v0.33.0', 'qchain-v0.33.0-test') | Where-Object { (Test-Path (Join-Path $Root $_)) -or (Test-Path (Join-Path $Root "$_.tar.gz")) } | Select-Object -First 1
    if (-not $name) { throw 'qchain-v0.33.0.tar.gz is not in this folder' }
    $src = Join-Path $Root $name
    $exe = Join-Path $src 'target\release\qchain.exe'
    if (Test-Path $exe) { return $exe }
    if (-not (Test-Path $src)) {
        Push-Location $Root; $null = tar -xzf "$name.tar.gz"; $rc = $LASTEXITCODE; Pop-Location
        if ($rc -ne 0) { throw "$name.tar.gz could not be extracted" }
    }
    $tc = 'stable-x86_64-pc-windows-gnu'
    $env:PATH = "$env:USERPROFILE\.rustup\toolchains\$tc\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;$env:USERPROFILE\.cargo\bin;$env:PATH"
    Say "$name ban raha hai (5-8 minute)..."
    Push-Location $src
    $null = cmd /c "cargo +$tc build --release > `"$LogDir\backup-build.log`" 2>&1"
    $rc = $LASTEXITCODE; Pop-Location
    if ($rc -ne 0) { throw 'build failed, see logs\backup-build.log' }
    return $exe
}
