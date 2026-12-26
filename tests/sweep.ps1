#Requires -RunAsAdministrator
<#
.SYNOPSIS
    sweep_orphans candidate filtering / known.txt checks (v0.4.4).

.DESCRIPTION
    Creates fake orphan services on localhost (binPath contains psexec_rs and a dead
    parent PID) and checks:
      - default-name orphans (psexec_rs_*) are removed even without known.txt
      - a -r-created custom name is cleaned on a later run without -r via known.txt
      - known.txt missing still works
      - lines older than 24h (file mtime) are dropped and not used as candidates
      - a foreign-named service with our binary is NOT removed unless listed in known.txt
      - orphan exe matching a known line with no same-name service:
        old (creation >=60s) exe deleted with its line; newer (<60s) both kept;
        delete failure keeps both (no half cleanup)
    Uses only localhost SCM + ADMIN$; run elevated.

.PARAMETER Exe
    Path to psexec_rs.exe. Defaults to ..\target\release\psexec_rs.exe.
#>
param(
    [string]$Exe = "$PSScriptRoot\..\target\release\psexec_rs.exe"
)

$ErrorActionPreference = 'Stop'
$fail = 0
$pass = 0
function Ok($m) { Write-Host "ok   - $m" -ForegroundColor Green; $script:pass++ }
function Bad($m) { Write-Host "FAIL - $m" -ForegroundColor Red; $script:fail++ }
if (-not (Test-Path $Exe)) { Write-Host "psexec_rs not found: $Exe" -ForegroundColor Red; exit 2 }
$Exe = (Resolve-Path $Exe).Path

$knownDir = Join-Path $env:ProgramData 'psexec_rs'
$knownFile = Join-Path $knownDir 'known.txt'
$fakeBin = '"C:\Windows\psexec_rs_fake.exe" -parent 999999'
$adminUnc = '\\127.0.0.1\ADMIN$'
$runId = ([guid]::NewGuid().ToString('N')).Substring(0, 8)
$hex1 = ([guid]::NewGuid().ToString('N')).Substring(0, 8)
$hex2 = ([guid]::NewGuid().ToString('N')).Substring(0, 8)
$created = @()
$createdExes = @()

function Has-Svc([string]$n) {
    return ($null -ne (Get-Service -Name $n -ErrorAction SilentlyContinue))
}
function Wait-SvcGone([string]$n, [int]$TimeoutMs = 10000) {
    $deadline = (Get-Date).AddMilliseconds($TimeoutMs)
    while ((Get-Date) -lt $deadline) {
        if (-not (Has-Svc $n)) { return $true }
        Start-Sleep -Milliseconds 100
    }
    return -not (Has-Svc $n)
}
function Del-Svc([string]$n) {
    if (Has-Svc $n) { & sc.exe delete $n *> $null }
    [void](Wait-SvcGone $n 10000)
}
function Make-Orphan([string]$n) {
    if (Has-Svc $n) { Del-Svc $n }
    # sc delete marks a service for deletion asynchronously (1072 on recreate).
    # Poll sc create until SCM has released the name; fail fast enough to avoid
    # cascading every later case if the environment is broken.
    $deadline = (Get-Date).AddSeconds(10)
    $lastOut = ''
    $lastCode = 0
    while ((Get-Date) -lt $deadline) {
        $lastOut = (& sc.exe create $n binPath= $fakeBin 2>&1 | Out-String).Trim()
        $lastCode = $LASTEXITCODE
        if ($lastCode -eq 0) {
            $script:created += $n
            return $true
        }
        Start-Sleep -Milliseconds 150
    }
    Write-Host "setup: sc create $n failed rc=$lastCode out=[$lastOut]" -ForegroundColor Red
    return $false
}
function New-OrphanOrThrow([string]$n) {
    if (-not (Make-Orphan $n)) { throw "setup failed: could not create orphan service $n" }
}
function Run-Tool([string[]]$extra) {
    $args2 = @('\\127.0.0.1', '-t', '30') + $extra
    & $Exe @args2 *> $null
    return $LASTEXITCODE
}
function Read-Known {
    if (-not (Test-Path $knownFile)) { return @() }
    return @(Get-Content -Path $knownFile -ErrorAction SilentlyContinue | Where-Object { $_.Trim() -ne '' })
}
function Add-TestExe([string]$name, [string]$body, [int]$ageSeconds) {
    $path = $adminUnc + '\' + $name
    [IO.File]::WriteAllText($path, $body)
    if ($ageSeconds -gt 0) {
        (Get-Item -LiteralPath $path).CreationTime = (Get-Date).AddSeconds(-$ageSeconds)
    }
    $script:createdExes += $path
    return $path
}

$hadKnown = Test-Path $knownFile
$origKnown = if ($hadKnown) { [IO.File]::ReadAllText($knownFile) } else { $null }

try {
    # --- 1. known.txt absent + default-name orphan cleaned
    if (Test-Path $knownFile) { Remove-Item $knownFile -Force }
    $o1 = "psexec_rs_orph_$runId"
    New-OrphanOrThrow $o1
    $rc = Run-Tool @('cmd', '/c', 'echo sweep1')
    if ($rc -eq 0 -and -not (Has-Svc $o1)) { Ok '1 default-prefix orphan cleaned (known.txt absent)' }
    else { Bad "1 rc=$rc exists=$(Has-Svc $o1)" }
    $lines = @(Read-Known)
    if ((Test-Path $knownFile) -and $lines.Count -ge 1 -and ($lines | Where-Object { $_ -match '^psexec_rs_' })) {
        Ok "1 known.txt generated ($($lines -join ','))"
    } else { Bad "1 known.txt not generated: $($lines -join ',')" }

    # --- 2. -r custom name recorded, then cleaned via known.txt on a later run without -r
    $rn = "sweep_custom_$runId"
    $rc = Run-Tool @('-r', $rn, 'cmd', '/c', 'echo sweep2')
    $lines = @(Read-Known)
    if ($rc -eq 0 -and ($lines -contains $rn)) { Ok "-r name recorded in known.txt ($rn)" }
    else { Bad "2 -r record rc=$rc lines=$($lines -join ',')" }
    # make the -r name an orphan now (simulating a killed/left service), then run without -r
    New-OrphanOrThrow $rn
    $rc = Run-Tool @('cmd', '/c', 'echo sweep2b')
    $lines = @(Read-Known)
    if ($rc -eq 0 -and -not (Has-Svc $rn) -and -not ($lines -contains $rn)) {
        Ok '-r orphan cleaned via known.txt on next run without -r'
    } else { Bad "2 custom orphan rc=$rc exists=$(Has-Svc $rn) lines=$($lines -join ',')" }

    # --- 3. foreign name with our binary + dead parent, NOT in known.txt -> kept
    $fn = "sweep_foreign_$runId"
    New-OrphanOrThrow $fn
    $rc = Run-Tool @('cmd', '/c', 'echo sweep3')
    if ($rc -eq 0 -and (Has-Svc $fn)) { Ok '3 foreign-named service with our binary is not cleaned (not in known)' }
    else { Bad "3 foreign service rc=$rc exists=$(Has-Svc $fn)" }

    # --- 4. known.txt older than 24h: line dropped and not used as candidate
    $sn = "sweep_stale_$runId"
    New-OrphanOrThrow $sn
    New-Item -ItemType Directory -Force $knownDir | Out-Null
    [IO.File]::WriteAllText($knownFile, $sn + "`n")
    (Get-Item $knownFile).LastWriteTime = (Get-Date).AddHours(-25)
    $rc = Run-Tool @('cmd', '/c', 'echo sweep4')
    $lines = @(Read-Known)
    if ($rc -eq 0 -and (Has-Svc $sn) -and -not ($lines -contains $sn)) {
        Ok '4 stale (>24h) known line dropped and not swept'
    } else { Bad "4 stale rc=$rc exists=$(Has-Svc $sn) lines=$($lines -join ',')" }

    # --- 5. known.txt fresh line for a foreign orphan IS used and cleaned
    $kn = "sweep_known_$runId"
    New-OrphanOrThrow $kn
    [IO.File]::WriteAllText($knownFile, $kn + "`n")
    $rc = Run-Tool @('cmd', '/c', 'echo sweep5')
    $lines = @(Read-Known)
    if ($rc -eq 0 -and -not (Has-Svc $kn) -and -not ($lines -contains $kn)) {
        Ok '5 fresh known line cleaned foreign orphan and removed from known.txt'
    } else { Bad "5 known orphan rc=$rc exists=$(Has-Svc $kn) lines=$($lines -join ',')" }

    # --- 6. known line + no same-name service + old exe -> exe and line removed
    $eold = "psexec_rs_old_$runId"
    $pold = Add-TestExe ($eold + '.exe') 'old' 120
    [IO.File]::WriteAllText($knownFile, $eold + "`n")
    $rc = Run-Tool @('cmd', '/c', 'echo sweep6')
    $lines = @(Read-Known)
    if ($rc -eq 0 -and -not (Test-Path -LiteralPath $pold) -and -not ($lines -contains $eold)) {
        Ok '6 old orphan exe deleted and known line removed together'
    } else { Bad "6 old orphan exe rc=$rc exists=$(Test-Path -LiteralPath $pold) lines=$($lines -join ',')" }

    # --- 7. newer than 60s orphan exe is kept together with its known line
    $enew = "psexec_rs_new_$runId"
    $pnew = Add-TestExe ($enew + '.exe') 'new' 0
    [IO.File]::WriteAllText($knownFile, $enew + "`n")
    $rc = Run-Tool @('cmd', '/c', 'echo sweep7')
    $lines = @(Read-Known)
    if ($rc -eq 0 -and (Test-Path -LiteralPath $pnew) -and ($lines -contains $enew)) {
        Ok '7 new (<60s) orphan exe and known line both kept'
    } else { Bad "7 new orphan exe rc=$rc exists=$(Test-Path -LiteralPath $pnew) lines=$($lines -join ',')" }

    # --- 8. delete failure keeps both exe and line (no half cleanup)
    $elock = "psexec_rs_lock_$runId"
    $plock = Add-TestExe ($elock + '.exe') 'locked' 120
    $fs = [IO.File]::Open($plock, 'Open', 'ReadWrite', 'ReadWrite')
    try {
        [IO.File]::WriteAllText($knownFile, $elock + "`n")
        $rc = Run-Tool @('cmd', '/c', 'echo sweep8')
    } finally { $fs.Close() }
    $lines = @(Read-Known)
    if ($rc -eq 0 -and (Test-Path -LiteralPath $plock) -and ($lines -contains $elock)) {
        Ok '8 delete failure keeps exe and known line (no half cleanup)'
    } else { Bad "8 delete failure rc=$rc exists=$(Test-Path -LiteralPath $plock) lines=$($lines -join ',')" }

    # --- 9. unknown orphan service exe (not in known.txt) older than 60s -> swept
    $eu = "psexec_rs_$hex1"
    $pu = Add-TestExe ($eu + '.exe') 'old' 120
    if (Test-Path $knownFile) { Remove-Item $knownFile -Force }
    $rc = Run-Tool @('cmd', '/c', 'echo sweep9')
    if ($rc -eq 0 -and -not (Test-Path -LiteralPath $pu)) {
        Ok '9 old orphan service exe not in known.txt is swept'
    } else { Bad "9 unknown old exe rc=$rc exists=$(Test-Path -LiteralPath $pu)" }

    # --- 10. new unknown orphan service exe (<60s) is kept
    $eun = "psexec_rs_$hex2"
    $pun = Add-TestExe ($eun + '.exe') 'new' 0
    $rc = Run-Tool @('cmd', '/c', 'echo sweep10')
    if ($rc -eq 0 -and (Test-Path -LiteralPath $pun)) {
        Ok '10 new (<60s) unknown orphan service exe is kept'
    } else { Bad "10 unknown new exe rc=$rc exists=$(Test-Path -LiteralPath $pun)" }
}
catch {
    Bad "setup failure: $_"
}
finally {
    foreach ($n in $created) { if (Has-Svc $n) { Del-Svc $n } }
    foreach ($p in $createdExes) {
        if (Test-Path -LiteralPath $p) { [IO.File]::Delete($p) }
    }
    if ($hadKnown) {
        New-Item -ItemType Directory -Force $knownDir | Out-Null
        [IO.File]::WriteAllText($knownFile, $origKnown)
    } else {
        if (Test-Path $knownFile) { Remove-Item $knownFile -Force }
    }
}

Write-Host '----'
if ($fail -gt 0) {
    Write-Host "FAILURES: $fail (pass $pass)" -ForegroundColor Red
    exit 1
}
Write-Host "ALL OK (pass $pass)" -ForegroundColor Green
exit 0
