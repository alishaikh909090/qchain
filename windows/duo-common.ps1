# Shared by duo-test.ps1 and duo-friend.ps1.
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
