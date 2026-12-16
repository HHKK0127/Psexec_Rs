param([Parameter(ValueFromRemainingArguments=$true)][string[]]$Args)
$loc = (Get-AppxPackage -AllUsers Microsoft.DesktopAppInstaller |
        Sort-Object Version -Descending | Select-Object -First 1).InstallLocation
if (-not $loc) { Write-Error 'App Installer not found'; exit 1 }
& (Join-Path $loc 'winget.exe') @Args
exit $LASTEXITCODE
