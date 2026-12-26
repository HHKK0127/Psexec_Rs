#Requires -RunAsAdministrator
param([string]$Exe = "$PSScriptRoot\..\target\release\psexec_rs.exe")
$fail = 0
$tmpDir = Join-Path $env:TEMP ("psexec_rs_e2e_" + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
function Case($name, $expect, $block) {
    Write-Host "--- $name" -ForegroundColor Cyan
    $out = (& $block | Out-String)
    $code = $LASTEXITCODE
    Write-Host $out.Trim()
    if ($code -ne $expect) { Write-Host "FAIL exit=$code expect=$expect" -ForegroundColor Red; $script:fail++ }
    else { Write-Host "ok" -ForegroundColor Green }
}
Case 'system'        0 { & $Exe \\localhost -s cmd /c whoami }
Case 'current-user'  0 { & $Exe \\localhost cmd /c whoami }
Case 'timeout'      -10 { & $Exe \\localhost -t 2 cmd /c "ping -n 10 127.0.0.1" }
Case 'working-dir'   0 { & $Exe \\localhost -w C:\Windows cmd /c cd }
Case 'working-dir-file' -9 { & $Exe \\localhost -w C:\Windows\win.ini cmd /c echo x }
Case 'detached'      0 { & $Exe \\localhost -d -s cmd /c whoami }
$bad = Join-Path $tmpDir 'psexec_rs_badapp.exe'
Set-Content -Path $bad -Value 'not an exe' -NoNewline
Case 'bad-exe'      -9 { & $Exe \\localhost $bad }
Remove-Item $bad -Force -ErrorAction SilentlyContinue

# -c: transfer a local exe and run it (transferred file must be gone afterwards)
$tool = Join-Path $tmpDir 'e2e_tool.exe'
Copy-Item "$env:SystemRoot\System32\cmd.exe" $tool -Force
Case 'copy-c'        0 { & $Exe \\localhost -c $tool /c whoami }
Remove-Item $tool -Force -ErrorAction SilentlyContinue

# -i: only where an active session exists (winver is classic Win32 so it shows)
if ((qwinsta 2>$null | Out-String) -match 'Active') {
    Case 'interactive' 0 { & $Exe \\localhost -d -i winver.exe }
    Start-Sleep -Seconds 2
    Get-Process winver -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
} else {
    Write-Host "--- interactive (skip: no active session)" -ForegroundColor Yellow
}
Start-Sleep -Seconds 4
Write-Host "--- clean" -ForegroundColor Cyan
& "$PSScriptRoot\verify_clean.ps1" -HostName localhost
if ($LASTEXITCODE -ne 0) { $fail++ }
Remove-Item $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
if ($fail) { Write-Host "FAILURES: $fail" -ForegroundColor Red; exit 1 }
Write-Host "ALL OK" -ForegroundColor Green
