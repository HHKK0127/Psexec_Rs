# 注意: クライアントを介さずサービスを直接叩くテスト。
# M2 以降は session::open が制御パイプでブロックするため START_PENDING のまま FAIL する。
# M3 完了後に「クライアント起動込み」へ改修する。
#Requires -RunAsAdministrator
param([string]$Exe = "$PSScriptRoot\..\target\release\psexec_rs.exe")
$svc = 'psexec_rs_test'
$fail = 0

function Step($name, $block) {
    Write-Host "--- $name" -ForegroundColor Cyan
    & $block
    $code = $LASTEXITCODE
    if ($code -ne 0) { Write-Host "FAIL($code)" -ForegroundColor Red; $script:fail++ }
    else { Write-Host "ok" -ForegroundColor Green }
}

try {
    if (-not (Test-Path $Exe)) { throw "not found: $Exe" }

    Step 'create' { sc.exe create $svc binPath= "`"$Exe`" -service -name $svc -pipe $svc -parent 0" start= demand }
    Step 'qc'     { sc.exe qc $svc }
    Step 'start'  { sc.exe start $svc }
    Start-Sleep -Seconds 2
    Step 'query-running' { sc.exe query $svc }

    $state = (sc.exe query $svc | Out-String)
    if ($state -match 'RUNNING') { Write-Host 'state=RUNNING ok' -ForegroundColor Green }
    else { Write-Host 'state != RUNNING' -ForegroundColor Red; $fail++ }

    Step 'stop'   { sc.exe stop $svc }
    Start-Sleep -Seconds 2
    Step 'query-stopped' { sc.exe query $svc }

    $state = (sc.exe query $svc | Out-String)
    if ($state -match 'STOPPED') { Write-Host 'state=STOPPED ok' -ForegroundColor Green }
    else { Write-Host 'state != STOPPED' -ForegroundColor Red; $fail++ }
}
finally {
    sc.exe stop $svc 2>$null | Out-Null
    sc.exe delete $svc 2>$null | Out-Null
}

if ($fail -eq 0) { Write-Host "`nALL OK" -ForegroundColor Green; exit 0 }
Write-Host "`nFAILURES: $fail" -ForegroundColor Red
exit 1
