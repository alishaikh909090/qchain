# The friend's side of the two-laptop test: makes two keys here (only the public halves leave this laptop), waits for
# the invitation (the other side's link and the genesis block), then runs val2 and val3 until Enter is pressed and
# checks what they stored. Connects outwards only.
# For testing the script itself: CLOUDFLARED (another tunnel program), DUO_STOP_FILE, DUO_STEADY.
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$Log = Join-Path $Root 'friend-result.txt'
. (Join-Path $Root 'duo-common.ps1')
"[$(Get-Date -Format s)] friend side start" | Add-Content $Log
trap { Say ("SCRIPT ERROR: " + $_.Exception.Message + " (line " + $_.InvocationInfo.ScriptLineNumber + ")"); StopAll; Say 'FRIEND: FAILED (script error)'; exit 1 }
KeepAwake
$Exe = @(Get-ChildItem $Root | Where-Object { $_.Name -eq 'qchain.exe' -or $_.Name -eq 'qchain' })[0].FullName
$Cf = FindTunnel
$Start = Get-Date
# every run is a new chain, so it gets new keys and its own folder
$D = Join-Path $Root ('run-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
$Net = Join-Path $D 'net'
New-Item -ItemType Directory $D, $Net | Out-Null
$keys = @('qchain-friend-keys-1')
foreach ($v in 'val2', 'val3') {
    if ((Q $Exe "keygen --plaintext --dir `"$Net`" --name $v" (Join-Path $D "keygen-$v.txt")) -ne 0) { throw "keygen: $($script:Out)" }
    $keys += "$(Get-Content (Join-Path (Join-Path $Net 'keys') "$v.pub") -Raw)".Trim()
}
$KeyFile = Join-Path $Root 'friend-keys.txt'
$keys | Set-Content -Encoding ascii $KeyFile
Ask "Ye file dost ko bhejein (WhatsApp ya email): $KeyFile"
try { Start-Process explorer.exe "/select,`"$KeyFile`"" } catch {}
Ask 'Phir dost ki invite.txt ka intezar karein, aur usay isi folder mein ya Downloads mein save karein.'
$folders = @($Root, (Join-Path ([Environment]::GetFolderPath('UserProfile')) 'Downloads'))
$Inv = $null
while (-not $Inv) {
    Start-Sleep 2
    $f = Arrived 'invite*.txt' $Start $folders
    if (-not $f) { continue }
    $t = @(Get-Content $f | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    if ($t.Count -lt 4 -or $t[0] -ne 'qchain-invite-1' -or $t[1] -notmatch '^https://[a-z0-9-]+\.trycloudflare\.com$') { continue }
    if ($t[2] -ne $keys[1].Substring(0, 64)) { if ($bad -ne $f) { Say "invite kisi aur koshish ka hai, nayi file chahiye: $f"; $bad = $f }; continue }
    $Inv = $t
}
[IO.File]::WriteAllBytes((Join-Path $Net 'genesis.bin'), [Convert]::FromBase64String($Inv[3]))
Say 'invite mil gaya, connect ho raha hai...'
$null = Run $Cf "access tcp --hostname $($Inv[1]) --url 127.0.0.1:9710" (Join-Path $D 'tunnel.txt')
Start-Sleep 3
$env:QCHAIN_IDLE_BLOCK_MS = '1000'
foreach ($i in 2, 3) { $null = Run $Exe "node --dir `"$Net`" --key val$i --listen 127.0.0.1:$(9710 + $i) --seeds 127.0.0.1:9710,127.0.0.1:$(9715 - $i) --http 127.0.0.1:$(8710 + $i)" (Join-Path $D "node$i.txt") }
Say 'Chal raha hai. Ye window band na karein. Jo dost kahe wo karein; aakhir mein jaanch khud shuru hoti hai (ya Enter dabayein).'
$last = -1; $since = Get-Date; $shown = Get-Date; $quiet = $false; $told = $false; $back = $null
$steady = 480; if ($env:DUO_STEADY) { $steady = [int]$env:DUO_STEADY * 0.8 }
while ($true) {
    if ($env:DUO_STOP_FILE) { if (Test-Path $env:DUO_STOP_FILE) { break } }
    elseif ([Console]::KeyAvailable) { if ([Console]::ReadKey($true).Key -eq 'Enter') { break } }
    foreach ($p in $script:Procs) { if ($p.HasExited) { throw "a program stopped (exit $($p.ExitCode)), see the files in $D" } }
    $h = Height 8712
    if ($h -gt $last) {
        if ($h -ge 2 -and -not $told) { Say "JUR GAYE: block $h"; $told = $true }
        if ($quiet -and $told) { Say "blocks wapas shuru, $([int]((Get-Date) - $since).TotalSeconds) s ke waqfe ke baad"; $back = Get-Date }
        $quiet = $false; $last = $h; $since = Get-Date
    } elseif (-not $quiet -and ((Get-Date) - $since).TotalSeconds -gt 20) { Say "20 s se koi naya block nahi (block $last)"; $quiet = $true }
    # after the WiFi part and 8 more minutes of blocks, a long silence means that the other side has finished
    if ($quiet -and $back -and ($since - $back).TotalSeconds -ge $steady -and ((Get-Date) - $since).TotalSeconds -gt 90) { Say 'test khatam, jaanch ho rahi hai...'; break }
    if (((Get-Date) - $shown).TotalSeconds -ge 15) { Write-Host "  block $last"; $shown = Get-Date }
    Start-Sleep -Milliseconds 500
}
if ($last -gt 0) { Say "block $last hash $((Invoke-RestMethod -TimeoutSec 5 "http://127.0.0.1:8712/api/block/$last").hash)" }
StopAll
$bad = 0
foreach ($v in 'val2', 'val3') {
    $rc = Q $Exe "db verify --dir `"$Net`" --key $v --deep" (Join-Path $D "verify-$v.txt")
    foreach ($l in @($script:Out -split "`n")) { if ($l -match 'PROBLEM|re-executed|checked in') { Say "  $v`: $l" } }
    if ($rc -ne 0) { $bad++ }
}
$x = @(Select-String -Path (Join-Path $D 'node*.txt*') -Pattern 'panicked|FATAL|slash|equivocat')
if ($x.Count) { $bad++; Say "  in a node log: $($x[0].Line)" }
if ($bad) { Say "FRIEND: $bad FAILED" } else { Say 'FRIEND: ALL PASS' }
Ask "Ye file dost ko bhej dein: $Log"
