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
        }
    }
}
Stop-Mcp $script:Proc

# execute limits: a server with small limits. Every case must keep the process alive.
Write-Host "=== MCP execute limits ===" -ForegroundColor Cyan
$script:Proc = Start-Mcp -ExtraArgs @(
    '--mcp-time-limit', '500', '--mcp-mem-limit', '8388608', '--mcp-stack-size', '262144',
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
    if ($b.logs_truncated -eq $true -and $b.logs_dropped -gt 0 -and $b.logs.Count -le 5) {
        Ok "execute logs_truncated (kept=$($b.logs.Count) dropped=$($b.logs_dropped))"
    } else { Bad "execute logs: truncated=$($b.logs_truncated) dropped=$($b.logs_dropped)" }
} else { Bad 'execute logs: unexpected response' }
# result truncation
$r = Exec-Call 'limit-result' '"a".repeat(1000)' 25
if ($null -ne $r -and $r.result.isError -ne $true) {
    $b = $r.result.content[0].text | ConvertFrom-Json
    if ($b.result_truncated -eq $true) { Ok 'execute result_truncated' }
    else { Bad "execute result_truncated=$($b.result_truncated)" }
} else { Bad 'execute result: unexpected response' }
# after all the errors, a normal script still works and the process is alive
$r = Exec-Call 'limit-recover' '1 + 1' 26
if ($null -ne $r -and $r.result.isError -ne $true -and (($r.result.content[0].text | ConvertFrom-Json).return -eq 2)) {
    Ok 'execute recovers after errors'
} else { Bad 'execute recovers after errors' }
if (-not $script:Proc.HasExited) { Ok 'execute limits: process alive' } else { Bad 'execute limits: process died' }
Stop-Mcp $script:Proc

# Deadline clamp: a run whose timeout_sec is cut by the script deadline must report
# exit_code = -14 (not the child's own -10) and timeout_clamped = true.
if ($NoExec -or -not $isAdmin) {
    Skip 'execute clamp -> exit_code=-14 (needs SMB)'
} else {
    $script:Proc = Start-Mcp -ExtraArgs @('--mcp-time-limit', '4000')
    $cjs = 'psexec.run({host:"127.0.0.1",command:"cmd",args:["/c","ping","-n","20","127.0.0.1"],system:true,timeout_sec:60})'
    $r = Exec-Call 'clamp' $cjs 30
    if ($null -ne $r -and $r.result.isError -ne $true) {
        $b = $r.result.content[0].text | ConvertFrom-Json
        $x = $b.results[0]
        if ($x.exitCode -eq -14 -and $x.timeout_clamped -eq $true) {
            Ok "execute clamp -> exit_code=-14 clamped=true (eff=$($x.timeout_effective_ms)ms)"
        } else {
            Bad "execute clamp: exit=$($x.exitCode) clamped=$($x.timeout_clamped)"
        }
    } else { Bad 'execute clamp: unexpected response' }
    Stop-Mcp $script:Proc
}

# --allow-host guard: a disallowed host is rejected before any SMB work (safe in -NoExec)
Write-Host "=== MCP allow-host guard ===" -ForegroundColor Cyan
$script:Proc = Start-Mcp -ExtraArgs @('--allow-host', 'other*')
$ah = Exchange 'allow-host' `
    '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"psexec_run","arguments":{"host":"127.0.0.1","command":"cmd"}}}' 3
if ($ah -and $ah.result.isError -eq $true) { Ok 'allow-host mismatch isError' }
else { Bad 'allow-host mismatch isError' }
Stop-Mcp $script:Proc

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

Write-Host '----'
if ($fail -gt 0) {
    Write-Host "FAILURES: $fail (pass $pass)" -ForegroundColor Red
    exit 1
}
Write-Host "ALL OK (pass $pass)" -ForegroundColor Green
exit 0
