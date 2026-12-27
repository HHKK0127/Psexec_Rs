#Requires -Version 5.1
<#
.SYNOPSIS
    MCP server (psexec_rs mcp) JSON-RPC over stdio checks. No MCP client needed.

.DESCRIPTION
    Drives the server as a child process (System.Diagnostics.Process) with
    redirected stdin/stdout/stderr, sends newline-delimited JSON-RPC requests
    one round-trip at a time, and validates every stdout line as JSON.

    Reads are bounded by ReadLineAsync() + Wait(ms), so a hung server cannot
    block the script. A non-JSON stdout line fails as "stdout pollution".

.PARAMETER Exe
    Path to psexec_rs.exe. Defaults to ..\target\release\psexec_rs.exe.

.PARAMETER NoExec
    Protocol-only run: skips the SMB-executing psexec_run case (for CI).
    initialize / tools/list / unknown method / broken JSON / disallowed host
    are still checked (none of them touch SMB).

.NOTES
    The psexec_run case needs an elevated console. Windows processes started
    from WSL or Git Bash are NOT elevated, so run this from an elevated
    PowerShell (or pass -NoExec). When not elevated the case is skipped, not
    failed.
#>
param(
    [string]$Exe = "$PSScriptRoot\..\target\release\psexec_rs.exe",
    [switch]$NoExec
)

$ErrorActionPreference = 'Stop'
$fail = 0
$pass = 0
function Ok($m)   { Write-Host "ok   - $m" -ForegroundColor Green;  $script:pass++ }
function Bad($m)  { Write-Host "FAIL - $m" -ForegroundColor Red;    $script:fail++ }
function Skip($m) { Write-Host "skip - $m" -ForegroundColor Yellow }

if (-not (Test-Path $Exe)) {
    Write-Host "psexec_rs not found: $Exe" -ForegroundColor Red
    exit 2
}
$Exe = (Resolve-Path $Exe).Path
$script:TmpDir = Join-Path $env:TEMP ("psexec_rs_mcp_" + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force -Path $script:TmpDir | Out-Null

$isAdmin = ([Security.Principal.WindowsPrincipal] `
    [Security.Principal.WindowsIdentity]::GetCurrent()
).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)

$script:Proc = $null

function Start-Mcp {
    param([string[]]$ExtraArgs = @())
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $argList = @('mcp') + $ExtraArgs
    $psi.Arguments = ($argList | ForEach-Object { '"' + $_ + '"' }) -join ' '
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    $p = New-Object System.Diagnostics.Process
    $p.StartInfo = $psi
    [void]$p.Start()
    return $p
}

function Stop-Mcp {
    param($p)
    if ($null -eq $p) { return }
    try { $p.StandardInput.Close() } catch {}
    try { if (-not $p.HasExited) { $p.Kill() } } catch {}
    try { [void]$p.WaitForExit(5000) } catch {}
    try { $p.Dispose() } catch {}
}

# Send one request and read exactly one response line, bounded by $Timeout ms.
# Every stdout line goes through ConvertFrom-Json: a non-JSON line is pollution.
# Write raw UTF-8 bytes without a BOM: PowerShell 5.1's Process.StandardInput
# has no StandardInputEncoding, and the default Console.InputEncoding can emit
# a BOM on the first write (which broke CI).
$script:Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
function Send-Line {
    param($P, [string]$Line)
    $b = $script:Utf8NoBom.GetBytes($Line + "`n")
    $P.StandardInput.BaseStream.Write($b, 0, $b.Length)
    $P.StandardInput.BaseStream.Flush()
}
function Exchange {
    param([string]$Label, [string]$Line, $ExpectId, [int]$Timeout = 3000)
    Send-Line $script:Proc $Line
    $t = $script:Proc.StandardOutput.ReadLineAsync()
    if (-not $t.Wait($Timeout)) { Bad "$Label : no response within ${Timeout}ms"; return $null }
    $raw = $t.Result
    if ($null -eq $raw) { Bad "$Label : stdout closed (EOF)"; return $null }
    try { $o = $raw | ConvertFrom-Json } catch { Bad "$Label : stdout pollution (not JSON): $raw"; return $null }
    if ($o.jsonrpc -ne '2.0') { Bad "$Label : jsonrpc != 2.0" }
    if ($o.id -ne $ExpectId) { Bad "$Label : id mismatch (expect $ExpectId, got $($o.id))" }
    return $o
}

Write-Host "=== MCP protocol ===" -ForegroundColor Cyan
$script:Proc = Start-Mcp

# initialize
$init = Exchange 'initialize' `
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}' 1
if ($init -and $init.result.protocolVersion -eq '2024-11-05') { Ok 'initialize protocolVersion' }
else { Bad 'initialize protocolVersion' }

# notification: must stay silent. The next read (tools/list) must be id=2;
# a stray reply to the notification would surface as an id mismatch here.
Send-Line $script:Proc '{"jsonrpc":"2.0","method":"notifications/initialized"}'

$tl = Exchange 'tools/list' '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' 2
$names = @($tl.result.tools | ForEach-Object { $_.name })
if ($tl -and $names.Count -eq 3 -and $names -contains 'psexec_run' -and $names -contains 'psexec_list_hosts' -and $names -contains 'execute') {
    Ok "tools/list = $($names -join ', ')"
} else { Bad "tools/list names: $($names -join ', ')" }
if ($tl -and $tl.id -eq 2) { Ok 'notification is silent' }

# unknown tool -> isError (protocol-level; does not spawn anything)
$ut = Exchange 'unknown-tool' `
    '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"nope","arguments":{}}}' 4
if ($ut -and $ut.result.isError -eq $true) { Ok 'unknown tool isError' } else { Bad 'unknown tool isError' }

# unknown method -> -32601
$bm = Exchange 'bogus-method' '{"jsonrpc":"2.0","id":5,"method":"bogus"}' 5
if ($bm -and $bm.error.code -eq -32601) { Ok 'unknown method -32601' } else { Bad 'unknown method -32601' }

# broken JSON -> -32700 with id null
$bj = Exchange 'broken-json' '{bad' $null
if ($bj -and $bj.error.code -eq -32700 -and $null -eq $bj.id) { Ok 'parse error -32700' }
else { Bad 'parse error -32700' }

# psexec_run against 127.0.0.1 only (never '*' - that would hit the whole domain)
if ($NoExec) {
    Skip 'psexec_run exit_code=0 (-NoExec)'
} elseif (-not $isAdmin) {
    Skip 'psexec_run exit_code=0 (not elevated)'
} else {
    $run = Exchange 'psexec_run' `
        '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"psexec_run","arguments":{"host":"127.0.0.1","command":"cmd","args":["/c","whoami"]}}}' 3 60000
    if ($run -and $run.result.content[0].text -match 'exit_code=0') { Ok 'psexec_run exit_code=0' }
    else { Bad 'psexec_run exit_code=0' }
    $runList = Exchange 'psexec_run_list' `
        '{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"psexec_run","arguments":{"host":"127.0.0.1,127.0.0.1","command":"cmd","args":["/c","echo","list"]}}}' 13 90000
    $listText = if ($runList) { [string]$runList.result.content[0].text } else { '' }
    $hostCount = ([regex]::Matches($listText, '(?m)^=== 127\.0\.0\.1 ===\s*$')).Count
    if ($runList -and $runList.result.isError -ne $true -and $listText -match 'exit_code=0' -and $hostCount -eq 2) {
        Ok 'psexec_run comma-separated host list'
    } else {
        Bad "psexec_run host list: hosts=$hostCount text=[$listText]"
    }
}

# Non-elevated: psexec_run must be rejected before spawning a child.
# NOTE: match ASCII parts of the message. Windows PowerShell 5.1 reads a
# BOM-less .ps1 as ANSI, so a Japanese literal here would be mojibake.
if (-not $isAdmin) {
    $elev = Exchange 'elevation-guard' `
        '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"psexec_run","arguments":{"host":"127.0.0.1","command":"cmd"}}}' 6 10000
    if ($elev -and $elev.result.isError -eq $true -and $elev.result.content[0].text -match 'ADMIN\$' -and $elev.result.content[0].text -match 'SCM') {
        Ok 'non-elevated psexec_run message'
    } else {
        Bad 'non-elevated psexec_run message'
    }
} else {
    Skip 'non-elevated psexec_run message (elevated)'
}

# execute: psexec.hosts (enumeration only; no SMB execution).
# DC unreachable -> code=win32 (1355). Non-domain host (CI runner) -> code=args.
# Both, and success, are valid outcomes.
if (-not $isAdmin) {
    Skip 'execute psexec.hosts (not elevated)'
} else {
    $hjs = 'try { const h = psexec.hosts(); ({ok:true, bad:h.hosts.filter(x => x.indexOf("\\") === 0).length, total:h.total, n:h.hosts.length}); } catch (e) { ({ok:false, code:e.code, win32:e.win32}); }'
    $hargs = @{ script = $hjs } | ConvertTo-Json -Compress -Depth 6
    $hr = Exchange 'execute-hosts' ('{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"execute","arguments":' + $hargs + '}}') 7 90000
    if ($null -ne $hr) {
        if ($hr.result.isError -eq $true) {
            Bad "psexec.hosts isError: $($hr.result.content[0].text)"
        } else {
            $r = ($hr.result.content[0].text | ConvertFrom-Json).return
            if ($r.ok -eq $true) {
                if ($r.bad -eq 0 -and $r.total -ge $r.n) { Ok "psexec.hosts ok ($($r.n)/$($r.total))" }
                else { Bad "psexec.hosts bad result: $($hr.result.content[0].text)" }
            } elseif ($r.code -in @('win32', 'timeout', 'args')) {
                Ok "psexec.hosts threw code=$($r.code) win32=$($r.win32)"
            } else {
                Bad "psexec.hosts unexpected: $($hr.result.content[0].text)"
            }
            if ($hr.result.content[0].text -notmatch ('"enum' + '_error"')) { Ok 'psexec.hosts keys camelCase' } else { Bad 'psexec.hosts snake_case key' }
        }
    }
}
Stop-Mcp $script:Proc

# execute limits: a server with small limits. Every case must keep the process alive.
Write-Host "=== MCP execute limits ===" -ForegroundColor Cyan
$script:Proc = Start-Mcp -ExtraArgs @(
    '--mcp-js-time-limit', '500', '--mcp-mem-limit', '8388608', '--mcp-stack-size', '262144',
    '--mcp-max-code', '4096', '--mcp-max-body', '64', '--mcp-max-logs', '5', '--mcp-max-log-bytes', '100'
)
function Exec-Call([string]$label, [string]$script, [int]$id) {
    $a = @{ script = $script } | ConvertTo-Json -Compress -Depth 6
    Exchange $label ('{"jsonrpc":"2.0","id":' + $id + ',"method":"tools/call","params":{"name":"execute","arguments":' + $a + '}}') $id 30000
}
function Exec-ErrCode([string]$label, [string]$script, [int]$id) {
    $r = Exec-Call $label $script $id
    if ($null -eq $r -or $r.result.isError -ne $true) { return $null }
    return ($r.result.content[0].text | ConvertFrom-Json).code
}
$c = Exec-ErrCode 'limit-timeout' 'while(true){}' 20
if ($c -eq 'timeout') { Ok 'execute timeout -> code=timeout' } else { Bad "execute timeout -> code=$c" }
$c = Exec-ErrCode 'limit-stack' 'function f(){f()} f()' 21
if ($c -eq 'stack') { Ok 'execute stack -> code=stack' } else { Bad "execute stack -> code=$c" }
$c = Exec-ErrCode 'limit-oom' 'let a=[]; while(true) a.push(new Array(100000))' 22
if ($c -eq 'oom') { Ok 'execute oom -> code=oom' } else { Bad "execute oom -> code=$c" }
$big = ('1+' * 5000) + '1'
$c = Exec-ErrCode 'limit-too-large' $big 23
if ($c -eq 'too_large') { Ok 'execute too_large -> code=too_large' } else { Bad "execute too_large -> code=$c" }
# logs truncation
$r = Exec-Call 'limit-logs' 'for(let i=0;i<20;i++) console.log("x"+i); 1' 24
if ($null -ne $r -and $r.result.isError -ne $true) {
    $b = $r.result.content[0].text | ConvertFrom-Json
    if ($b.logsTruncated -eq $true -and $b.logsDropped -gt 0 -and $b.logs.Count -le 5) {
        Ok "execute logsTruncated (kept=$($b.logs.Count) dropped=$($b.logsDropped))"
    } else { Bad "execute logs: truncated=$($b.logsTruncated) dropped=$($b.logsDropped)" }
} else { Bad 'execute logs: unexpected response' }
# result truncation
$r = Exec-Call 'limit-result' '"a".repeat(1000)' 25
if ($null -ne $r -and $r.result.isError -ne $true) {
    $b = $r.result.content[0].text | ConvertFrom-Json
    if ($b.resultTruncated -eq $true) { Ok 'execute resultTruncated' }
    else { Bad "execute resultTruncated=$($b.resultTruncated)" }
} else { Bad 'execute result: unexpected response' }
# after all the errors, a normal script still works and the process is alive
$r = Exec-Call 'limit-recover' '1 + 1' 26
if ($null -ne $r -and $r.result.isError -ne $true -and (($r.result.content[0].text | ConvertFrom-Json).return -eq 2)) {
    Ok 'execute recovers after errors'
} else { Bad 'execute recovers after errors' }
if (-not $script:Proc.HasExited) { Ok 'execute limits: process alive' } else { Bad 'execute limits: process died' }
Stop-Mcp $script:Proc

# Deadline clamp: a run whose timeout_sec is cut by the script deadline must report
# exit_code = -14 (not the child's own -10) and timeoutClamped = true.
if ($NoExec -or -not $isAdmin) {
    Skip 'execute clamp -> exit_code=-14 (needs SMB)'
} else {
    $script:Proc = Start-Mcp -ExtraArgs @('--mcp-time-limit', '4000')
    $cjs = 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","ping","-n","20","127.0.0.1"],system:true,timeout_sec:60})'
    $r = Exec-Call 'clamp' $cjs 30
    if ($null -ne $r -and $r.result.isError -ne $true) {
        $b = $r.result.content[0].text | ConvertFrom-Json
        $x = $b.results[0]
        if ($x.exitCode -eq -14 -and $x.timeoutClamped -eq $true) {
            Ok "execute clamp -> exit_code=-14 clamped=true (eff=$($x.timeoutEffectiveMs)ms)"
        } else {
            Bad "execute clamp: exit=$($x.exitCode) clamped=$($x.timeoutClamped)"
        }
    } else { Bad 'execute clamp: unexpected response' }
    Stop-Mcp $script:Proc
}

# ============================================================================
# execute acceptance suite (v0.4.0-7): A normal, B error shaping, C limits.
# ASCII only (PowerShell 5.1 reads a BOM-less .ps1 as ANSI).
# ============================================================================
function Exec-Body([int]$id, [string]$script, [int]$timeoutMs = 90000, [int]$execTimeoutSec = 0, [bool]$ansi = $false) {
    $args2 = @{ script = $script }
    if ($execTimeoutSec -gt 0) { $args2.timeout_sec = $execTimeoutSec }
    if ($ansi) { $args2.ansi = $true }
    $a = $args2 | ConvertTo-Json -Compress -Depth 6
    $r = Exchange ("exec-" + $id) ('{"jsonrpc":"2.0","id":' + $id + ',"method":"tools/call","params":{"name":"execute","arguments":' + $a + '}}') $id $timeoutMs
    if ($null -eq $r) { return $null }
    $text = $r.result.content[0].text
    try { $body = $text | ConvertFrom-Json } catch { Bad "exec-$id body is not JSON: $text"; return $null }
    return @{ isError = ($r.result.isError -eq $true); body = $body; text = $text }
}
function Exec-Alive($label) {
    if ($null -ne $script:Proc -and -not $script:Proc.HasExited) { Ok "$label : process alive" }
    else { Bad "$label : process died" }
}
function Check-HostPaths($label, $text) {
    if ($text -match 'C:\\' -or $text -match '/build') { Bad "$label : host path leaked" }
    else { Ok "$label : no host path" }
}

Write-Host "=== MCP execute acceptance A (normal) ===" -ForegroundColor Cyan
$script:Proc = Start-Mcp
# A1: 1+1
$b = Exec-Body 100 '1+1'
if ($null -ne $b -and $b.isError -ne $true -and $b.body.return -eq 2) { Ok 'A1 1+1 -> return 2' } else { Bad 'A1 1+1' }
Exec-Alive 'A1'
# A1b: default JS budget is 30s, so an infinite loop must not wait for the 6-minute total.
$sw = [Diagnostics.Stopwatch]::StartNew()
$b = Exec-Body 131 'while(true){}' 45000
$sw.Stop()
$sec = [math]::Round($sw.Elapsed.TotalSeconds, 1)
if ($null -ne $b -and $b.isError -eq $true -and $b.body.code -eq 'timeout' -and $sec -lt 35) {
    Ok "A1b default while(true) -> timeout in ${sec}s"
} else { Bad "A1b default while(true): $sec s, $($b.text)" }
Exec-Alive 'A1b'
if ($NoExec -or -not $isAdmin) {
    Skip 'A2..A7 SMB cases (-NoExec or not elevated)'
} else {
    # A2: echo hi
    $b = Exec-Body 101 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","echo hi"]})'
    $r0 = $b.body.results[0]
    if ($null -ne $b -and $r0.exitCode -eq 0 -and $r0.stdout -match 'hi') { Ok 'A2 run echo hi -> exitCode 0' } else { Bad "A2 run echo hi: $($b.text)" }
    Exec-Alive 'A2'
    # A2b: default run (no timeout_sec) must not be clamped by the default script limit.
    $b = Exec-Body 130 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","echo def"]})'
    $r0 = $b.body.results[0]
    if ($null -ne $b -and $b.isError -ne $true -and $r0.timeoutClamped -eq $false -and $r0.timeoutEffectiveMs -eq 300000) {
        Ok "A2b default run not clamped (eff=$($r0.timeoutEffectiveMs)ms)"
    } else { Bad "A2b default run: $($b.text)" }
    Exec-Alive 'A2b'
    # A2c: a slow host call is NOT cut by the JS budget (1s) when the total allows it.
    Stop-Mcp $script:Proc
    $script:Proc = Start-Mcp -ExtraArgs @('--mcp-js-time-limit', '1000', '--mcp-time-limit', '100000')
    $b = Exec-Body 132 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","ping","-n","4","127.0.0.1"],timeout_sec:90})'
    $r0 = $b.body.results[0]
    if ($null -ne $b -and $b.isError -ne $true -and $r0.exitCode -eq 0 -and $r0.timeoutClamped -eq $false -and $r0.timeoutEffectiveMs -eq 90000) {
        Ok 'A2c slow host call not clamped by the 1s JS budget'
    } else { Bad "A2c JS budget leaked into host call: $($b.text)" }
    Exec-Alive 'A2c'
    Stop-Mcp $script:Proc
    $script:Proc = Start-Mcp
    # A2d: response budget replaces huge stdout in results[] but keeps the JSON valid.
    Stop-Mcp $script:Proc
    $script:Proc = Start-Mcp -ExtraArgs @('--mcp-max-response', '65536')
    $b = Exec-Body 133 'psexec.runAll(["127.0.0.1","127.0.0.1","127.0.0.1"], {command:"cmd",args:["/c","for /l %i in (1,1,3000) do @echo 0123456789"],parallel:3}).length'
    if ($null -ne $b -and $b.isError -ne $true -and $b.body.return -eq 3) {
        $tr = @($b.body.results | Where-Object { $_.stdoutTruncated -eq $true })
        if ($tr.Count -ge 1 -and $tr[0].stdout -eq '[... truncated: response budget]') {
            Ok "A2d response budget (truncated=$($tr.Count)/3, len=$($b.text.Length))"
        } else { Bad "A2d response budget flags: $($b.text)" }
    } else { Bad "A2d response cap: $($b.text)" }
    Exec-Alive 'A2d'
    # A2e: response budget with raw counts the base64-expanded length (runAll parallel 2).
    $b = Exec-Body 134 'psexec.runAll(["127.0.0.1","127.0.0.1"], {command:"cmd",args:["/c","for /l %i in (1,1,3000) do @echo 0123456789"],parallel:2,encoding:"raw"}).length'
    if ($null -ne $b -and $b.isError -ne $true -and $b.body.return -eq 2 -and $b.body.results.Count -eq 2) {
        $rs = $b.body.results
        $allNull = (@($rs | Where-Object { $null -ne $_.stdout -or $null -ne $_.stderr }).Count -eq 0)
        $tr = @($rs | Where-Object { $_.stdoutTruncated -eq $true })
        $mk = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes('[... truncated: response budget]'))
        $flagOk = $true
        foreach ($x in $rs) {
            if ($x.stdoutBase64 -eq $mk) {
                if ($x.stdoutTruncated -ne $true -or $x.stderrTruncated -ne $true) { $flagOk = $false }
            } else {
                if ($x.stdoutTruncated -ne $false -or $x.stderrTruncated -ne $false) { $flagOk = $false }
            }
        }
        if ($allNull -and $flagOk -and $tr.Count -ge 1 -and $tr[0].stdoutBase64 -eq $mk -and $b.text.Length -lt 75000) {
            Ok "A2e raw response budget (truncated=$($tr.Count)/2, flags=ok, len=$($b.text.Length))"
        } else { Bad "A2e raw response budget: tr=$($tr.Count) allNull=$allNull flags=$flagOk len=$($b.text.Length)" }
    } else { Bad "A2e raw response cap: $($b.text)" }
    Exec-Alive 'A2e'
    Stop-Mcp $script:Proc
    $script:Proc = Start-Mcp
    # A3: exit 3
    $b = Exec-Body 102 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","exit 3"]})'
    $r0 = $b.body.results[0]
    if ($null -ne $b -and $r0.exitCode -eq 3) { Ok 'A3 run exit 3 -> exitCode 3' } else { Bad "A3 run exit 3: $($b.text)" }
    # A4: stdout vs stderr separation
    $b = Exec-Body 103 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","echo o & echo e 1>&2"]})'
    $r0 = $b.body.results[0]
    if ($null -ne $b -and $r0.stdout -match 'o' -and $r0.stdout -notmatch 'e' -and $r0.stderr -match 'e' -and $r0.stderr -notmatch 'o') {
        Ok 'A4 stdout/stderr separated'
    } else { Bad "A4 stdout/stderr: $($b.text)" }
    # A5: runAll 2 hosts parallel 2 -> input order, both ok
    $b = Exec-Body 104 'psexec.runAll(["127.0.0.1","127.0.0.1"], {command:"cmd",args:["/c","echo A"],parallel:2})'
    $rs = $b.body.results
    if ($null -ne $b -and $rs.Count -eq 2 -and $rs[0].ok -eq $true -and $rs[1].ok -eq $true -and $rs[0].host -eq '127.0.0.1' -and $rs[1].host -eq '127.0.0.1') {
        Ok 'A5 runatll 2 hosts in order'
    } else { Bad "A5 runatll: $($b.text)" }
    # A7: same host twice in one script (sweep once regression)
    $b = Exec-Body 105 'const a=psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","echo one"]}); const b=psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","echo two"]}); ({a:a.ok,b:b.ok})'
    if ($null -ne $b -and $b.body.return.a -eq $true -and $b.body.return.b -eq $true) { Ok 'A7 same host twice ok' } else { Bad "A7 same host twice: $($b.text)" }
    Exec-Alive 'A7'
    # Encoding tests (v0.4.2): A11 cp932, A12 utf8, A13 raw, A14 auto, A16 runAll.
    $encDir = Join-Path $env:WINDIR 'Temp'
    $encTag = [guid]::NewGuid().ToString('N').Substring(0, 8)
    $fCp = Join-Path $encDir ("psexec_rs_enc_cp932_$encTag.txt")
    $fUt = Join-Path $encDir ("psexec_rs_enc_utf8_$encTag.txt")
    $jpBytesCp = [byte[]](0x83,0x65,0x83,0x58,0x83,0x67,0x0d,0x0a)
    $jpBytesUt = [byte[]](0xE3,0x83,0x86,0xE3,0x82,0xB9,0xE3,0x83,0x88,0x0d,0x0a)
    [IO.File]::WriteAllBytes($fCp, $jpBytesCp)
    [IO.File]::WriteAllBytes($fUt, $jpBytesUt)
    $jp = [string]::Concat([char]0x30C6, [char]0x30B9, [char]0x30C8)
    $expJp = $jp + "`r`n"
    $fCpJs = ($fCp | ConvertTo-Json -Compress)
    $fUtJs = ($fUt | ConvertTo-Json -Compress)
    $b = Exec-Body 140 ('psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","type",' + $fCpJs + '],encoding:"cp932"})')
    $r0 = $b.body.results[0]
    if ($null -ne $b -and $r0.stdout -eq $expJp -and $b.text.IndexOf([char]0xFFFD) -lt 0) { Ok 'A11 encoding cp932 decodes' } else { Bad "A11 encoding cp932: $($b.text)" }
    $b = Exec-Body 141 ('psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","type",' + $fUtJs + '],encoding:"utf8"})')
    $r0 = $b.body.results[0]
    if ($null -ne $b -and $r0.stdout -eq $expJp) { Ok 'A12 encoding utf8 decodes' } else { Bad "A12 encoding utf8: $($b.text)" }
    $b = Exec-Body 142 ('psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","type",' + $fCpJs + '],encoding:"raw"})')
    $r0 = $b.body.results[0]
    $expB64 = [Convert]::ToBase64String($jpBytesCp)
    if ($null -ne $b -and $null -eq $r0.stdout -and $null -eq $r0.stderr -and $r0.stdoutBase64 -eq $expB64 -and $r0.stderrBase64 -eq '' -and $b.text -notmatch 'encodingRecovered') {
        Ok 'A13 encoding raw -> stdout null + base64 roundtrip'
    } else { Bad "A13 encoding raw: $($b.text)" }
    $b = Exec-Body 143 ('psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","type",' + $fCpJs + ']})')
    $r0 = $b.body.results[0]
    if ($null -ne $b -and $r0.stdout -eq $expJp -and $b.text.IndexOf([char]0xFFFD) -lt 0) { Ok 'A14 encoding auto unchanged' } else { Bad "A14 encoding auto: $($b.text)" }
    $b = Exec-Body 144 ('psexec.runAll(["127.0.0.1","127.0.0.1"], {command:"cmd",args:["/c","type",' + $fCpJs + '],parallel:2,encoding:"cp932"})')
    $rs = $b.body.results
    if ($null -ne $b -and $rs.Count -eq 2 -and $rs[0].stdout -eq $expJp -and $rs[1].stdout -eq $expJp) { Ok 'A16 runatll encoding cp932' } else { Bad "A16 runatll encoding: $($b.text)" }
    Remove-Item $fCp,$fUt -Force -ea 0
    # A17/A18: raw + execute timeout / oom keeps partial results[] (stdoutBase64).
    Stop-Mcp $script:Proc
    $script:Proc = Start-Mcp -ExtraArgs @('--mcp-js-time-limit', '500', '--mcp-mem-limit', '8388608')
    $b = Exec-Body 147 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","echo RAW-TIMEOUT"],encoding:"raw"}); while(true){}' 90000
    if ($null -ne $b -and $b.isError -eq $true -and $b.body.code -eq 'timeout' -and $b.body.results.Count -eq 1) {
        $r0 = $b.body.results[0]
        $dec = '<bad>'
        try { $dec = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($r0.stdoutBase64)) } catch { $dec = '<bad>' }
        if ($null -eq $r0.stdout -and $dec -eq "RAW-TIMEOUT`r`n") { Ok 'A17 raw + timeout keeps partial stdoutBase64' }
        else { Bad "A17 raw + timeout: dec=[$dec] stdout=$($r0.stdout)" }
    } else { Bad "A17 raw + timeout: $($b.text)" }
    $b = Exec-Body 148 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","echo RAW-OOM"],encoding:"raw"}); let a=[]; while(true) a.push(new Array(100000))' 90000
    if ($null -ne $b -and $b.isError -eq $true -and $b.body.code -eq 'oom' -and $b.body.results.Count -eq 1) {
        $r0 = $b.body.results[0]
        $dec = '<bad>'
        try { $dec = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($r0.stdoutBase64)) } catch { $dec = '<bad>' }
        if ($null -eq $r0.stdout -and $dec -eq "RAW-OOM`r`n") { Ok 'A18 raw + oom keeps partial stdoutBase64' }
        else { Bad "A18 raw + oom: dec=[$dec] stdout=$($r0.stdout)" }
    } else { Bad "A18 raw + oom: $($b.text)" }
    # A19: raw + child timeout (-10) keeps partial bytes in stdoutBase64.
    # timeout_sec:5 gives slow service/AV startup time to emit the first line.
    $b = Exec-Body 149 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","echo PART & ping -n 30 127.0.0.1"],encoding:"raw",timeout_sec:5})' 90000
    if ($null -ne $b -and $b.isError -ne $true -and $b.body.results.Count -eq 1) {
        $r0 = $b.body.results[0]
        $dec = '<bad>'
        try { $dec = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($r0.stdoutBase64)) } catch { $dec = '<bad>' }
        if ($r0.exitCode -eq -10 -and $null -eq $r0.stdout -and $dec -match 'PART') { Ok "A19 raw + child timeout keeps partial bytes (exit=$($r0.exitCode))" }
        else { Bad "A19 raw + child timeout: exit=$($r0.exitCode) dec=[$dec] stdout=$($r0.stdout)" }
    } else { Bad "A19 raw + child timeout: $($b.text)" }
    # A21: raw + maxBody rounds to a multiple of 4 and remains decodable.
    Stop-Mcp $script:Proc
    $script:Proc = Start-Mcp -ExtraArgs @('--mcp-max-body', '64')
    $b = Exec-Body 150 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","for /l %i in (1,1,300) do @echo 0123456789"],encoding:"raw"}).stdoutBase64' 90000
    if ($null -ne $b -and $b.isError -ne $true -and $b.body.resultTruncated -eq $true) {
        $s = [string]$b.body.return
        $decLen = -1
        try { $decLen = [Convert]::FromBase64String($s).Length } catch { $decLen = -1 }
        if ($s.Length -eq 64 -and $s.Length % 4 -eq 0 -and $decLen -eq 48) { Ok "A21 raw maxBody rounded (len=$($s.Length) decoded=$decLen)" }
        else { Bad "A21 raw maxBody: len=$($s.Length) decoded=$decLen return=[$s]" }
    } else { Bad "A21 raw maxBody: $($b.text)" }
    # A22: raw object return + maxBody 64 -> payload aligned from its start and decodable.
    $b = Exec-Body 152 '({stdoutBase64: psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","for /l %i in (1,1,300) do @echo 0123456789"],encoding:"raw"}).stdoutBase64})' 90000
    if ($null -ne $b -and $b.isError -ne $true -and $b.body.resultTruncated -eq $true) {
        $s = [string]$b.body.return
        $m = [regex]::Match($s, '"stdoutBase64":"([A-Za-z0-9+/=]*)')
        $payload = if ($m.Success) { $m.Groups[1].Value } else { '' }
        $decLen = -1
        try { $decLen = [Convert]::FromBase64String($payload).Length } catch { $decLen = -1 }
        if ($payload.Length -gt 0 -and $payload.Length % 4 -eq 0 -and $decLen -eq ($payload.Length / 4 * 3)) {
            Ok "A22 raw object maxBody payload aligned (payload=$($payload.Length) decoded=$decLen)"
        } else { Bad "A22 raw object maxBody: payload=$($payload.Length) decoded=$decLen return=[$s]" }
    } else { Bad "A22 raw object maxBody: $($b.text)" }
    # A23: trace shows sweep overlaps copy and svc-create; orphans-join is before svc-start (2 runs).
    $traceOk = 0
    for ($i = 1; $i -le 2; $i++) {
        $to = Join-Path $script:TmpDir ("trace_" + $i + ".out")
        $te = Join-Path $script:TmpDir ("trace_" + $i + ".err")
        $env:PSEXEC_RS_TRACE = '1'
        $p = Start-Process -FilePath $Exe -ArgumentList @('\\127.0.0.1','-t','30','cmd','/c','echo trace') -NoNewWindow -Wait -PassThru -RedirectStandardOutput $to -RedirectStandardError $te
        $env:PSEXEC_RS_TRACE = $null
        $tl = @(Get-Content $te -Encoding UTF8 -ea 0 | Where-Object { $_ -match '^\[trace\] stage=' })
        $st = @($tl | ForEach-Object { if ($_ -match 'stage=([a-z0-9-]+)') { $Matches[1] } })
        $iStart = [Array]::IndexOf($st, 'orphans-start')
        $iCopy = [Array]::IndexOf($st, 'copy')
        $iSvc = [Array]::IndexOf($st, 'svc-create')
        $iJoin = [Array]::IndexOf($st, 'orphans-join')
        $iStartSvc = [Array]::IndexOf($st, 'svc-start')
        $jl = @($tl | Where-Object { $_ -match 'stage=orphans-join' })
        $swMs = 0
        if ($jl.Count -ge 1 -and $jl[0] -match 'sweep_ms=(\d+)') { $swMs = [int]$Matches[1] }
        if ($p.ExitCode -eq 0 -and $iStart -ge 0 -and $iCopy -gt $iStart -and $iSvc -gt $iCopy -and $iJoin -gt $iSvc -and $iStartSvc -gt $iJoin -and $swMs -ge 0) { $traceOk++ }
        Remove-Item $to,$te -Force -ea 0
    }
    if ($traceOk -eq 2) { Ok 'A23 sweep overlaps copy/svc-create, join before svc-start (2 runs)' } else { Bad "A23 trace overlap: $traceOk/2" }
    # A24: default and -e child env use the caller profile (not SYSTEM profile); -s uses systemprofile.
    function Run-Env([string]$tag, [string[]]$extra) {
        $o = Join-Path $script:TmpDir "env_$tag.out"; $e = Join-Path $script:TmpDir "env_$tag.err"
        Remove-Item $o,$e -Force -ea 0
        $a = @('\\127.0.0.1') + $extra + @('-t','60','cmd','/c','echo %USERPROFILE% ^| %LOCALAPPDATA%')
        $pr = Start-Process -FilePath $Exe -ArgumentList $a -NoNewWindow -Wait -PassThru -RedirectStandardOutput $o -RedirectStandardError $e
        $text = (Get-Content $o -Encoding UTF8 -ea 0 | Out-String)
        $rc = $pr.ExitCode
        Remove-Item $o,$e -Force -ea 0
        return @{ rc = $rc; text = $text }
    }
    $d = Run-Env 'def' @()
    $n = Run-Env 'np' @('-e')
    $s = Run-Env 'sys' @('-s')
    # 既定/-e は「呼び出し元のプロファイル」を使う。呼び出し元が SYSTEM（テストを
    # スケジュールタスク等から回した場合）なら期待値も systemprofile になる。
    $callerIsSystem = ((whoami) -match '(?i)nt authority\\system')
    if ($callerIsSystem) {
        $userOk = ($d.rc -eq 0 -and $d.text -match 'systemprofile')
        $npOk = ($n.rc -eq 0 -and $n.text -match 'systemprofile')
    } else {
        $userOk = ($d.rc -eq 0 -and $d.text -match [regex]::Escape($env:USERPROFILE) -and $d.text -notmatch 'systemprofile')
        $npOk = ($n.rc -eq 0 -and $n.text -match [regex]::Escape($env:USERPROFILE) -and $n.text -notmatch 'systemprofile')
    }
    $sysOk = ($s.rc -eq 0 -and $s.text -match 'systemprofile')
    $ctx = if ($callerIsSystem) { 'SYSTEM' } else { 'user' }
    if ($userOk -and $npOk -and $sysOk) { Ok "A24 default/-e env use caller profile ($ctx), -s systemprofile" }
    else { Bad "A24 env ($ctx): def=[$($d.text.Trim())] -e=[$($n.text.Trim())] -s=[$($s.text.Trim())]" }
}
# A6: disallowed host mixed into runAll (separate server with --allow-host 127.0.0.1)
Stop-Mcp $script:Proc
$script:Proc = Start-Mcp -ExtraArgs @('--allow-host', '127.0.0.1')
if ($NoExec -or -not $isAdmin) {
    Skip 'A6 runAll with disallowed host (-NoExec or not elevated)'
} else {
    $b = Exec-Body 106 'psexec.runAll(["127.0.0.1","ANDROMEDA"], {command:"cmd",args:["/c","echo z"],parallel:2})'
    $rs = $b.body.results
    if ($null -ne $b -and $rs[0].ok -eq $true -and $rs[1].ok -eq $false -and $rs[1].error) { Ok 'A6 runatll disallowed host only that item' } else { Bad "A6 runatll disallowed: $($b.text)" }
}
Stop-Mcp $script:Proc
$script:Proc = Start-Mcp

# A8: console.log goes to logs, not stdout of the child
$b = Exec-Body 107 'console.log("log-line-xyz"); "done"'
if ($null -ne $b -and $b.body.logs.Count -eq 1 -and $b.body.logs[0] -eq 'log-line-xyz' -and $b.body.return -eq 'done') { Ok 'A8 console.log -> logs' } else { Bad "A8 console.log: $($b.text)" }
# A8b: stdout purity - the raw response line for a logging+failing script is JSON only
$reqP = '{"jsonrpc":"2.0","id":118,"method":"tools/call","params":{"name":"execute","arguments":{"script":"console.log(\"purity\"); throw new Error(\"e\")"}}}'
Send-Line $script:Proc $reqP
$tP = $script:Proc.StandardOutput.ReadLineAsync()
if ($tP.Wait(30000)) {
    $rawP = $tP.Result
    $okP = $false
    if ($rawP -and $rawP.TrimStart().StartsWith('{')) {
        try { $null = $rawP | ConvertFrom-Json; $okP = $true } catch { $okP = $false }
    }
    if ($okP) { Ok 'A8b stdout JSON purity' } else { Bad "A8b stdout purity: $rawP" }
} else { Bad 'A8b stdout purity: no response' }

# A9: psexec.limits exposes both budgets. execute.timeout_sec overrides the total only.
$b = Exec-Body 108 'psexec.limits.jsTimeMs + ":" + psexec.limits.totalTimeMs' 90000 7
if ($null -ne $b -and $b.body.return -eq '30000:7000') { Ok 'A9 limits jsTimeMs=30000 totalTimeMs=7000' } else { Bad "A9 limits: $($b.text)" }
# A10: unicode escape in code and round trip
$b = Exec-Body 109 '"\u65e5\u672c\u8a9e"'
if ($null -ne $b -and $b.body.return -eq [char]0x65E5 + [char]0x672C + [char]0x8A9E) { Ok 'A10 unicode round trip' } else { Bad "A10 unicode: $($b.text)" }
# A15: invalid encoding -> TypeError (code "type") with allowed values, for run and runAll.
$b = Exec-Body 145 'try { psexec.run({host:"127.0.0.1",command:"cmd",encoding:"sjis"}); "nothrow" } catch (e) { e.code + "|" + e.message }'
$ret = $b.body.return
if ($null -ne $b -and $ret -like 'type|*' -and $ret -match 'auto' -and $ret -match 'utf8' -and $ret -match 'cp932' -and $ret -match 'raw') {
    Ok 'A15 invalid encoding -> code=type'
} else { Bad "A15 invalid encoding run: $($b.text)" }
$b = Exec-Body 146 'try { psexec.runAll(["127.0.0.1"], {command:"cmd",encoding:"bogus"}); "nothrow" } catch (e) { e.code }'
if ($null -ne $b -and $b.body.return -eq 'type') { Ok 'A15 runatll invalid encoding -> code=type' } else { Bad "A15 invalid encoding runAll: $($b.text)" }
# A20: psexec.hosts rejects encoding with TypeError (code "type").
$b = Exec-Body 151 'try { psexec.hosts({encoding:"cp932"}); "nothrow" } catch (e) { e.code }'
if ($null -ne $b -and $b.body.return -eq 'type') { Ok 'A20 hosts encoding -> code=type' } else { Bad "A20 hosts encoding: $($b.text)" }

Write-Host "=== MCP execute acceptance B (error shaping) ===" -ForegroundColor Cyan
# B11: throw new Error('x')
$b = Exec-Body 110 'throw new Error("x")'
if ($null -ne $b -and $b.isError -eq $true -and $b.body.code -eq 'error' -and $b.body.line -is [int] -and $b.body.column -is [int] -and ($b.body.stack -split "`n").Count -le 10) {
    Ok "B11 error shape (line=$($b.body.line) col=$($b.body.column))"
} else { Bad "B11 error shape: $($b.text)" }
Check-HostPaths 'B11' $b.text
# B12: syntax error
$b = Exec-Body 111 "let a = 1;`nlet b = ;"
if ($null -ne $b -and $b.isError -eq $true -and $b.body.code -eq 'syntax' -and $b.body.line -eq 2 -and $b.body.caret -and $b.body.sourceLine -and $b.body.logs.Count -eq 0) {
    $cp = $b.body.caret.IndexOf('^')
    $ch = $b.body.sourceLine.Substring($cp, 1)
    if ($ch -eq ';') { Ok "B12 syntax line 2 caret under ';'" } else { Bad "B12 caret char=[$ch] line=$($b.body.line) col=$($b.body.column)" }
    if ($b.text -notmatch ('"source' + '_line"') -and $b.text -notmatch ('"enum' + '_error"')) { Ok 'B12 keys camelCase' } else { Bad 'B12 snake_case key remains' }
} else { Bad "B12 syntax: $($b.text)" }
Check-HostPaths 'B12' $b.text
# B13: throw 42
$b = Exec-Body 112 'throw 42'
if ($null -ne $b -and $b.isError -eq $true -and $b.body.code -eq 'throw' -and $b.body.value -eq 42) { Ok 'B13 throw 42 -> value 42' } else { Bad "B13 throw 42: $($b.text)" }
# B14: logs survive an error
$b = Exec-Body 113 'console.log("before-err"); throw new Error("x")'
if ($null -ne $b -and $b.isError -eq $true -and $b.body.logs.Count -eq 1 -and $b.body.logs[0] -eq 'before-err') { Ok 'B14 logs kept on error' } else { Bad "B14 logs kept: $($b.text)" }
# B15: host paths in any error text
$b = Exec-Body 114 'function f(){f()} f()'
Check-HostPaths 'B15 stack' $b.text
if ($null -ne $b -and $b.body.code -eq 'stack') { Ok 'B15 stack error' } else { Bad "B15 stack: $($b.text)" }
# B16..B18: codeFrame / codeFrameAnsi / fullwidth caret (v0.4.6)
function Disp-Width([string]$s) {
    $w = 0
    foreach ($ch in $s.ToCharArray()) {
        $c = [int]$ch
        if (($c -ge 0x1100 -and $c -le 0x115F) -or ($c -ge 0x2E80 -and $c -le 0xA4CF) -or
            ($c -ge 0xAC00 -and $c -le 0xD7A3) -or ($c -ge 0xF900 -and $c -le 0xFAFF) -or
            ($c -ge 0xFF00 -and $c -le 0xFF60) -or ($c -ge 0xFFE0 -and $c -le 0xFFE6)) { $w += 2 }
        else { $w += 1 }
    }
    return $w
}
$jp = [string]::Concat([char]0x65E5, [char]0x672C)
$b = Exec-Body 160 "let $jp = ;"
$frameOk = $false
if ($null -ne $b -and $b.isError -eq $true -and $b.body.code -eq 'syntax') {
    $cf = [string]$b.body.codeFrame
    $fl = @($cf -split "`n")
    $maxW = ($fl | ForEach-Object { Disp-Width $_ } | Measure-Object -Maximum).Maximum
    $noEsc = ($b.text.IndexOf([char]0x1b) -lt 0)
    $noAnsiKey = ($b.text -notmatch 'codeFrameAnsi')
    $fenced = ($fl[0] -eq '```' -and $fl[$fl.Count - 1] -eq '```')
    $frameOk = ($noEsc -and $noAnsiKey -and $fenced -and $maxW -le 120 -and $cf -match '\|' -and $cf -match '\^')
    if ($frameOk) { Ok "B16 codeFrame ASCII/no ANSI/maxW=$maxW (no codeFrameAnsi by default)" }
    else { Bad "B16 codeFrame: maxW=$maxW noEsc=$noEsc noAnsiKey=$noAnsiKey fenced=$fenced frame=[$cf]" }
} else { Bad "B16 codeFrame unexpected: $($b.text)" }
if ($null -ne $b -and $b.isError -eq $true -and $b.body.code -eq 'syntax') {
    $colOk = ($b.body.column -eq 10)
    $caretSp = ([string]$b.body.caret).IndexOf('^')
    $fl = @(([string]$b.body.codeFrame) -split "`n")
    $codeLine = @($fl | Where-Object { $_ -match 'let ' })[0]
    $caretLine = @($fl | Where-Object { $_ -match '\^' })[0]
    $alignOk = ((Disp-Width $codeLine) -eq (Disp-Width $caretLine))
    $noEscFields = (([string]$b.body.sourceLine).IndexOf([char]0x1b) -lt 0) -and (([string]$b.body.caret).IndexOf([char]0x1b) -lt 0) -and (([string]$b.body.message).IndexOf([char]0x1b) -lt 0)
    if ($colOk -and $caretSp -eq 11 -and $alignOk -and $noEscFields) {
        Ok "B17 fullwidth caret (column=10, caret_spaces=11, widths=$((Disp-Width $codeLine)))"
    } else { Bad "B17 fullwidth: col=$($b.body.column) caretSp=$caretSp align=$alignOk noEsc=$noEscFields line=[$codeLine] caret=[$caretLine]" }
} else { Bad 'B17 fullwidth: no syntax response' }
$b = Exec-Body 161 "let $jp = ;" 90000 0 $true
if ($null -ne $b -and $b.isError -eq $true -and $b.body.code -eq 'syntax') {
    $af = [string]$b.body.codeFrameAnsi
    $hasEsc = ($af.IndexOf([char]0x1b) -ge 0)
    $fieldsClean = (([string]$b.body.sourceLine).IndexOf([char]0x1b) -lt 0) -and (([string]$b.body.caret).IndexOf([char]0x1b) -lt 0)
    if ($hasEsc -and $fieldsClean -and $null -ne $b.body.codeFrame) { Ok 'B18 codeFrameAnsi present with ansi:true (ESC), fields clean' }
    else { Bad "B18 codeFrameAnsi: hasEsc=$hasEsc fieldsClean=$fieldsClean" }
} else { Bad "B18 codeFrameAnsi unexpected: $($b.text)" }
Exec-Alive 'B'

Write-Host "=== MCP execute acceptance C (limits, dedicated server) ===" -ForegroundColor Cyan
Stop-Mcp $script:Proc
$script:Proc = Start-Mcp -ExtraArgs @('--mcp-js-time-limit', '500', '--mcp-max-logs', '5', '--mcp-max-body', '64', '--mcp-max-code', '5000')
# C16: timeout then recovery
$b = Exec-Body 120 'while(true){}' 30000
if ($null -ne $b -and $b.isError -eq $true -and $b.body.code -eq 'timeout') { Ok 'C16 timeout' } else { Bad "C16 timeout: $($b.text)" }
$b = Exec-Body 121 '1+1' 30000
if ($null -ne $b -and $b.isError -ne $true -and $b.body.return -eq 2) { Ok 'C16 recovery after timeout' } else { Bad 'C16 recovery' }
Exec-Alive 'C16'
# C17: clamped run -> -14 and timeoutClamped true (needs SMB)
if ($NoExec -or -not $isAdmin) {
    Skip 'C17 clamp -14 (-NoExec or not elevated)'
    Skip 'C18 deadline (-NoExec or not elevated)'
} else {
    $b = Exec-Body 122 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","ping","-n","20","127.0.0.1"],system:true,timeout_sec:60})' 60000 6
    $x = $b.body.results[0]
    if ($null -ne $b -and $x.exitCode -eq -14 -and $x.timeoutClamped -eq $true) { Ok "C17 clamp -> exit_code=-14 clamped=true (eff=$($x.timeoutEffectiveMs))" } else { Bad "C17 clamp: $($b.text)" }
    Exec-Alive 'C17'
    # C17b: timeout_sec is wall-clock including setup. setup is re-checked right before
    # svc-start, so the child's -t (eff) must be budget - setup (previously setup pushed
    # it past 5000). durationMs may overrun the budget by the cleanup cost (documented:
    # up to a few seconds), so bound it loosely at 7000ms.
    $b = Exec-Body 135 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","ping","-n","20","127.0.0.1"],system:true,timeout_sec:60})' 60000 8
    $x = $b.body.results[0]
    if ($null -ne $b -and $x.exitCode -eq -14 -and $x.timeoutClamped -eq $true -and $x.durationMs -le 11000 -and $null -ne $x.setupMs -and $x.setupMs -ge 0 -and $x.timeoutEffectiveMs -lt 8000 -and $x.timeoutEffectiveMs -le (8000 - $x.setupMs)) {
        Ok "C17b wall-clock clamp: durationMs=$($x.durationMs) setupMs=$($x.setupMs) eff=$($x.timeoutEffectiveMs)"
    } else { Bad "C17b wall-clock clamp: $($b.text)" }
    Exec-Alive 'C17b'
    # C17c: setup consumes a 1s budget -> child is not started, deadline error, no orphan.
    $b = Exec-Body 136 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","ping","-n","20","127.0.0.1"],system:true,timeout_sec:60})' 60000 1
    $x = $b.body.results[0]
    Start-Sleep -Milliseconds 300
    $orphSvc = @(Get-Service -Name 'psexec_rs_*' -ErrorAction SilentlyContinue).Count
    $orphExe = @(Get-ChildItem (Join-Path $env:SystemRoot 'psexec_rs_*.exe') -ErrorAction SilentlyContinue).Count
    if ($null -ne $b -and $x.ok -eq $false -and $x.error.code -eq 'timeout' -and $x.error.reason -eq 'deadline' -and $null -ne $x.setupMs -and $orphSvc -eq 0 -and $orphExe -eq 0) {
        Ok "C17c setup deadline: child not started (setupMs=$($x.setupMs), svc=0 exe=0)"
    } else { Bad "C17c setup deadline: svc=$orphSvc exe=$orphExe $($b.text)" }
    Exec-Alive 'C17c'
    $b = Exec-Body 123 'psexec.runAll(["127.0.0.1","127.0.0.1"], {command:"cmd",args:["/c","ping","-n","20","127.0.0.1"],system:true,timeout_sec:60,parallel:1})' 60000 3
    $rs = $b.body.results
    if ($null -ne $b -and $rs.Count -eq 2 -and $rs[1].ok -eq $false -and $rs[1].error.code -eq 'timeout' -and $rs[1].error.reason -eq 'deadline') {
        Ok 'C18 runatll deadline for remaining items'
    } else { Bad "C18 runatll deadline: $($b.text)" }
    Exec-Alive 'C18'
}
# C19: too_large boundary (5000 ok / 5001 rejected)
$code5000 = '1' + (' ' * 4999)
$b = Exec-Body 124 $code5000 30000
if ($null -ne $b -and $b.isError -ne $true -and $b.body.return -eq 1) { Ok 'C19 5000 bytes ok' } else { Bad "C19 5000 bytes: $($b.text)" }
$code5001 = '1' + (' ' * 5000)
$b = Exec-Body 125 $code5001 30000
if ($null -ne $b -and $b.isError -eq $true -and $b.body.code -eq 'too_large') { Ok 'C19 5001 bytes -> too_large' } else { Bad "C19 5001 bytes: $($b.text)" }
# C20: logs truncated/dropped
$b = Exec-Body 126 'for(let i=0;i<20;i++) console.log("x"+i); 1' 30000
if ($null -ne $b -and $b.body.logsTruncated -eq $true -and $b.body.logsDropped -eq 15) { Ok 'C20 logsTruncated dropped=15' } else { Bad "C20 logs: $($b.text)" }
# C21: huge result truncated at UTF-8 boundary
$b = Exec-Body 127 '"a".repeat(1000)' 30000
if ($null -ne $b -and $b.body.resultTruncated -eq $true) {
    $s = $b.body.return
    $last = [int][char]$s[$s.Length - 1]
    if ($last -ne 0xFFFD) { Ok 'C21 resultTruncated (no U+FFFD)' } else { Bad 'C21 resultTruncated broke UTF-8' }
} else { Bad "C21 result: $($b.text)" }
# C22: stack overflow keeps process alive
$b = Exec-Body 128 'function f(){f()} f()' 30000
if ($null -ne $b -and $b.isError -eq $true -and $b.body.code -eq 'stack') { Ok 'C22 stack' } else { Bad "C22 stack: $($b.text)" }
Exec-Alive 'C22'
Stop-Mcp $script:Proc

# Default server still works after group C (no contamination).
$script:Proc = Start-Mcp
$b = Exec-Body 129 '1+1'
if ($null -ne $b -and $b.isError -ne $true -and $b.body.return -eq 2) { Ok 'default server alive after C' } else { Bad 'default server after C' }
Stop-Mcp $script:Proc

# --allow-host guard: a disallowed host is rejected before any SMB work (safe in -NoExec)
Write-Host "=== MCP allow-host guard ===" -ForegroundColor Cyan
$script:Proc = Start-Mcp -ExtraArgs @('--allow-host', 'other*')
$ah = Exchange 'allow-host' `
    '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"psexec_run","arguments":{"host":"127.0.0.1","command":"cmd"}}}' 3
if ($ah -and $ah.result.isError -eq $true) { Ok 'allow-host mismatch isError' }
else { Bad 'allow-host mismatch isError' }
Stop-Mcp $script:Proc

Write-Host "=== MCP StartServiceW failure/hint ===" -ForegroundColor Cyan
if ($NoExec -or -not $isAdmin) {
    Skip 'StartServiceW failure -> exitCode=-6 / hint log (-NoExec or not elevated)'
} else {
    $mlf = Join-Path $env:TEMP ('psexec_rs_mcp_start_' + $PID + '.log')
    Remove-Item -LiteralPath $mlf -Force -ErrorAction SilentlyContinue
    $prevFail = $env:PSEXEC_RS_TEST_START_FAIL
    $env:PSEXEC_RS_TEST_START_FAIL = '1053'
    $script:Proc = Start-Mcp -ExtraArgs @('--log-file', $mlf, '--log-level', 'error')
    if ($null -eq $prevFail) { Remove-Item Env:PSEXEC_RS_TEST_START_FAIL -ErrorAction SilentlyContinue }
    else { $env:PSEXEC_RS_TEST_START_FAIL = $prevFail }
    $b = Exec-Body 138 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","echo x"]})' 60000
    $r0 = if ($null -ne $b) { $b.body.results[0] } else { $null }
    Stop-Mcp $script:Proc
    $mt = if (Test-Path -LiteralPath $mlf) { Get-Content -LiteralPath $mlf -Encoding UTF8 -Raw } else { '' }
    if ($null -eq $mt) { $mt = '' }
    Remove-Item -LiteralPath $mlf -Force -ErrorAction SilentlyContinue
    $hintStart = [regex]::Unescape('\u8d77\u52d5\u76f4\u5f8c\u306b\u7d42\u4e86\u3057\u307e\u3057\u305f\uff08\u4f9d\u5b58 DLL \u4e0d\u5728\u306a\u3069\u306e\u53ef\u80fd\u6027\uff09')
    $hintMissing = [regex]::Unescape('\u8ee2\u9001\u30d5\u30a1\u30a4\u30eb\u304c\u898b\u3064\u304b\u308a\u307e\u305b\u3093\uff08AV \u9694\u96e2\u306e\u53ef\u80fd\u6027\uff09')
    $hintLine = $mt -match ('\[!\] run hint host=127\.0\.0\.1 hint=' + [regex]::Escape($hintStart))
    $errLine = $mt -match '\[!\] run error host=127\.0\.0\.1 code=-6 error=StartServiceW: '
    if ($null -ne $r0 -and $r0.ok -eq $false -and $r0.exitCode -eq -6 -and $r0.error -match 'StartServiceW: ' -and $errLine -and $hintLine -and -not $mt.Contains($hintMissing)) {
        Ok 'MCP StartServiceW 1053 -> exitCode=-6, error+hint logged at error level'
    } else { Bad "MCP start fail: r0=$($r0 | ConvertTo-Json -Compress) log=[$mt]" }
}

# Cleanup: any temp password file the server may have written.
Get-ChildItem $env:TEMP -Filter 'psexec_rs_pw_*.tmp' -ErrorAction SilentlyContinue |
    Remove-Item -Force -ErrorAction SilentlyContinue

# Residue check (service / remote exe / named pipe).
$vc = Join-Path $PSScriptRoot '..\scripts\verify_clean.ps1'
if (Test-Path $vc) {
    Write-Host "=== residue check ===" -ForegroundColor Cyan
    & $vc
    if ($LASTEXITCODE -ne 0) { Bad 'verify_clean.ps1 (residue left)' } else { Ok 'verify_clean.ps1' }
}

Remove-Item -Recurse -Force -Path $script:TmpDir -ErrorAction SilentlyContinue

Write-Host '----'
if ($fail -gt 0) {
    Write-Host "FAILURES: $fail (pass $pass)" -ForegroundColor Red
    exit 1
}
Write-Host "ALL OK (pass $pass)" -ForegroundColor Green
exit 0
