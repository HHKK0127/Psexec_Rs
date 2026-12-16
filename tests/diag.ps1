#Requires -Version 5.1
<#
.SYNOPSIS
    stderr diagnostic rendering flags for `psexec_rs mcp` (v0.4.6).

.DESCRIPTION
    Starts the MCP server with --render-errors / --color / --ascii / --width /
    --context-lines, sends one `execute` call with a syntax error, and checks:
      - stdout stays JSON-RPC only (every response parses as JSON)
      - --render-errors=always draws a frame on stderr; never suppresses it;
        auto on a pipe (non-TTY) suppresses it
      - --color=always emits ESC; --no-color / color=never do not; NO_COLOR=1
        with --color=always still emits ESC (explicit flag wins)
      - --ascii uses ASCII borders; --width 40 keeps every line within 40
      - --context-lines 0 omits the preceding context line
    ASCII only. Run elevated if needed; execute checks elevation before JS.

.PARAMETER Exe
    Path to psexec_rs.exe.
#>
param(
    [string]$Exe = "$PSScriptRoot\..\target\release\psexec_rs.exe"
)
$ErrorActionPreference = 'Stop'
$fail = 0
$pass = 0
function Ok($m)   { Write-Host "ok   - $m" -ForegroundColor Green;  $script:pass++ }
function Bad($m)  { Write-Host "FAIL - $m" -ForegroundColor Red;    $script:fail++ }
if (-not (Test-Path $Exe)) { Write-Host "psexec_rs not found: $Exe" -ForegroundColor Red; exit 2 }
$Exe = (Resolve-Path $Exe).Path

$script:Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Run-Diag {
    param(
        [string]$Label,
        [string[]]$Extra,
        [string]$Script,
        [hashtable]$Env = @{}
    )
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.Arguments = 'mcp ' + ($Extra -join ' ')
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    foreach ($k in $Env.Keys) { $psi.EnvironmentVariables[$k] = $Env[$k] }
    $p = [System.Diagnostics.Process]::Start($psi)
    $errTask = $p.StandardError.ReadToEndAsync()
    $a = @{ script = $Script } | ConvertTo-Json -Compress -Depth 6
    $req = '{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"execute","arguments":' + $a + '}}'
    $bytes = $script:Utf8NoBom.GetBytes($req + "`n")
    $p.StandardInput.BaseStream.Write($bytes, 0, $bytes.Length)
    $p.StandardInput.BaseStream.Flush()
    $t = $p.StandardOutput.ReadLineAsync()
    $okRead = $t.Wait(15000)
    $raw = if ($okRead) { $t.Result } else { $null }
    $jsonOk = $false
    if ($null -ne $raw) {
        try { $null = $raw | ConvertFrom-Json; $jsonOk = $true } catch { $jsonOk = $false }
    }
    try { $p.StandardInput.Close() } catch {}
    try { if (-not $p.HasExited) { $p.Kill() } } catch {}
    try { [void]$p.WaitForExit(5000) } catch {}
    $stderrText = $errTask.Result
    return @{ raw = $raw; jsonOk = $jsonOk; stderr = $stderrText; label = $Label }
}

function Has-Esc([string]$s) { return ($s.IndexOf([char]27) -ge 0) }

# 1. always + color never + ascii + width 40: frame on stderr, stdout JSON clean
$script = "let a = 1;`nlet b = ;"
$r = Run-Diag 'always-never-ascii' @('--render-errors=always', '--color=never', '--ascii', '--width=40', '--context-lines=1') $script
$lines = @($r.stderr -split "`r?`n")
$maxW = ($lines | ForEach-Object { $_.Length } | Measure-Object -Maximum).Maximum
if ($r.jsonOk -and $r.stderr -match "unexpected token" -and $r.stderr -match '\|' -and $r.stderr -match '-' -and -not (Has-Esc $r.stderr) -and $maxW -le 40) {
    Ok "always/never/ascii/width40 (max_width=$maxW)"
} else {
    Bad "always/never/ascii/width40 json=$($r.jsonOk) maxW=$maxW esc=$(Has-Esc $r.stderr) stderr=[$($r.stderr)]"
}
if ($r.jsonOk) { Ok 'stdout JSON clean (always)' } else { Bad 'stdout JSON clean (always)' }

# 2. render-errors=never: no frame
$r = Run-Diag 'never' @('--render-errors=never', '--color=never') $script
if ($r.jsonOk -and $r.stderr -notmatch 'unexpected token' -and $r.stderr -notmatch '\|') { Ok 'render-errors=never suppresses frame' }
else { Bad "render-errors=never: [$($r.stderr)]" }

# 3. auto on a pipe (not a TTY): no frame
$r = Run-Diag 'auto-pipe' @('--render-errors=auto', '--color=never') $script
if ($r.jsonOk -and $r.stderr -notmatch 'unexpected token') { Ok 'render-errors=auto on pipe suppresses frame' }
else { Bad "render-errors=auto on pipe: [$($r.stderr)]" }

# 4. color=always emits ESC; no-color / color=never do not; explicit always beats NO_COLOR=1
$rA = Run-Diag 'color-always' @('--render-errors=always', '--color=always') $script
if ($rA.jsonOk -and (Has-Esc $rA.stderr)) { Ok 'color=always emits ESC' } else { Bad "color=always esc=$(Has-Esc $rA.stderr)" }
$rN = Run-Diag 'no-color' @('--render-errors=always', '--no-color') $script
if ($rN.jsonOk -and -not (Has-Esc $rN.stderr)) { Ok '--no-color equals never' } else { Bad '--no-color emitted ESC' }
$rI = Run-Diag 'color-always-noenv' @('--render-errors=always', '--color=always') $script @{ 'NO_COLOR' = '1' }
if ($rI.jsonOk -and (Has-Esc $rI.stderr)) { Ok 'color=always overrides NO_COLOR=1' } else { Bad 'color=always did not override NO_COLOR=1' }
$rE = Run-Diag 'color-auto-env' @('--render-errors=always') $script @{ 'NO_COLOR' = '' }
if ($rE.jsonOk -and -not (Has-Esc $rE.stderr)) { Ok 'NO_COLOR (empty) disables auto color' } else { Bad 'NO_COLOR empty did not disable color' }

# 5. context-lines=0 omits the previous line
$rC = Run-Diag 'ctx0' @('--render-errors=always', '--color=never', '--context-lines=0') $script
if ($rC.jsonOk -and $rC.stderr -match 'let b = ;' -and $rC.stderr -notmatch 'let a = 1;') { Ok 'context-lines=0 omits context' }
else { Bad "context-lines=0: [$($rC.stderr)]" }

# 6. fullwidth caret: stderr frame under 全角 (ASCII-safe script built from char codes)
$jp = [string]::Concat([char]0x65E5, [char]0x672C)
$fwScript = "let $jp = ;"
$rF = Run-Diag 'fullwidth' @('--render-errors=always', '--color=never', '--width=80', '--context-lines=0') $fwScript
$fl = @($rF.stderr -split "`r?`n")
if ($rF.jsonOk -and $rF.stderr -match ([regex]::Escape($jp))) { Ok 'fullwidth syntax error frame rendered' }
else { Bad "fullwidth frame: [$($rF.stderr)]" }

Write-Host '----'
if ($fail -gt 0) {
    Write-Host "FAILURES: $fail (pass $pass)" -ForegroundColor Red
    exit 1
}
Write-Host "ALL OK (pass $pass)" -ForegroundColor Green
exit 0
