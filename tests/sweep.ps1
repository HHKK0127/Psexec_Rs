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

$knownDir = Join-Path $env:WINDIR 'Temp\psexecrs'
$knownFile = Join-Path $knownDir 'known.txt'
$fakeBin = '"C:\Windows\psexec_rs_fake.exe" -parent 999999'
$created = @()

function Del-Svc([string]$n) {
    & sc.exe delete $n *> $null
    Start-Sleep -Milliseconds 150
}
function Make-Orphan([string]$n) {
    Del-Svc $n
    & sc.exe create $n binPath= $fakeBin *> $null
    if ($LASTEXITCODE -ne 0) { return $false }
    $script:created += $n
    return $true
}
function Has-Svc([string]$n) {
    return ($null -ne (Get-Service -Name $n -ErrorAction SilentlyContinue))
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

$hadKnown = Test-Path $knownFile
$origKnown = if ($hadKnown) { [IO.File]::ReadAllText($knownFile) } else { $null }

try {
    # --- 1. known.txt absent + default-name orphan cleaned
    if (Test-Path $knownFile) { Remove-Item $knownFile -Force }
    $o1 = 'psexec_rs_orph_test1'
    if (-not (Make-Orphan $o1)) { Bad '1 setup orphan service' }
    $rc = Run-Tool @('cmd', '/c', 'echo sweep1')
    if ($rc -eq 0 -and -not (Has-Svc $o1)) { Ok '1 default-prefix orphan cleaned (known.txt absent)' }
    else { Bad "1 rc=$rc exists=$(Has-Svc $o1)" }
    $lines = @(Read-Known)
    if ((Test-Path $knownFile) -and $lines.Count -ge 1 -and ($lines | Where-Object { $_ -match '^psexec_rs_' })) {
        Ok "1 known.txt generated ($($lines -join ','))"
    } else { Bad "1 known.txt not generated: $($lines -join ',')" }

    # --- 2. -r custom name recorded, then cleaned via known.txt on a later run without -r
    $rn = 'sweep_custom_r_0001'
    $rc = Run-Tool @('-r', $rn, 'cmd', '/c', 'echo sweep2')
    $lines = @(Read-Known)
    if ($rc -eq 0 -and ($lines -contains $rn)) { Ok "-r name recorded in known.txt ($rn)" }
    else { Bad "2 -r record rc=$rc lines=$($lines -join ',')" }
    # make the -r name an orphan now (simulating a killed/left service), then run without -r
    if (-not (Make-Orphan $rn)) { Bad '2 setup custom orphan' }
    $rc = Run-Tool @('cmd', '/c', 'echo sweep2b')
    $lines = @(Read-Known)
    if ($rc -eq 0 -and -not (Has-Svc $rn) -and -not ($lines -contains $rn)) {
        Ok "-r orphan cleaned via known.txt on next run without -r"
    } else { Bad "2 custom orphan rc=$rc exists=$(Has-Svc $rn) lines=$($lines -join ',')" }

    # --- 3. foreign name with our binary + dead parent, NOT in known.txt -> kept
    $fn = 'sweep_foreign_orph_01'
    if (-not (Make-Orphan $fn)) { Bad '3 setup foreign orphan' }
    $rc = Run-Tool @('cmd', '/c', 'echo sweep3')
    if ($rc -eq 0 -and (Has-Svc $fn)) { Ok '3 foreign-named service with our binary is not cleaned (not in known)' }
    else { Bad "3 foreign service rc=$rc exists=$(Has-Svc $fn)" }

    # --- 4. known.txt older than 24h: line dropped and not used as candidate
    $sn = 'sweep_stale_24h_01'
    if (-not (Make-Orphan $sn)) { Bad '4 setup stale orphan' }
    New-Item -ItemType Directory -Force $knownDir | Out-Null
    [IO.File]::WriteAllText($knownFile, $sn + "`n")
    (Get-Item $knownFile).LastWriteTime = (Get-Date).AddHours(-25)
    $rc = Run-Tool @('cmd', '/c', 'echo sweep4')
    $lines = @(Read-Known)
    if ($rc -eq 0 -and (Has-Svc $sn) -and -not ($lines -contains $sn)) {
        Ok '4 stale (>24h) known line dropped and not swept'
    } else { Bad "4 stale rc=$rc exists=$(Has-Svc $sn) lines=$($lines -join ',')" }

    # --- 5. known.txt fresh line for a foreign orphan IS used and cleaned
    $kn = 'sweep_known_orphan_02'
    if (-not (Make-Orphan $kn)) { Bad '5 setup known orphan' }
    [IO.File]::WriteAllText($knownFile, $kn + "`n")
    $rc = Run-Tool @('cmd', '/c', 'echo sweep5')
    $lines = @(Read-Known)
    if ($rc -eq 0 -and -not (Has-Svc $kn) -and -not ($lines -contains $kn)) {
        Ok '5 fresh known line cleaned foreign orphan and removed from known.txt'
    } else { Bad "5 known orphan rc=$rc exists=$(Has-Svc $kn) lines=$($lines -join ',')" }
}
finally {
    foreach ($n in $created) { Del-Svc $n }
    foreach ($n in @('psexec_rs_orph_test1', 'sweep_custom_r_0001', 'sweep_foreign_orph_01', 'sweep_stale_24h_01', 'sweep_known_orphan_02')) {
        if (Has-Svc $n) { Del-Svc $n }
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
