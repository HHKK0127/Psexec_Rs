#Requires -Version 5.1
<#
.SYNOPSIS
    Log level / log file checks for v0.4.9.

.DESCRIPTION
    Runs the CLI against 127.0.0.1 (needs elevation for remote exec) and checks:
      - --log-level error/warn/info/debug/trace output differences
      - --debug and PSEXEC_RS_TRACE=1 aliases
      - --log-file truncate / --log-append / --log-max-bytes (marker, cap)
      - -p value never appears in stderr or the log file
      - -d info line
      - MCP execute result logFile + error level line
    ASCII only; log files under %TEMP%\psexec_rs_log_*.
#>
param(
    [string]$Exe = "$PSScriptRoot\..\target\release\psexec_rs.exe"
)
$ErrorActionPreference = 'Stop'
$fail = 0
$pass = 0
function Ok($m)  { Write-Host "ok   - $m" -ForegroundColor Green;  $script:pass++ }
function Bad($m) { Write-Host "FAIL - $m" -ForegroundColor Red;    $script:fail++ }
if (-not (Test-Path $Exe)) { Write-Host "psexec_rs not found: $Exe" -ForegroundColor Red; exit 2 }
$Exe = (Resolve-Path $Exe).Path
$dir = Join-Path $env:TEMP ("psexec_rs_log_" + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force $dir | Out-Null

function Run-Cli {
    param([string]$Tag, [string[]]$ArgList, [hashtable]$Env = @{})
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.Arguments = ($ArgList | ForEach-Object { if ($_ -match '[\s|&<>^]') { '"' + ($_ -replace '"','\"') + '"' } else { $_ } }) -join ' '
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    foreach ($k in @('PSEXEC_RS_TRACE')) { $psi.EnvironmentVariables.Remove($k) }
    foreach ($k in $Env.Keys) { $psi.EnvironmentVariables[$k] = $Env[$k] }
    $p = [System.Diagnostics.Process]::Start($psi)
    $ot = $p.StandardOutput.ReadToEndAsync()
    $et = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit(120000)) { try { $p.Kill() } catch {}; throw "Run-Cli timeout in log.ps1" }
    return @{ out = $ot.Result; err = $et.Result; rc = $p.ExitCode }
}
$base = @('\\127.0.0.1', '-t', '30', 'cmd', '/c', 'echo logtest')

# 1. level filtering
$r = Run-Cli 'error-ok' (@('--log-level', 'error') + $base)
if ($r.rc -eq 0 -and $r.err -notmatch '\[i\]' -and $r.err -notmatch '\[debug\]' -and $r.err -notmatch '\[trace\]' -and $r.err -notmatch '\[!\]') { Ok 'log-level error: no info/debug/trace/warn on success' }
else { Bad "log-level error: [$($r.err)]" }
$r = Run-Cli 'error-fail' (@('--log-level', 'error', '\\127.0.0.1', '-t', '30', 'cmd', '/c', 'exit 3'))
if ($r.rc -eq 3 -and $r.err -match '\[!\] exit_code=3' -and $r.err -notmatch '\[i\]') { Ok 'log-level error: failure line remains' }
else { Bad "log-level error fail: rc=$($r.rc) [$($r.err)]" }
$r = Run-Cli 'warn' (@('--log-level', 'warn') + $base)
if ($r.rc -eq 0 -and $r.err -notmatch '\[i\]' -and $r.err -notmatch '\[debug\]' -and $r.err -notmatch '\[trace\]') { Ok 'log-level warn: silent success' }
else { Bad "log-level warn: [$($r.err)]" }
$r = Run-Cli 'info' (@('--log-level', 'info') + $base)
if ($r.rc -eq 0 -and $r.err -match '\[i\] run start host=127\.0\.0\.1' -and $r.err -match '\[i\] run end host=127\.0\.0\.1 exit=0 mapped=0 clamped=0 ms=' -and $r.err -notmatch '\[debug\]' -and $r.err -notmatch '\[trace\]') { Ok 'log-level info: start/end one-liners only' }
else { Bad "log-level info: [$($r.err)]" }
$r = Run-Cli 'debug' (@('--log-level', 'debug') + $base)
if ($r.rc -eq 0 -and $r.err -match '\[debug\] command_line' -and $r.err -match '\[debug\] token/session' -and $r.err -match '\[debug\] sweep:' -and $r.err -match '\[debug\] transfer:' -and $r.err -match '\[debug\] encoding:' -and $r.err -notmatch '\[trace\]') { Ok 'log-level debug: command/session/sweep/transfer/encoding' }
else { Bad "log-level debug: [$($r.err)]" }
$r = Run-Cli 'trace' (@('--log-level', 'trace') + $base)
if ($r.rc -eq 0 -and $r.err -match '\[trace\] stage=connect ms=\d+' -and $r.err -match '\[trace\] stage=done ms=\d+ total=\d+' -and $r.err -match '\[debug\]') { Ok 'log-level trace: [trace] stage format + debug' }
else { Bad "log-level trace: [$($r.err)]" }
$r = Run-Cli 'envtrace' $base @{ 'PSEXEC_RS_TRACE' = '1' }
if ($r.rc -eq 0 -and $r.err -match '\[trace\] stage=connect ms=\d+' -and $r.err -match '\[trace\] stage=done ms=\d+ total=\d+') { Ok 'PSEXEC_RS_TRACE=1 behaves as trace' }
else { Bad "PSEXEC_RS_TRACE=1: [$($r.err)]" }
$r = Run-Cli 'debug-alias' (@('--debug') + $base)
if ($r.rc -eq 0 -and $r.err -match '\[debug\] command_line') { Ok '--debug alias' }
else { Bad "--debug: [$($r.err)]" }

# 2. log file: truncate default, stdout purity, append, max bytes
$lf = Join-Path $dir 'cli.log'
Set-Content -Path $lf -Value 'OLD-CONTENT' -Encoding UTF8
$r = Run-Cli 'file' (@('--log-level', 'info', '--log-file', $lf) + $base)
$content = if (Test-Path $lf) { Get-Content $lf -Encoding UTF8 -Raw } else { '' }
if ($r.rc -eq 0 -and $content -match '\[i\] run start host=127\.0\.0\.1' -and $content -match '\[i\] run end host=' -and $content -notmatch 'OLD-CONTENT' -and $r.err -notmatch '\[i\]' -and $r.out -notmatch '\[i\]' -and $r.out -match 'logtest') {
    Ok 'log-file: file written, truncated per run, stderr/stdout clean'
} else { Bad "log-file: rc=$($r.rc) err=[$($r.err)] out=[$($r.out)] file=[$content]" }
$r = Run-Cli 'file-append' (@('--log-level', 'info', '--log-file', $lf, '--log-append') + $base)
$content2 = Get-Content $lf -Encoding UTF8 -Raw
$starts = ([regex]::Matches($content2, '\[i\] run start host=127\.0\.0\.1')).Count
if ($r.rc -eq 0 -and $starts -eq 2) { Ok "log-append: existing content kept (run starts=$starts)" }
else { Bad "log-append: starts=$starts content=[$content2]" }
$lf2 = Join-Path $dir 'cap.log'
$r = Run-Cli 'cap' (@('--log-level', 'trace', '--log-file', $lf2, '--log-max-bytes', '1024') + $base)
$bytes = if (Test-Path $lf2) { [IO.File]::ReadAllBytes($lf2) } else { @() }
$capText = if ($bytes.Length -gt 0) { [Text.Encoding]::UTF8.GetString($bytes) } else { '' }
$markerPos = $capText.IndexOf('[log truncated]')
if ($r.rc -eq 0 -and $bytes.Length -le 1024 -and $markerPos -ge 0 -and $capText.TrimEnd().EndsWith('[log truncated]')) {
    Ok "log-max-bytes 1024: size=$($bytes.Length) <= 1024, marker last line"
} else { Bad "log-max-bytes: size=$($bytes.Length) rc=$($r.rc) tail=[$($capText.Substring([Math]::Max(0,$capText.Length-80)))]" }

# 3. -p secret never appears
$lf3 = Join-Path $dir 'secret.log'
$r = Run-Cli 'secret' (@('--log-level', 'trace', '--log-file', $lf3, '-u', 'no_such_user_x', '-p', 'SECRET_PW_9481', '\\127.0.0.1', '-t', '15', 'cmd', '/c', 'echo x'))
$secText = if (Test-Path $lf3) { Get-Content $lf3 -Encoding UTF8 -Raw } else { '' }
if ($secText -notmatch 'SECRET_PW_9481' -and $r.err -notmatch 'SECRET_PW_9481' -and $r.out -notmatch 'SECRET_PW_9481') { Ok 'secret: -p value absent from log/stderr/stdout' }
else { Bad 'secret: -p value leaked' }

# 3b. -c hash mismatch after copy removes the remote file and fails with -8.
$copyTool = Join-Path $dir 'copy_tool.exe'
Copy-Item -LiteralPath 'C:\Windows\System32\hostname.exe' -Destination $copyTool -Force
$r = Run-Cli 'copy-hash-mismatch' @('-c', $copyTool, '\\127.0.0.1', '-t', '30', 'cmd', '/c', 'echo x') @{ 'PSEXEC_RS_TEST_COPY_BAD_HASH' = '1' }
if ($r.rc -eq -8 -and $r.err -match 'hash mismatch after copy') { Ok '-c hash mismatch after copy -> -8' }
else { Bad "copy hash mismatch: rc=$($r.rc) err=[$($r.err)]" }

# 3c. sc qc must not expose the -p value in the service configuration.
$qcSvc = 'psexec_rs_qc_' + ([guid]::NewGuid().ToString('N').Substring(0, 8))
$qcSecret = 'SCQC_SECRET_7f3a'
$r = Run-Cli 'scqc' @('--log-level', 'error', '-d', '-r', $qcSvc, '-p', $qcSecret, '\\127.0.0.1', '-t', '30', 'cmd', '/c', 'ping -n 5 127.0.0.1')
$qcText = ''
if ($r.rc -eq 0) { $qcText = (& sc.exe qc $qcSvc 2>&1 | Out-String); & sc.exe delete $qcSvc *> $null }
if ($r.rc -eq 0 -and $qcText -match [regex]::Escape($qcSvc) -and $qcText -notmatch [regex]::Escape($qcSecret)) {
    Ok 'sc qc: service config does not contain -p value'
} else { Bad "sc qc: rc=$($r.rc) qc=[$qcText] err=[$($r.err)]" }
$deadline = (Get-Date).AddSeconds(20)
while ((Get-Date) -lt $deadline -and (Get-Service -Name $qcSvc -ErrorAction SilentlyContinue)) { Start-Sleep -Milliseconds 300 }

# 4. -d info line
$r = Run-Cli 'detach' (@('--log-level', 'info', '-d') + $base)
if ($r.rc -eq 0 -and $r.err -match '\[i\] -d: submitted host=127\.0\.0\.1 service=\S+') { Ok '-d: info line' }
else { Bad "-d info: [$($r.err)]" }

# 5. MCP --log-file -> logFile and error line
$lf4 = Join-Path $dir 'mcp.log'
$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = $Exe
$psi.Arguments = 'mcp --log-level debug --log-file "' + $lf4 + '"'
$psi.UseShellExecute = $false
$psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true
$psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8; $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
$p = [System.Diagnostics.Process]::Start($psi)
$errT = $p.StandardError.ReadToEndAsync()
function Mcp-Send([string]$req, [int]$id) {
    $b = (New-Object System.Text.UTF8Encoding($false)).GetBytes($req + "`n")
    $p.StandardInput.BaseStream.Write($b, 0, $b.Length); $p.StandardInput.BaseStream.Flush()
    $t = $p.StandardOutput.ReadLineAsync(); if ($t.Wait(30000)) { return $t.Result } else { return $null }
}
$null = Mcp-Send ('{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"execute","arguments":{"script":"1+1"}}}') 1
$errReq = '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"execute","arguments":{"script":"let b = ;"}}}'
$rawErr = Mcp-Send $errReq 2
try { $p.StandardInput.Close() } catch {}
try { if (-not $p.HasExited) { $p.Kill() } } catch {}
try { [void]$p.WaitForExit(5000) } catch {}
$mcpLog = if (Test-Path $lf4) { Get-Content $lf4 -Encoding UTF8 -Raw } else { '' }
$bodyOk = $false
if ($null -ne $rawErr) {
    try {
        $j = $rawErr | ConvertFrom-Json
        $body = $j.result.content[0].text | ConvertFrom-Json
        $bodyOk = ($body.logFile -eq $lf4)
    } catch { $bodyOk = $false }
}
if ($bodyOk -and $mcpLog -match '\[!\] exec_err code=syntax') { Ok 'MCP logFile in error body and error-level line in file' }
else { Bad "MCP logFile: bodyOk=$bodyOk mcpLog=[$mcpLog]" }

# 6. MCP info: execute start/end lines; default warn stays silent on success
function Start-McpLog([string]$Lf, [string[]]$Extra = @()) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.Arguments = 'mcp --log-file "' + $Lf + '" ' + ($Extra -join ' ')
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8; $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    return [System.Diagnostics.Process]::Start($psi)
}
function Send-McpProc($Proc, [string]$Req) {
    $b = (New-Object System.Text.UTF8Encoding($false)).GetBytes($Req + "`n")
    $Proc.StandardInput.BaseStream.Write($b, 0, $b.Length); $Proc.StandardInput.BaseStream.Flush()
    $t = $Proc.StandardOutput.ReadLineAsync()
    if ($t.Wait(30000)) { return $t.Result } else { return $null }
}
function Close-McpProc($Proc) {
    try { $Proc.StandardInput.Close() } catch {}
    try { if (-not $Proc.HasExited) { $Proc.Kill() } } catch {}
    try { [void]$Proc.WaitForExit(5000) } catch {}
}
$lf5 = Join-Path $dir 'mcp_info.log'
$p = Start-McpLog $lf5 @('--log-level', 'info')
$null = Send-McpProc $p '{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"execute","arguments":{"script":"1+1"}}}'
Close-McpProc $p
$infoLog = if (Test-Path $lf5) { Get-Content $lf5 -Encoding UTF8 -Raw } else { '' }
if ($infoLog -match '\[i\] exec start' -and $infoLog -match '\[i\] exec end code=ok ms=\d+' -and $infoLog -notmatch '\[debug\]|\[trace\]') {
    Ok 'MCP info: exec start/end lines'
} else { Bad "MCP info exec lines: [$infoLog]" }

$lf6 = Join-Path $dir 'mcp_warn.log'
$p = Start-McpLog $lf6 @()
$null = Send-McpProc $p '{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"execute","arguments":{"script":"1+1"}}}'
Close-McpProc $p
$warnLog = if (Test-Path $lf6) { Get-Content $lf6 -Encoding UTF8 -Raw } else { '' }
if ($null -eq $warnLog) { $warnLog = '' }
if ($warnLog -notmatch '\[i\] exec' -and $warnLog -notmatch '\[debug\]|\[trace\]') {
    Ok 'MCP default warn: no exec info lines'
} else { Bad "MCP default warn: [$warnLog]" }

# 7. MCP info log for a clamped run: raw exit=-10, mapped=-14, clamped=1 + setupMs in result
$lf7 = Join-Path $dir 'mcp_clamp.log'
$p = Start-McpLog $lf7 @('--log-level', 'info')
$scriptText = 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","ping","-n","20","127.0.0.1"],system:true,timeout_sec:60})'
$argsJson = (@{ script = $scriptText; timeout_sec = 5 } | ConvertTo-Json -Compress -Depth 5)
$rawClamp = Send-McpProc $p ('{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"execute","arguments":' + $argsJson + '}}')
Close-McpProc $p
$clampLog = if (Test-Path $lf7) { Get-Content $lf7 -Encoding UTF8 -Raw } else { '' }
if ($null -eq $clampLog) { $clampLog = '' }
$setupOk = $false
if ($null -ne $rawClamp) {
    try {
        $j = $rawClamp | ConvertFrom-Json
        $body = $j.result.content[0].text | ConvertFrom-Json
        $r0 = $body.results[0]
        $setupOk = ($null -ne $r0.setupMs -and $r0.setupMs -ge 0 -and $r0.timeoutEffectiveMs -le (5000 - $r0.setupMs) -and $r0.durationMs -le 7000)
    } catch { $setupOk = $false }
}

if ($clampLog -match '\[i\] run end host=127\.0\.0\.1 exit=-10 mapped=-14 clamped=1 ms=\d+' -and $setupOk) {
    Ok 'MCP run end log: exit=-10 mapped=-14 clamped=1, result setupMs'
} else { Bad "MCP run end log: setupOk=$setupOk log=[$clampLog]" }

# 8. --log-append 20x with max 4096: stays <=4096, marker written only once
$lf20 = Join-Path $dir 'append20.log'
Remove-Item $lf20 -Force -ea 0
$sizes20 = @()
$rc20 = 0
for ($i = 0; $i -lt 20; $i++) {
    $r = Run-Cli "append20-$i" (@('--log-level', 'debug', '--log-file', $lf20, '--log-append', '--log-max-bytes', '4096') + $base)
    if ($r.rc -ne 0) { $rc20 = $r.rc }
    $sizes20 += (Get-Item $lf20).Length
}
$text20 = [Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes($lf20))
$marker20 = ([regex]::Matches($text20, [regex]::Escape('[log truncated]'))).Count
$max20 = ($sizes20 | Measure-Object -Maximum).Maximum
$tailOk20 = $text20.TrimEnd().EndsWith('[log truncated]')
if ($rc20 -eq 0 -and $max20 -le 4096 -and $marker20 -eq 1 -and $tailOk20) {
    Ok "append 20x <=4096: final=$($sizes20[-1]) max=$max20 marker=$marker20"
} else { Bad "append 20x: rc=$rc20 max=$max20 marker=$marker20 tail=$tailOk20 sizes=$($sizes20 -join ',')" }

# 9. Guard exe delete retry: 1 injected failure then real delete succeeds
$lg = Join-Path $dir 'guard-retry.log'
Remove-Item $lg -Force -ea 0
$r = Run-Cli 'guard-retry' (@('--log-level', 'debug', '--log-file', $lg) + $base) @{ 'PSEXEC_RS_TEST_GUARD_DELETE_FAIL' = '1' }
$gt = if (Test-Path $lg) { Get-Content $lg -Encoding UTF8 -Raw } else { '' }
if ($null -eq $gt) { $gt = '' }
$gm = [regex]::Match($gt, '\[debug\] guard: exe delete failed path=(\S+) attempt=1 error=5 retry_ms=100')
$gPath = if ($gm.Success) { $gm.Groups[1].Value } else { '' }
$gGone = ($gPath -ne '' -and -not (Test-Path -LiteralPath $gPath))
if ($r.rc -eq 0 -and $gm.Success -and $gGone -and $gt -notmatch 'guard: exe delete failed path=\S+ attempts=4') {
    Ok 'guard retry: injected failure retried after 100ms and exe deleted'
} else { Bad "guard retry: rc=$($r.rc) match=$($gm.Success) gone=$gGone log=[$gt]" }

# 10. Guard all retries fail: warn only, exit stays 0
$lw = Join-Path $dir 'guard-warn.log'
Remove-Item $lw -Force -ea 0
$r = Run-Cli 'guard-warn' (@('--log-level', 'warn', '--log-file', $lw) + $base) @{ 'PSEXEC_RS_TEST_GUARD_DELETE_FAIL' = '4' }
$wt = if (Test-Path $lw) { Get-Content $lw -Encoding UTF8 -Raw } else { '' }
if ($null -eq $wt) { $wt = '' }
$wm = [regex]::Match($wt, '\[!\] guard: exe delete failed path=(\S+) attempts=4 error=5')
if ($r.rc -eq 0 -and $wm.Success) {
    $wp = $wm.Groups[1].Value
    if (Test-Path -LiteralPath $wp) { Remove-Item -LiteralPath $wp -Force -ea 0 }
    Ok 'guard warn: 4 failures logged at warn, exit stays 0'
} else { Bad "guard warn: rc=$($r.rc) log=[$wt]" }

# 11. StartServiceW failure -> -6 with service/exe context; 1053 hints by exe presence
$hintMissing = [regex]::Unescape('\u8ee2\u9001\u30d5\u30a1\u30a4\u30eb\u304c\u898b\u3064\u304b\u308a\u307e\u305b\u3093\uff08AV \u9694\u96e2\u306e\u53ef\u80fd\u6027\uff09')
$hintStart = [regex]::Unescape('\u8d77\u52d5\u76f4\u5f8c\u306b\u7d42\u4e86\u3057\u307e\u3057\u305f\uff08\u4f9d\u5b58 DLL \u4e0d\u5728\u306a\u3069\u306e\u53ef\u80fd\u6027\uff09')
$r = Run-Cli 'start-fail' (@('--log-level', 'error') + $base) @{ 'PSEXEC_RS_TEST_START_FAIL' = '1060' }
if ($r.rc -eq -6 -and $r.err -match '\[!\] 127\.0\.0\.1: StartServiceW: ' -and $r.err -match '\(service=psexec_rs_[0-9a-f]+ exe=[A-Za-z]:\\[^)]*psexec_rs_[0-9a-f]+\.exe\)' -and -not $r.err.Contains($hintStart) -and -not $r.err.Contains($hintMissing)) {
    Ok 'StartServiceW failure -> exit -6 with host/service/exe format (no hint for 1060)'
} else { Bad "start-fail: rc=$($r.rc) err=[$($r.err)]" }

$r = Run-Cli 'start-1053-exists' (@('--log-level', 'error') + $base) @{ 'PSEXEC_RS_TEST_START_FAIL' = '1053' }
$existsHintLine = $r.err -match ('\[!\] 127\.0\.0\.1: ' + [regex]::Escape($hintStart))
if ($r.rc -eq -6 -and $existsHintLine -and -not $r.err.Contains($hintMissing) -and $r.err -match 'StartServiceW: .*\(service=psexec_rs_[0-9a-f]+ exe=') {
    Ok '1053 hint (exe exists): start-failure hint at error level'
} else { Bad "1053 exists: rc=$($r.rc) err=[$($r.err)]" }

$r = Run-Cli 'start-1053-missing' (@('--log-level', 'error') + $base) @{ 'PSEXEC_RS_TEST_START_FAIL' = '1053'; 'PSEXEC_RS_TEST_AV_REMOVE_EXE' = '1' }
$missingHintLine = $r.err -match ('\[!\] 127\.0\.0\.1: ' + [regex]::Escape($hintMissing))
if ($r.rc -eq -6 -and $missingHintLine -and -not $r.err.Contains($hintStart)) {
    Ok '1053 hint (exe missing): AV isolation hint at error level'
} else { Bad "1053 missing: rc=$($r.rc) err=[$($r.err)]" }

# 12. Hidden console (CREATE_NO_WINDOW) keeps console-dependent commands working.
# The child still has a console (just no window), so title/mode/chcp must not fail.
# With DETACHED_PROCESS (no console) these would break, so this pins the flag choice.
$r = Run-Cli 'console-title' @('--log-level', 'error', '\\127.0.0.1', '-t', '30', 'cmd', '/c', 'title T')
if ($r.rc -eq 0 -and $r.err -notmatch '\[!\]') {
    Ok 'hidden console: cmd /c title T ok (rc=0, no error)'
} else { Bad "console title: rc=$($r.rc) err=[$($r.err)]" }

$r = Run-Cli 'console-mode' @('--log-level', 'error', '\\127.0.0.1', '-t', '30', 'cmd', '/c', 'mode')
if ($r.rc -eq 0 -and $r.out.Trim().Length -gt 0) {
    Ok 'hidden console: cmd /c mode returns output'
} else { Bad "console mode: rc=$($r.rc) out=[$($r.out)]" }

$r = Run-Cli 'console-chcp' @('--log-level', 'error', '\\127.0.0.1', '-t', '30', 'cmd', '/c', 'chcp')
if ($r.rc -eq 0 -and $r.out -match '\d{3,}') {
    Ok 'hidden console: chcp returns a code page'
} else { Bad "console chcp: rc=$($r.rc) out=[$($r.out)]" }

Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue

Write-Host '----'
if ($fail -gt 0) { Write-Host "FAILURES: $fail (pass $pass)" -ForegroundColor Red; exit 1 }
Write-Host "ALL OK (pass $pass)" -ForegroundColor Green
exit 0
