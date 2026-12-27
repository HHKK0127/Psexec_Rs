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
$script:TestRoot = Join-Path $env:TEMP ("psexec_rs_diag_" + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force -Path $script:TestRoot | Out-Null

$script:Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Run-Diag {
    param(
        [string]$Label,
        [string[]]$Extra,
        [string]$Script,
        [hashtable]$Env = @{},
        [int]$ErrCp = 65001
    )
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.Arguments = 'mcp ' + ($Extra -join ' ')
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $psi.StandardErrorEncoding = [System.Text.Encoding]::GetEncoding($ErrCp)
    foreach ($k in @('NO_COLOR','CLICOLOR','CLICOLOR_FORCE','FORCE_COLOR','NO_HYPERLINK','FORCE_HYPERLINK')) {
        $psi.EnvironmentVariables.Remove($k)
    }
    foreach ($k in $Env.Keys) { $psi.EnvironmentVariables[$k] = $Env[$k] }
    $p = [System.Diagnostics.Process]::Start($psi)
    $errTask = $p.StandardError.ReadToEndAsync()
    $a = @{ script = $Script } | ConvertTo-Json -Compress -Depth 6
    $req = '{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"execute","arguments":' + $a + '}}'
    $bytes = $script:Utf8NoBom.GetBytes($req + "`n")
    $p.StandardInput.BaseStream.Write($bytes, 0, $bytes.Length)
    $p.StandardInput.BaseStream.Flush()
    $t = $p.StandardOutput.ReadLineAsync()
    $okRead = $t.Wait(30000)
    $raw = if ($okRead) { $t.Result } else { $null }
    $jsonOk = $false
    if ($null -ne $raw) {
        try { $null = $raw | ConvertFrom-Json; $jsonOk = $true } catch { $jsonOk = $false }
    }
    try { $p.StandardInput.Close() } catch {}
    # 枠は応答の後に stderr へ書く。stdin を閉じて自然終了を待ってから kill する
    # （即 kill すると枠の書き込みと競合し、CI で stderr が欠ける）。
    try { [void]$p.WaitForExit(2000) } catch {}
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
$rE = Run-Diag 'no-color-env' @('--render-errors=always') $script @{ 'NO_COLOR' = '1' }
if ($rE.jsonOk -and -not (Has-Esc $rE.stderr)) { Ok 'NO_COLOR=1 disables auto color' } else { Bad 'NO_COLOR=1 did not disable color' }
$rFC = Run-Diag 'force-color-env' @('--render-errors=always') $script @{ 'FORCE_COLOR' = '1' }
if ($rFC.jsonOk -and (Has-Esc $rFC.stderr)) { Ok 'FORCE_COLOR=1 forces color on non-TTY' } else { Bad 'FORCE_COLOR=1 did not force color' }
$rFC0 = Run-Diag 'force-color-zero' @('--render-errors=always') $script @{ 'FORCE_COLOR' = '0' }
if ($rFC0.jsonOk -and -not (Has-Esc $rFC0.stderr)) { Ok 'FORCE_COLOR=0 is disabled' } else { Bad 'FORCE_COLOR=0 forced color' }
$rNE = Run-Diag 'force-color-empty' @('--render-errors=always') $script @{ 'FORCE_COLOR' = '' }
if ($rNE.jsonOk -and -not (Has-Esc $rNE.stderr)) { Ok 'FORCE_COLOR empty is disabled' } else { Bad 'FORCE_COLOR empty forced color' }
$rEmptyNo = Run-Diag 'nocolor-empty-force' @('--render-errors=always') $script @{ 'NO_COLOR' = ''; 'FORCE_COLOR' = '1' }
if ($rEmptyNo.jsonOk -and (Has-Esc $rEmptyNo.stderr)) { Ok 'NO_COLOR empty does not suppress FORCE_COLOR' } else { Bad 'NO_COLOR empty suppressed FORCE_COLOR' }
$rPrio = Run-Diag 'nocolor-priority' @('--render-errors=always') $script @{ 'NO_COLOR' = '1'; 'CLICOLOR_FORCE' = '1' }
if ($rPrio.jsonOk -and -not (Has-Esc $rPrio.stderr)) { Ok 'NO_COLOR=1 beats CLICOLOR_FORCE=1' } else { Bad 'CLICOLOR_FORCE beat NO_COLOR' }

# 5. context-lines=0 omits the previous line
$rC = Run-Diag 'ctx0' @('--render-errors=always', '--color=never', '--context-lines=0') $script
if ($rC.jsonOk -and $rC.stderr -match 'let b = ;' -and $rC.stderr -notmatch 'let a = 1;') { Ok 'context-lines=0 omits context' }
else { Bad "context-lines=0: [$($rC.stderr)]" }

# 6. fullwidth caret: stderr frame under fullwidth CJK (script built from char codes)
$jp = [string]::Concat([char]0x65E5, [char]0x672C)
$fwScript = "let $jp = ;"
$rF = Run-Diag 'fullwidth' @('--render-errors=always', '--color=never', '--width=80', '--context-lines=0') $fwScript
$fl = @($rF.stderr -split "`r?`n")
if ($rF.jsonOk -and $rF.stderr -match ([regex]::Escape($jp))) { Ok 'fullwidth syntax error frame rendered' }
else { Bad "fullwidth frame: [$($rF.stderr)]" }

# 7. OSC 8 hyperlink (#058): http(s) only; explicit flag > NO_HYPERLINK > FORCE_HYPERLINK > TTY
$urlScript = "throw new Error('see https://example.com/x for details');"
$rH = Run-Diag 'hyperlink-always' @('--render-errors=always', '--color=never', '--hyperlink=always') $urlScript
if ($rH.jsonOk -and $rH.stderr -match [regex]::Escape(']8;;https://example.com/x')) { Ok 'hyperlink=always emits OSC 8' }
else { Bad "hyperlink=always: [$($rH.stderr)]" }
$rHn = Run-Diag 'hyperlink-never' @('--render-errors=always', '--color=never', '--hyperlink=never') $urlScript
if ($rHn.jsonOk -and $rHn.stderr -notmatch '\]8;;') { Ok 'hyperlink=never emits no OSC 8' } else { Bad 'hyperlink=never emitted OSC 8' }
$rHa = Run-Diag 'hyperlink-auto' @('--render-errors=always', '--color=never') $urlScript
if ($rHa.jsonOk -and $rHa.stderr -notmatch '\]8;;') { Ok 'hyperlink=auto on non-TTY emits no OSC 8' } else { Bad 'auto emitted OSC 8 on non-TTY' }
$rHno = Run-Diag 'hyperlink-noenv' @('--render-errors=always', '--color=never', '--hyperlink=auto') $urlScript @{ 'NO_HYPERLINK' = '1' }
if ($rHno.jsonOk -and $rHno.stderr -notmatch '\]8;;') { Ok 'NO_HYPERLINK=1 suppresses OSC 8 (auto)' } else { Bad 'NO_HYPERLINK=1 did not suppress' }
$rHflag = Run-Diag 'hyperlink-flag-beats-noenv' @('--render-errors=always', '--color=never', '--hyperlink=always') $urlScript @{ 'NO_HYPERLINK' = '1' }
if ($rHflag.jsonOk -and $rHflag.stderr -match [regex]::Escape(']8;;https://example.com/x')) { Ok 'hyperlink=always overrides NO_HYPERLINK=1' } else { Bad 'hyperlink=always did not override NO_HYPERLINK=1' }
$rHf = Run-Diag 'hyperlink-force' @('--render-errors=always', '--color=never') $urlScript @{ 'FORCE_HYPERLINK' = '1' }
if ($rHf.jsonOk -and $rHf.stderr -match [regex]::Escape(']8;;https://example.com/x')) { Ok 'FORCE_HYPERLINK=1 forces OSC 8 on non-TTY' }
else { Bad "FORCE_HYPERLINK=1: [$($rHf.stderr)]" }
$rHp = Run-Diag 'hyperlink-prio' @('--render-errors=always', '--color=never') $urlScript @{ 'NO_HYPERLINK' = '1'; 'FORCE_HYPERLINK' = '1' }
if ($rHp.jsonOk -and $rHp.stderr -notmatch '\]8;;') { Ok 'NO_HYPERLINK=1 beats FORCE_HYPERLINK=1' } else { Bad 'FORCE_HYPERLINK beat NO_HYPERLINK' }

# 8. --console-encoding (#052): our own output is encoded to the requested CP
$jpScript = "let $jp = ;"
$r932 = Run-Diag 'console-cp932' @('--render-errors=always', '--color=never', '--console-encoding=cp932') $jpScript @{} 932
if ($r932.jsonOk -and $r932.stderr -match ([regex]::Escape($jp))) { Ok 'console-encoding=cp932 emits CP932 bytes' }
else { Bad "cp932 output: [$($r932.stderr)]" }
$rUtf = Run-Diag 'console-utf8' @('--render-errors=always', '--color=never', '--console-encoding=utf8') $jpScript @{} 65001
if ($rUtf.jsonOk -and $rUtf.stderr -match ([regex]::Escape($jp))) { Ok 'console-encoding=utf8 emits UTF-8 bytes' }
else { Bad "utf8 output: [$($rUtf.stderr)]" }

# 9. --eval (#060): JSON on stdout (UTF-8), frame + file:// link on stderr, stdin script
$evalDir = Join-Path $script:TestRoot 'eval'
New-Item -ItemType Directory -Force -Path $evalDir | Out-Null
$okFile = Join-Path $evalDir 'ok.js'
$badFile = Join-Path $evalDir 'bad.js'
[IO.File]::WriteAllText($okFile, "console.log('hi'); console.warn('w'); console.error('e'); 1 + 2", $script:Utf8NoBom)
[IO.File]::WriteAllText($badFile, "let a = ;", $script:Utf8NoBom)

function Run-Eval {
    param([string[]]$ArgList, [string]$Stdin = $null)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.Arguments = 'mcp ' + ($ArgList -join ' ')
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    foreach ($k in @('NO_COLOR','CLICOLOR','CLICOLOR_FORCE','FORCE_COLOR','NO_HYPERLINK','FORCE_HYPERLINK')) {
        $psi.EnvironmentVariables.Remove($k)
    }
    $p = [System.Diagnostics.Process]::Start($psi)
    if ($null -ne $Stdin) {
        $b = $script:Utf8NoBom.GetBytes($Stdin)
        $p.StandardInput.BaseStream.Write($b, 0, $b.Length)
        $p.StandardInput.BaseStream.Flush()
    }
    $p.StandardInput.Close()
    $o = $p.StandardOutput.ReadToEnd()
    $e = $p.StandardError.ReadToEnd()
    if (-not $p.WaitForExit(60000)) { try { $p.Kill() } catch {}; throw "Run-Eval timeout: $($ArgList -join ' ')" }
    return @{ out = $o; err = $e; rc = $p.ExitCode }
}
function Get-Field($obj, $name) { return $obj.PSObject.Properties[$name].Value }

$rE = Run-Eval @('--eval', $okFile)
$jE = $null; try { $jE = $rE.out | ConvertFrom-Json } catch {}
if ($rE.rc -eq 0 -and (Get-Field $jE 'return') -eq 3 -and (Get-Field $jE 'file') -eq $okFile) {
    Ok '--eval file: JSON with file and return'
} else { Bad "--eval ok rc=$($rE.rc) out=[$($rE.out)]" }

$rB = Run-Eval @('--eval', $badFile, '--render-errors=always', '--color=never', '--hyperlink=always')
if ($rB.rc -eq -1 -and $rB.err -match 'file:///' -and $rB.err -match 'bad\.js') {
    Ok '--eval error: frame links file:// path'
} else { Bad "--eval bad rc=$($rB.rc) err=[$($rB.err)]" }

$rS = Run-Eval @('--eval', '-') '1+1'
$jS = $null; try { $jS = $rS.out | ConvertFrom-Json } catch {}
if ($rS.rc -eq 0 -and (Get-Field $jS 'return') -eq 2 -and $null -eq (Get-Field $jS 'file')) {
    Ok '--eval -: stdin script, file=null'
} else { Bad "--eval stdin rc=$($rS.rc) out=[$($rS.out)]" }

$rM = Run-Eval @('--eval')
if ($rM.rc -eq -2) { Ok '--eval without value: exit -2' } else { Bad "--eval missing rc=$($rM.rc)" }

# 9b. --allow-host unspecified warning (#080): stderr only, JSON on stdout unchanged.
$rW = Run-Eval @('--eval', $okFile)
$jW = $null; try { $jW = $rW.out | ConvertFrom-Json } catch {}
$wLines = @($rW.err -split "`r?`n" | Where-Object { $_.Trim() -ne '' })
if ($rW.rc -eq 0 -and (Get-Field $jW 'return') -eq 3 -and $wLines.Count -eq 1 -and $wLines[0] -match '--allow-host') {
    Ok 'allow-host omitted: one stderr warning, stdout JSON intact'
} else { Bad "allow-host warning rc=$($rW.rc) lines=$($wLines.Count) err=[$($rW.err)] out=[$($rW.out)]" }
$rA = Run-Eval @('--allow-host', '*', '--eval', $okFile)
$jA = $null; try { $jA = $rA.out | ConvertFrom-Json } catch {}
if ($rA.rc -eq 0 -and (Get-Field $jA 'return') -eq 3 -and $rA.err.Trim() -eq '') {
    Ok 'allow-host explicit: stderr empty'
} else { Bad "allow-host explicit rc=$($rA.rc) err=[$($rA.err)] out=[$($rA.out)]" }

# 10. trailing host (#069, PsExec compatible): \\host after options/command.
function Run-Cli {
    param([string[]]$ArgList)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.Arguments = ($ArgList | ForEach-Object { if ($_ -match '[\s|&<>^]') { '"' + ($_ -replace '"','\"') + '"' } else { $_ } }) -join ' '
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    $p = [System.Diagnostics.Process]::Start($psi)
    $ot = $p.StandardOutput.ReadToEndAsync()
    $et = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit(120000)) { try { $p.Kill() } catch {}; throw "Run-Cli timeout: $($ArgList -join ' ')" }
    return @{ out = $ot.Result; err = $et.Result; rc = $p.ExitCode }
}
$rT1 = Run-Cli @('-t', '30', '-h', 'cmd', '/c', 'hostname', '\\127.0.0.1')
if ($rT1.rc -eq 0 -and $rT1.out -match ('(?m)^' + [regex]::Escape($env:COMPUTERNAME) + '\s*$')) {
    Ok 'tail host after options: -h cmd /c hostname \\127.0.0.1'
} else { Bad "tail host after options rc=$($rT1.rc) out=[$($rT1.out)] err=[$($rT1.err)]" }
$rT2 = Run-Cli @('-t', '30', '\\127.0.0.1', 'cmd', '/c', 'dir', '\\127.0.0.1\C$')
if ($rT2.rc -eq 0 -and $rT2.out -match '\\127\.0\.0\.1\\C\$') {
    Ok 'trailing UNC stays an argument: \\127.0.0.1 cmd /c dir \\127.0.0.1\C$'
} else { Bad "trailing UNC rc=$($rT2.rc) out=[$($rT2.out)] err=[$($rT2.err)]" }

# 11. child output encoding (#071/#091): auto -> CP932 bytes, raw -> child bytes.
function Run-CliRaw {
    param([string[]]$ArgList)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.Arguments = ($ArgList | ForEach-Object { if ($_ -match '[\s|&<>^]') { '"' + ($_ -replace '"','\"') + '"' } else { $_ } }) -join ' '
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $p = [System.Diagnostics.Process]::Start($psi)
    $p.StandardInput.Close()
    $ms = New-Object System.IO.MemoryStream
    $ot = $p.StandardOutput.BaseStream.CopyToAsync($ms)
    $et = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit(120000)) { try { $p.Kill() } catch {}; throw "Run-CliRaw timeout: $($ArgList -join ' ')" }
    try { [void]$ot.Wait(30000) } catch {}
    $bytes = $ms.ToArray()
    return @{ out = $bytes; err = $et.Result; rc = $p.ExitCode }
}
$jpText = [string]::Concat([char]0x65E5, [char]0x672C, [char]0x8A9E, [char]0x30C6, [char]0x30B9, [char]0x30C8)
$cp932 = [System.Text.Encoding]::GetEncoding(932)
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class PsexecRsDiagCp {
    [DllImport("kernel32.dll")] public static extern uint GetConsoleOutputCP();
}
'@
$consoleCp = [PsexecRsDiagCp]::GetConsoleOutputCP()
$encDir = Join-Path $script:TestRoot 'enc'
New-Item -ItemType Directory -Force -Path $encDir | Out-Null
$encFile = Join-Path $encDir 'cp932.txt'
$cp932Bytes = $cp932.GetBytes($jpText + "`r`n")
[IO.File]::WriteAllBytes($encFile, $cp932Bytes)
$hdr = [System.Text.Encoding]::ASCII.GetBytes("=== 127.0.0.1 ===`n")
# auto: Run-CliRaw redirects stdout, so non-TTY output is UTF-8; CP932 input is sniffed and converted.
$expChild = $script:Utf8NoBom.GetBytes($jpText + "`r`n")
$expAll = New-Object byte[] ($hdr.Length + $expChild.Length)
[Array]::Copy($hdr, 0, $expAll, 0, $hdr.Length)
[Array]::Copy($expChild, 0, $expAll, $hdr.Length, $expChild.Length)
$rA = Run-CliRaw @('--encoding', 'auto', '\\127.0.0.1', 'cmd', '/c', 'type', $encFile)
$okA = ($rA.rc -eq 0 -and $rA.out.Length -eq $expAll.Length)
if ($okA) {
    for ($i = 0; $i -lt $expAll.Length; $i++) { if ($rA.out[$i] -ne $expAll[$i]) { $okA = $false; break } }
}
if ($okA) { Ok 'non-TTY auto child output is UTF-8 (CP932 input sniffed)' }
else { Bad "auto child output cp=$consoleCp rc=$($rA.rc) got=[$([BitConverter]::ToString($rA.out))] exp=[$([BitConverter]::ToString($expAll))] err=[$($rA.err)]" }
# UTF-8 file: redirected (non-TTY) auto output is UTF-8.
$encUtf8File = Join-Path $encDir 'utf8.txt'
$utf8Bytes = $script:Utf8NoBom.GetBytes($jpText + "`r`n")
[IO.File]::WriteAllBytes($encUtf8File, $utf8Bytes)
$utf8Child = $utf8Bytes
$expUtf8All = New-Object byte[] ($hdr.Length + $utf8Child.Length)
[Array]::Copy($hdr, 0, $expUtf8All, 0, $hdr.Length)
[Array]::Copy($utf8Child, 0, $expUtf8All, $hdr.Length, $utf8Child.Length)
$rAU = Run-CliRaw @('--encoding', 'auto', '\\127.0.0.1', 'cmd', '/c', 'type', $encUtf8File)
$okAU = ($rAU.rc -eq 0 -and $rAU.out.Length -eq $expUtf8All.Length)
if ($okAU) {
    for ($i = 0; $i -lt $expUtf8All.Length; $i++) { if ($rAU.out[$i] -ne $expUtf8All[$i]) { $okAU = $false; break } }
}
if ($okAU) { Ok 'non-TTY auto child UTF-8 output stays UTF-8' }
else { Bad "auto child UTF-8 cp=$consoleCp rc=$($rAU.rc) got=[$([BitConverter]::ToString($rAU.out))] exp=[$([BitConverter]::ToString($expUtf8All))] err=[$($rAU.err)]" }
# raw: always child raw bytes (CP932 file) regardless of console CP.
$expRaw = New-Object byte[] ($hdr.Length + $cp932Bytes.Length)
[Array]::Copy($hdr, 0, $expRaw, 0, $hdr.Length)
[Array]::Copy($cp932Bytes, 0, $expRaw, $hdr.Length, $cp932Bytes.Length)
$rR = Run-CliRaw @('--encoding', 'raw', '\\127.0.0.1', 'cmd', '/c', 'type', $encFile)
$okR = ($rR.rc -eq 0 -and $rR.out.Length -eq $expRaw.Length)
if ($okR) {
    for ($i = 0; $i -lt $expRaw.Length; $i++) { if ($rR.out[$i] -ne $expRaw[$i]) { $okR = $false; break } }
}
if ($okR) { Ok 'raw child output equals child raw CP932 bytes' }
else { Bad "raw child output rc=$($rR.rc) got=[$([BitConverter]::ToString($rR.out))] exp=[$([BitConverter]::ToString($expRaw))] err=[$($rR.err)]" }
Remove-Item -Recurse -Force -Path $encDir -ErrorAction SilentlyContinue
$rU = Run-CliRaw @('--bogus-option', 'cmd')
if ($rU.rc -eq -2 -and $rU.err -match 'unknown option: --bogus-option') { Ok 'unknown option exits -2' }
else { Bad "unknown option rc=$($rU.rc) err=[$($rU.err)]" }

# 12. quoted arguments (#073): spaces in arguments survive the remote command line.
$quoteDir = Join-Path $script:TestRoot 'diag quote'
New-Item -ItemType Directory -Force -Path $quoteDir | Out-Null
[IO.File]::WriteAllText((Join-Path $quoteDir 'marker_073.txt'), 'marker', $script:Utf8NoBom)
$quoteScript = Join-Path $quoteDir 'quote test 073.ps1'
[IO.File]::WriteAllText($quoteScript, "Write-Output 'QUOTE_ARG_OK_073'", $script:Utf8NoBom)

$rQ1 = Run-Cli @('--console-encoding', 'utf8', '-t', '30', '\\127.0.0.1', 'cmd', '/c', 'dir', '/b', $quoteDir)
if ($rQ1.rc -eq 0 -and $rQ1.out -match 'marker_073\.txt') {
    Ok 'cmd argument with spaces is preserved: dir /b "<dir with space>"'
} else { Bad "cmd quoted arg rc=$($rQ1.rc) out=[$($rQ1.out)] err=[$($rQ1.err)]" }

$rQ2 = Run-Cli @('--console-encoding', 'utf8', '-t', '30', '\\127.0.0.1', 'powershell', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $quoteScript)
if ($rQ2.rc -eq 0 -and $rQ2.out -match 'QUOTE_ARG_OK_073') {
    Ok 'powershell -File argument with spaces is preserved'
} else { Bad "powershell quoted -File rc=$($rQ2.rc) out=[$($rQ2.out)] err=[$($rQ2.err)]" }

Remove-Item -Recurse -Force -Path $quoteDir -ErrorAction SilentlyContinue

# 13. -l -i deny-only check (#075): if Administrators is not deny-only, warn.
$rL = Run-CliRaw @('--encoding', 'cp932', '--console-encoding', 'utf8', '-t', '30', '\\127.0.0.1', '-l', '-i', 'cmd', '/c', 'whoami', '/groups')
$lOut = [Text.Encoding]::GetEncoding(932).GetString($rL.out)
$lAdmin = ($lOut -split "`r?`n" | Where-Object { $_ -match 'S-1-5-32-544' } | Select-Object -First 1)
$denyWord = -join ([char[]](0x62D2, 0x5426, 0x306E, 0x307F)) # 拒否のみ
$adminAbsent = ($null -eq $lAdmin)
$adminDenyOnly = (-not $adminAbsent) -and (($lAdmin -match 'deny only') -or ($lAdmin.Contains($denyWord)))
$lWarn = $rL.err -match '\[!\] -l: .*deny-only'
if ($rL.rc -eq 0 -and ($adminAbsent -or $adminDenyOnly) -and -not $lWarn) {
    Ok '-l -i: Administrators deny-only/absent, no warning'
} elseif ($rL.rc -eq 0 -and -not $adminDenyOnly -and $lWarn) {
    Ok '-l -i: Administrators not deny-only, warning emitted'
} else {
    Bad "-l -i invariant rc=$($rL.rc) denyOnly=$adminDenyOnly warn=$lWarn out=[$lOut] err=[$($rL.err)]"
}
if ($rL.rc -eq 0 -and $adminDenyOnly) {
    if (-not $lWarn) { Ok 'non-elevated console: -l -i emits no false warning' }
    else { Bad '-l -i emitted false warning for deny-only Administrators' }
}

# 14. -d regression (#077): detached child must survive after the client exits.
# The client does not pass -parent for -d, so the service watchdog is not armed.
$detachMarker = Join-Path $script:TestRoot 'detach_077.txt'
$detachScript = Join-Path $script:TestRoot 'detach_077.cmd'
Remove-Item $detachMarker -Force -ErrorAction SilentlyContinue
$detachBody = "@ping -n 11 127.0.0.1 >nul`r`n@echo alive > `"$detachMarker`"`r`n"
[IO.File]::WriteAllText($detachScript, $detachBody, [System.Text.Encoding]::ASCII)
$beforeDetachSvc = @(Get-CimInstance Win32_Service -ErrorAction SilentlyContinue | Where-Object { $_.Name -like 'psexec_rs_d_*' } | ForEach-Object { $_.Name })
$rD = Run-Cli @('-d', '-t', '30', '\\127.0.0.1', 'cmd', '/c', $detachScript)
$detachSvc = @()
$detachExe = @()
if ($rD.rc -eq 0) {
    $detachSvc = @(Get-CimInstance Win32_Service -ErrorAction SilentlyContinue | Where-Object { $_.Name -like 'psexec_rs_d_*' -and $beforeDetachSvc -notcontains $_.Name })
    foreach ($svc in $detachSvc) {
        $pm = [regex]::Match([string]$svc.PathName, '^"([^"]+)"')
        if ($pm.Success) { $detachExe += $pm.Groups[1].Value }
    }
    $deadline = (Get-Date).AddSeconds(20)
    while ((Get-Date) -lt $deadline -and -not (Test-Path $detachMarker)) {
        Start-Sleep -Milliseconds 500
    }
    if (Test-Path $detachMarker) {
        Ok '-d child survives client exit >10s'
    } else {
        Bad '-d child was killed after client exit'
    }
    $clean = $false
    $seen = $detachSvc.Count
    $cleanDeadline = (Get-Date).AddSeconds(15)
    while ((Get-Date) -lt $cleanDeadline) {
        $leftSvc = @($detachSvc | Where-Object { Get-Service -Name $_.Name -ErrorAction SilentlyContinue })
        $leftExe = @($detachExe | Where-Object { Test-Path -LiteralPath $_ })
        if ($leftSvc.Count -eq 0 -and $leftExe.Count -eq 0) { $clean = $true; break }
        Start-Sleep -Milliseconds 500
    }
    if ($seen -gt 0 -and $clean) {
        Ok '-d detached service and exe are cleaned up after child exit'
    } else {
        Bad "-d detached cleanup seen=$seen clean=$clean svc=[$((@($detachSvc | ForEach-Object { $_.Name }) -join ','))]"
    }
    Start-Sleep -Seconds 2
} else {
    Bad "-d launch rc=$($rD.rc) err=[$($rD.err)]"
}
Remove-Item $detachMarker -Force -ErrorAction SilentlyContinue
Remove-Item $detachScript -Force -ErrorAction SilentlyContinue

# 15. -c reuse hash check (#097): same-size corrupted remote file is recopied.
$reuseDir = Join-Path $script:TestRoot 'reuse'
New-Item -ItemType Directory -Force -Path $reuseDir | Out-Null
$reuseLocal = Join-Path $reuseDir 'reuse_hostname.exe'
Copy-Item -LiteralPath 'C:\Windows\System32\hostname.exe' -Destination $reuseLocal -Force
$rDry = Run-Cli @('--dry-run', '-c', '-t', '30', '\\127.0.0.1', $reuseLocal)
$mName = [regex]::Match($rDry.out, 'copy_remote: C:\\WINDOWS\\(psexec_rs_[0-9a-f]+_reuse_hostname\.exe)')
if ($mName.Success) {
    $remoteName = $mName.Groups[1].Value
    $remoteAdmin = '\\127.0.0.1\ADMIN$\' + $remoteName
    $size = (Get-Item -LiteralPath $reuseLocal).Length
    [IO.File]::WriteAllBytes($remoteAdmin, (New-Object byte[] $size))
    $rC = Run-Cli @('--log-level', 'info', '-c', '-t', '30', '\\127.0.0.1', $reuseLocal)
    $okOut = $rC.out -match ('(?m)^' + [regex]::Escape($env:COMPUTERNAME) + '\s*$')
    if ($rC.rc -eq 0 -and $okOut -and $rC.err -match 'hash mismatch on reuse') {
        Ok '-c reuse detects hash mismatch and recopies'
    } else {
        Bad "-c reuse rc=$($rC.rc) out=[$($rC.out)] err=[$($rC.err)]"
    }
    Remove-Item -LiteralPath $remoteAdmin -Force -ErrorAction SilentlyContinue
} else {
    Bad "dry-run copy_remote not found: [$($rDry.out)] err=[$($rDry.err)]"
}
Remove-Item -Recurse -Force -Path $reuseDir -ErrorAction SilentlyContinue

# 16. self-delete escaping % (#101): -c app filename containing % is cleaned up.
$pctDir = Join-Path $script:TestRoot 'pct'
New-Item -ItemType Directory -Force -Path $pctDir | Out-Null
$pctLocal = Join-Path $pctDir 'pct_%TEMP%_hostname.exe'
Copy-Item -LiteralPath 'C:\Windows\System32\hostname.exe' -Destination $pctLocal -Force
$rDryP = Run-Cli @('--dry-run', '-c', '-t', '30', '\\127.0.0.1', $pctLocal)
$mP = [regex]::Match($rDryP.out, 'copy_remote: C:\\WINDOWS\\(psexec_rs_[0-9a-f]+_pct_%TEMP%_hostname\.exe)')
if ($mP.Success) {
    $remoteP = '\\127.0.0.1\ADMIN$\' + $mP.Groups[1].Value
    $rP = Run-Cli @('-c', '-t', '30', '\\127.0.0.1', $pctLocal)
    $deadline = (Get-Date).AddSeconds(15)
    while ((Get-Date) -lt $deadline -and (Test-Path -LiteralPath $remoteP)) { Start-Sleep -Milliseconds 500 }
    $okPOut = $rP.out -match ('(?m)^' + [regex]::Escape($env:COMPUTERNAME) + '\s*$')
    if ($rP.rc -eq 0 -and $okPOut -and -not (Test-Path -LiteralPath $remoteP)) {
        Ok 'self-delete helper escapes % in app filename'
    } else {
        Bad "self-delete percent rc=$($rP.rc) exists=$(Test-Path -LiteralPath $remoteP) out=[$($rP.out)] err=[$($rP.err)]"
    }
    Remove-Item -LiteralPath $remoteP -Force -ErrorAction SilentlyContinue
} else {
    Bad "dry-run percent copy_remote not found: [$($rDryP.out)] err=[$($rDryP.err)]"
}
Remove-Item -Recurse -Force -Path $pctDir -ErrorAction SilentlyContinue

# 17. -stdout redirect writes child bytes exactly (no re-encoding, byte-for-byte).
$outDir = Join-Path $script:TestRoot 'stdout'
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$binSrc = Join-Path $outDir 'bytes.txt'
$binDst = Join-Path $outDir 'child.out'
$binBytes = [byte[]](0x83,0x65,0x83,0x58,0x83,0x67,0x0d,0x0a,0x5c,0x7e,0x81,0x40)
[IO.File]::WriteAllBytes($binSrc, $binBytes)
$rSo = Run-CliRaw @('--encoding', 'auto', '-t', '30', '-stdout', $binDst, '\\127.0.0.1', 'cmd', '/c', 'type', $binSrc)
$gotBytes = if (Test-Path -LiteralPath $binDst) { [IO.File]::ReadAllBytes($binDst) } else { @() }
$okSo = ($rSo.rc -eq 0 -and $gotBytes.Length -eq $binBytes.Length)
if ($okSo) {
    for ($i = 0; $i -lt $binBytes.Length; $i++) { if ($gotBytes[$i] -ne $binBytes[$i]) { $okSo = $false; break } }
}
if ($okSo) { Ok '-stdout writes child bytes exactly (raw byte match)' }
else { Bad "-stdout bytes rc=$($rSo.rc) got=[$([BitConverter]::ToString($gotBytes))] exp=[$([BitConverter]::ToString($binBytes))] err=[$($rSo.err)]" }
Remove-Item -Recurse -Force -Path $outDir -ErrorAction SilentlyContinue

# 17b. --parallel non-TTY error message is UTF-8 (same as non-TTY child output).
$rPar = Run-Cli @('--parallel', '2', '\\127.0.0.1,127.0.0.1', '-w', 'C:\Windows\win.ini', '-t', '30', 'cmd', '/c', 'echo', 'x')
$parErr = [string]$rPar.err
$workDirWord = -join ([char[]](0x4F5C, 0x696D, 0x30C7, 0x30A3, 0x30EC, 0x30AF, 0x30C8, 0x30EA))
if ($rPar.rc -eq -9 -and $parErr.Contains($workDirWord) -and $parErr -match '-w:') {
    Ok 'parallel non-TTY error message is UTF-8'
} else {
    Bad "parallel non-TTY stderr rc=$($rPar.rc) err=[$parErr]"
}

# 19. local stdin EOF must be propagated to the remote child (it must not wait until -t).
$psiIn = New-Object System.Diagnostics.ProcessStartInfo
$psiIn.FileName = $Exe
$psiIn.Arguments = '\\127.0.0.1 -t 5 cmd /c findstr x'
$psiIn.UseShellExecute = $false
$psiIn.RedirectStandardInput = $true
$psiIn.RedirectStandardOutput = $true
$psiIn.RedirectStandardError = $true
$psiIn.StandardOutputEncoding = [System.Text.Encoding]::UTF8
$psiIn.StandardErrorEncoding = [System.Text.Encoding]::UTF8
$pIn = [System.Diagnostics.Process]::Start($psiIn)
$pIn.StandardInput.Close()
$otIn = $pIn.StandardOutput.ReadToEndAsync()
$etIn = $pIn.StandardError.ReadToEndAsync()
$doneIn = $pIn.WaitForExit(30000)
if (-not $doneIn) { try { $pIn.Kill() } catch {} }
if ($doneIn -and $pIn.ExitCode -ne -10) {
    Ok "remote child receives stdin EOF (rc=$($pIn.ExitCode))"
} else {
    Bad "remote stdin EOF done=$doneIn rc=$($pIn.ExitCode) out=[$($otIn.Result)] err=[$($etIn.Result)]"
}

# 18. two clients in parallel to the same host must not collide (service/exe/known).
function Start-ParallelCli([string]$tag) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    $psi.Arguments = '\\127.0.0.1 -t 30 cmd /c echo ' + $tag
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    $p = [System.Diagnostics.Process]::Start($psi)
    $ot = $p.StandardOutput.ReadToEndAsync()
    $et = $p.StandardError.ReadToEndAsync()
    return @{ p = $p; ot = $ot; et = $et }
}
$x1 = Start-ParallelCli 'par1'
$x2 = Start-ParallelCli 'par2'
$done1 = $x1.p.WaitForExit(120000)
$done2 = $x2.p.WaitForExit(120000)
if (-not $done1) { try { $x1.p.Kill() } catch {} }
if (-not $done2) { try { $x2.p.Kill() } catch {} }
$po1 = if ($done1) { $x1.ot.Result } else { '' }
$po2 = if ($done2) { $x2.ot.Result } else { '' }
if ($done1 -and $done2 -and $x1.p.ExitCode -eq 0 -and $x2.p.ExitCode -eq 0 -and $po1 -match 'par1' -and $po2 -match 'par2') {
    Ok 'two clients in parallel to the same host both succeed'
} else {
    Bad "parallel same host done=$done1/$done2 rc=$($x1.p.ExitCode)/$($x2.p.ExitCode) out1=[$po1] err1=[$($x1.et.Result)] out2=[$po2] err2=[$($x2.et.Result)]"
}

Remove-Item -Recurse -Force -Path $script:TestRoot -ErrorAction SilentlyContinue

Write-Host '----'
if ($fail -gt 0) {
    Write-Host "FAILURES: $fail (pass $pass)" -ForegroundColor Red
    exit 1
}
Write-Host "ALL OK (pass $pass)" -ForegroundColor Green
exit 0
