#Requires -RunAsAdministrator
param([string]$Exe = "$PSScriptRoot\..\target\release\psexec_rs.exe")
$fail = 0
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
Case 'detached'      0 { & $Exe \\localhost -d -s cmd /c whoami }
$bad = 'C:\Windows\psexec_rs_badapp.exe'
Set-Content -Path $bad -Value 'not an exe' -NoNewline
Case 'bad-exe'      -9 { & $Exe \\localhost $bad }
Remove-Item $bad -Force -ErrorAction SilentlyContinue
Start-Sleep -Seconds 4
Write-Host "--- clean" -ForegroundColor Cyan
& "$PSScriptRoot\verify_clean.ps1"
if ($LASTEXITCODE -ne 0) { $fail++ }
if ($fail) { Write-Host "FAILURES: $fail" -ForegroundColor Red; exit 1 }
Write-Host "ALL OK" -ForegroundColor Green
