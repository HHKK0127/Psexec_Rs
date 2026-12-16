# Usage: always pass -ExecutionPolicy Bypass (K25280's default policy is Restricted):
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\win\winget.ps1 --version
# Via psexec_rs, run as SYSTEM (-s); execution requires AppX registration for the user
# (an unregistered profile gets Access denied even with -ExecutionPolicy Bypass).
param([Parameter(ValueFromRemainingArguments=$true)][string[]]$Args)
$loc = (Get-AppxPackage -AllUsers Microsoft.DesktopAppInstaller |
        Sort-Object Version -Descending | Select-Object -First 1).InstallLocation
if (-not $loc) { Write-Error 'App Installer not found'; exit 1 }
& (Join-Path $loc 'winget.exe') @Args
exit $LASTEXITCODE
