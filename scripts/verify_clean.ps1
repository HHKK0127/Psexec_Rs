# M3 以降の受け入れ確認。実行後に残骸ゼロであることを検証する。
param([string]$HostName = "localhost")

$fail = 0

$svc = Get-Service -Name 'psexec_rs_*' -ErrorAction SilentlyContinue
if ($svc) { Write-Host "残存サービス: $($svc.Name -join ', ')" -ForegroundColor Red; $fail++ }
else      { Write-Host "サービス: なし" -ForegroundColor Green }

$exe = Get-ChildItem 'C:\Windows\psexec_rs_*.exe' -ErrorAction SilentlyContinue
if ($exe) { Write-Host "残存 exe: $($exe.Name -join ', ')" -ForegroundColor Red; $fail++ }
else      { Write-Host "リモート exe: なし" -ForegroundColor Green }

$pipe = [System.IO.Directory]::GetFiles('\\.\pipe\') | Where-Object { $_ -match 'psexec_rs' }
if ($pipe) { Write-Host "残存パイプ: $($pipe -join ', ')" -ForegroundColor Red; $fail++ }
else       { Write-Host "パイプ: なし" -ForegroundColor Green }

if ($fail -gt 0) { exit 1 } else { Write-Host "OK" -ForegroundColor Green; exit 0 }
