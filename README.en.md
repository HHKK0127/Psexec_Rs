# Psexec_rs

English | [日本語](README.md)

A Rust implementation of a Windows remote execution tool aiming for CLI compatibility with PsExec.

It sends a command to a target machine using `\\host` syntax, registers a temporary service over SMB, runs the command, and relays standard I/O through named pipes. It is a single executable that acts as both client and service.

The scope verified on real machines and the remaining untested items are summarized in [`docs/VERIFICATION.md`](docs/VERIFICATION.md) (Japanese).

![Rust](https://img.shields.io/badge/Rust-1.93.1-red)
![Platform](https://img.shields.io/badge/Platform-Windows%20x64-blue)
![Status](https://img.shields.io/badge/Status-1.1.5-blue)
![License](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-green)

## Implementation status

**v1.1.5 has been released. This table is updated so that the README stays in sync with the implementation.**

| Feature | Status |
|---|---|
| Remote execution via `\\host cmd` | Implemented |
| Trailing host recognition (`... cmd ... \\host`, PsExec compatible) | Implemented |
| Local execution when no host is given | Implemented |
| `-service` mode (service body) | Implemented |
| stdio relay over 4 named pipes (1 control + 3 stdio) | Implemented |
| Caller SID verification | Implemented |
| `-s` (run as SYSTEM; with `-i`, SYSTEM in the target session) | Implemented |
| `-u` / `-p` (authentication) | Implemented |
| `-p@` / `-p@d` (password file) | Implemented |
| Prompt input when `-p` is omitted (echo suppressed) | Implemented |
| `-w` (working directory) | Implemented |
| `-e` (do not load profile) | Implemented |
| `-env VAR=VALUE` (override child environment variables; repeatable) | Implemented |
| `-stdin` / `-stdout` / `-stderr file` (redirect stdio to/from local files) | Implemented |
| `-d` (start without waiting; service stays until the child exits) | Implemented |
| `-t` (timeout) | Implemented |
| `-n` (TCP 445 pre-probe + pipe connection timeout) | Implemented |
| Child exit code propagation | Implemented |
| Stopping the child process tree with Ctrl-C | Implemented |
| Removing the service and remote exe on normal/error exit | Implemented |
| Service detection and exe self-deletion when the client is killed | Implemented |
| `-c` / `-f` / `-v` (file transfer) | Implemented |
| `-i` (interactive session; defaults to the console session; shows the child console window) | Implemented |
| `-a` (CPU affinity) | Implemented |
| `-<priority>` (priority) | Implemented |
| `-x` (display on the Winlogon desktop) | Implemented |
| `-r <name>` (specify the service name) | Implemented |
| `-h` / `-elevated` (run with the linked elevated token) | Implemented |
| `-l` (restricted token + low integrity) | Implemented |
| `-background` (background mode) | Implemented |
| `-accepteula` / `-nobanner` (parsed and ignored) | Implemented |
| `@file` / `\\a,b,c` (multiple hosts, serial) | Implemented |
| `\\*` (enumerate all hosts) | Implemented |
| `cred` subcommand (Credential Manager set / del / list) | Implemented |
| `--profile` (password from Credential Manager) | Implemented |
| `--encoding` (decode child output: `auto` / `utf8` / `cp932` / `sjis` / `raw`) | Implemented |
| `--console-encoding` (encoding of psexec_rs's own local output) | Implemented |
| `--hyperlink` (turn http(s) URLs in stderr error frames into OSC 8 links) | Implemented |
| `--log-level` / `--debug` / `--log-file` / `--log-append` / `--log-max-bytes` | Implemented |
| Rejecting unknown `-` / `--` options with `unknown option:` (`-2`) | Implemented |
| `--parallel N` (parallel host execution, 1–16) | Implemented |
| `--dry-run` (show the resolved plan without connecting) | Implemented |
| `-13` (detect non-elevated before connecting) | Implemented |
| `-c` integrity check (verify size and SHA-256 after copy) | Implemented |
| `mcp` (MCP server, JSON-RPC over stdio) | Implemented |
| `mcp --eval` (run a script once without an MCP client) | Implemented |
| Code Mode (`execute` tool: one script synchronously calls `psexec.run` / `runAll` / `hosts`) | Implemented |
| Progress bar for `psexec.runAll` (stderr TTY only; suppressed by `--no-progress` / `NO_PROGRESS` / `TERM=dumb`) | Implemented |

The old MCP prototype (based on `rmcp` / `schemars`) and the Win32 implementation from the `windows` crate era are kept in `docs/removed/` (the current `mcp` is a self-contained implementation that depends on no external crate).

### What this is not

- Not a GUI tool (CLI only)
- Not a replacement for Impacket (WMI / atexec / dcomexec / Pass-the-Hash are not supported)

## Usage

```
psexec_rs \\computer[,computer2[,...] | @file | *]
          [-u user [-p psswd | -p@ file[-d] | --profile name]]
          [-n s] [-s|-e] [-x] [-i [session]] [-h | -l | -background]
          [-c [-f|-v]] [-w directory] [-env VAR=VALUE] [-stdin file]
          [-stdout file] [-stderr file] [-d] [-t secs] [-r name]
          [-<priority>] [-a n,n,...]
          [--encoding auto|utf8|cp932|sjis|raw]
          [--console-encoding auto|utf8|cp932|raw]
          [--hyperlink auto|always|never]
          [--log-level error|warn|info|debug|trace]
          [--log-file path] [--log-append] [--log-max-bytes n]
          [--parallel n] [--dry-run]
          cmd [arguments] [\\computer[,computer2[,...]]]
```

The host may be placed either first or last (PsExec compatible). Excluding option values, the first
token starting with `\\` is treated as the host
(e.g. `psexec_rs -u user -p pass -h cmd /c hostname \\srv01`).

Side effect: if no host is specified and a leading token is a UNC path, it is consumed as the host
(same behavior as PsExec). For a local run that needs a UNC argument, specify `\\127.0.0.1` explicitly
or use `-w`.

### Output encoding and terminal rendering

- `--encoding auto|utf8|cp932|sjis|raw` (default `auto`): how to decode the **child's stdout / stderr**. `auto` checks UTF-8 validity per stream. Even when the console output code page (`GetConsoleOutputCP`) is not 65001, ASCII passes through and the first non-ASCII byte starts strict UTF-8 validation; valid multibyte text is decoded as UTF-8 and re-encoded to the console code page, while invalid bytes pass through as the console code page (on a CP932 console, CP932 passes straight through). For 65001 (or when there is no console, e.g. a pipe), it still sniffs the stream and converts CP932 to UTF-8. The decision is fixed per stream and settles after 64KB if still undecided. `raw` passes bytes through untouched. Because `auto` can interpret a byte sequence such as `E3 81 82` near the start as UTF-8 "あ", use `--encoding cp932` when the stream is known to be CP932
- `--console-encoding auto|utf8|cp932|raw` (default `auto`): the encoding for **psexec_rs's own** terminal messages and frames. `auto` uses `GetConsoleOutputCP` when stderr is a console (65001→utf8 / 932→cp932 / other→raw), and utf8 when redirected. When `--encoding raw` is set it is ignored and output passes through, to avoid double conversion
- `--hyperlink auto|always|never` (default `auto`): turns http(s) URLs in stderr error frames into OSC 8 hyperlinks. Precedence: explicit flag > `NO_HYPERLINK` (non-empty) > `FORCE_HYPERLINK` (non-empty and not `0`) > TTY and terminal capability (`WT_SESSION` / `KITTY_WINDOW_ID` / `VTE_VERSION>=5000` / known `TERM_PROGRAM`). conhost is treated as unsupported

### Environment variables and I/O redirection

- `-env VAR=VALUE` (repeatable): overrides environment variables for the child process. Keys are matched case-insensitively and replace existing values, or are appended if missing. Works for both local and remote execution; the MCP `env` argument uses the same path
- `-stdin file` / `-stdout file` / `-stderr file`: connects child stdio to local files on the client. `-stdout` / `-stderr` write the child's raw bytes as-is (not transformed by `--encoding` for the console). With a remote `-d` they are ignored with a warning; with multiple hosts they are rejected with `-2`

### Examples

```bat
:: One-shot execution
psexec_rs \\srv01 cmd /c whoami

:: Run as SYSTEM
psexec_rs \\srv01 -s cmd /c whoami

:: Read credentials from a file (deleted after reading)
psexec_rs \\srv01 -u DOMAIN\svcadmin -p@d pass.txt ipconfig /all

:: Interactive shell with a working directory
psexec_rs \\srv01 -w C:\Temp cmd

:: Distribute and run a local exe
psexec_rs \\srv01 -c -f .\tool.exe

:: The host can also be placed last (PsExec compatible)
psexec_rs -t 30 -h cmd /c hostname \\srv01

:: Start without waiting (service stays until the child exits)
psexec_rs \\srv01 -d -s notepad.exe

:: Launch a GUI on the console user's desktop
psexec_rs \\srv01 -d -i winver.exe

:: Terminate after 60 seconds
psexec_rs \\srv01 -t 60 cmd /c ping -n 100 127.0.0.1

:: Run with the administrator's elevated token (UAC linked token)
psexec_rs \\srv01 -u DOMAIN\admin -p pass -h cmd /c whoami /groups

:: Run with a restricted token (low integrity)
psexec_rs \\srv01 -l cmd /c whoami /priv

:: Pin the service name
psexec_rs \\srv01 -r mysvc cmd /c whoami

:: Pass child output through as raw bytes
psexec_rs \\srv01 --encoding raw cmd /c type file.txt

:: Pin local output to CP932 (unrelated to child output decoding)
psexec_rs \\srv01 --console-encoding cp932 cmd /c dir

:: Run an MCP script once from the CLI
psexec_rs mcp --eval script.js
```

### Exit codes

The child's exit code is returned as-is. Errors from the tool itself are negative. `-d` returns `0` once startup has been confirmed (for local execution, once the child process has been spawned).

| Value | Meaning |
|---|---|
| -1 | Internal error |
| -2 | Argument error |
| -3 | Local spawn failure |
| -4 | ADMIN$ copy failure |
| -5 | Connection timeout |
| -6 | Service registration/start failure (including `StartServiceW` failure) |
| -7 | Cannot communicate with the service |
| -8 | Application copy failure |
| -9 | Remote spawn failure |
| -10 | Timeout exceeded (`-t`) |
| -11 | Interrupted by Ctrl-C |
| -12 | Authentication failure (bad credentials / service logon failure) |
| -13 | Not elevated (detected before connecting; run as administrator) |
| -14 | Cut off by MCP `timeout_sec` (distinct from `-10`; partial output retained) |

On `StartServiceW` failure, an error-level line `[!] <host>: StartServiceW: <msg> (service=<name> exe=<remote path>)` is emitted. For 1053, one additional error-level hint line is emitted depending on whether the exe exists (see [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) for details, in Japanese).

## MCP server

`psexec_rs mcp` starts an MCP server. It exposes three tools: `psexec_run` (remote execution), `psexec_list_hosts` (`\\*` enumeration), and `execute` (Code Mode: one JavaScript script synchronously calls `psexec.run` / `psexec.limits` / `psexec.runAll` / `psexec.hosts`). To keep passwords out of argv, register them in Credential Manager and pass `--profile`. **Start the MCP client as administrator** (when not elevated, `psexec_run` / `execute` do not spawn children and return `isError`).

**Code Mode is not a sandbox.** JavaScript cannot touch the filesystem or network, but `psexec.run` performs SMB remote execution on any host matching `--allow-host`. The security boundary is only the allowlist.

```powershell
psexec_rs cred set srv01           # Register a password (prompted)
psexec_rs mcp --allow-host "srv*"  # Start the server (JSON-RPC over stdio)
```

- `--allow-host <glob>` is optional. **If omitted, all hosts are allowed.** `*` and `?` are supported and matching is case-insensitive. It can be repeated (any match allows). Disallowed hosts are not executed and return `isError`
- `mcp --eval <file>` / `mcp --eval -` runs a script once without an MCP client and prints the same JSON shape as `execute` to stdout (**always UTF-8**, exempt from `--console-encoding`). Exit codes: success `0` / timeout `-14` / arguments or `too_large` `-2` / other JS error `-1`
- `psexec.runAll` shows a progress bar when stderr is a TTY and there are at least 2 hosts (ASCII only). It is suppressed by `--no-progress`, `NO_PROGRESS` (non-empty), and `TERM=dumb`, and is never emitted on pipes or redirections

Example `execute` script (the last expression becomes `return`; results are also collected in `results`):

```js
const r = psexec.run({ host: "127.0.0.1", command: "cmd", args: ["/c", "hostname"] });
({ ok: r.ok, exit: r.exitCode, out: r.stdout });
```

To target a whole domain, enumerate with `psexec.hosts()` and pass its `hosts` to `psexec.runAll(h.hosts, {...})` (requires a DC; enumeration is not filtered by the allowlist, so filtering is `runAll`'s responsibility). `runAll`'s `parallel` is 1–16 (default 1).

Default JS limits are 30 seconds per interval (reset on each host call), 6 minutes total, 64 MiB memory, 1000 log entries, 1 MiB return value, and 4 MiB response; these can be changed with `--mcp-*` (`--mcp-js-time-limit` / `--mcp-time-limit` / `--mcp-max-response`, etc.) and `execute.timeout_sec` (overall budget). See [docs/MCP.md](docs/MCP.md) (Japanese) for client configuration, API, the closed set of `code` values, and exit codes.

### Diagnostic rendering and logging (stderr / log file)

`psexec_rs mcp` can render `execute` syntax errors and runtime exceptions as framed output on stderr (`auto` draws only when stderr is a TTY). It writes the JSON response first, then draws, keeping stdout reserved for JSON-RPC. Frame rendering is an `mcp` feature. `--console-encoding` and logging work for both the CLI and `mcp`; `--hyperlink` applies to error frames in `mcp` (`execute` / `--eval`).

| Flag | Default | Meaning |
|---|---|---|
| `--render-errors=auto\|always\|never` | `auto` | Frame rendering on stderr (`auto` only on TTY; `mcp`) |
| `--color=auto\|always\|never` | `auto` | Color (`NO_COLOR` (non-empty) > `CLICOLOR_FORCE` / `FORCE_COLOR` (non-empty and not `0`) > `CLICOLOR=0` > TTY; `auto` respects env vars, only `always` / `never` / `--no-color` override; `mcp`) |
| `--hyperlink auto\|always\|never` | `auto` | Turn http(s) URLs in stderr error frames into OSC 8 links (`mcp`) |
| `--console-encoding auto\|utf8\|cp932\|raw` | `auto` | Encoding of psexec_rs's own local output (distinct from child `--encoding`; CLI / `mcp`) |
| `--log-level=error\|warn\|info\|debug\|trace` | `warn` | Log verbosity (`--debug` is an alias for `debug`; `PSEXEC_RS_TRACE=1` means `trace`) |
| `--log-file <path>` | unset (stderr) | Write logs to a file (truncated per run; `--log-append` appends; `--log-max-bytes` default 8 MiB) |
| `--no-color` | | Alias for `--color=never` (`mcp`) |
| `--ascii` | off | Use ASCII borders (Unicode by default; `mcp`) |
| `--width N` | stderr terminal width (120 if unknown, min 40) | Maximum frame display width (`mcp`) |
| `--context-lines N` | `1` | Show N lines of context before/after the error line (caret line still shown at `0`; `mcp`) |
| `--no-progress` | off | Do not show the `psexec.runAll` progress bar (`mcp`) |

Error JSON includes an ASCII-gutter `codeFrame`, and adds `codeFrameAnsi` (with ANSI) only when `ansi: true` is passed to `execute`.

`mcp` and `cred` are reserved words. To run a local program with the same name, specify it by path, e.g. `.\mcp`.

## Requirements

**Client**

- Windows 10 / 11 (x64)
- Run as administrator (for ADMIN$ writes and SCM access)
- Rust 1.93.1 (pinned by `rust-toolchain.toml`, when building)

**Target**

- Windows Server 2016 or later, or Windows 10 / 11 (x64)
- ADMIN$ share reachable
- Domain administrator or local administrator rights on the target
- Remote Registry service running

x64 only. It cannot be deployed to x86 targets.

## Build

```bat
cargo build --release
:: Output: target\release\psexec_rs.exe
```

- The default build includes MCP / Code Mode. For a CLI-only binary without MCP, run `cargo build --release --no-default-features` (this drops `rquickjs` and the QuickJS C build, so `cl.exe` is not needed; running `mcp` exits with `-2` and a notice)
- Visual Studio Build Tools with the "Desktop development with C++" workload (`cl.exe`) are required for the default build (Code Mode's QuickJS is built from C)
- The first build only needs access to crates.io

The binary is unsigned, so SmartScreen warns on first run. GitHub Releases provides `psexec_rs.exe` and `SHA256SUMS.txt`; verify the hash before running (or build it yourself with `cargo build --release`).

## How it works

1. Copy itself to `\\host\ADMIN$` (and the target files when `-c` is used)
2. Register and start a temporary service in the target's SCM (marked for deletion right after start, so it disappears on stop)
3. The service creates 4 named pipes (1 control + stdin / stdout / stderr)
4. The client connects and sends the execution settings. The service verifies the SID of the caller token
5. The service assigns the child process to a kill-on-close job, starts it with `CreateProcessW`, and relays stdio
6. Return the exit code, stop the child process tree, and stop the service
7. The service uses a detached helper to delete itself and the transferred files

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) (Japanese) for the detailed design.

## Module layout

```
src/
├── main.rs        Entry point and mode dispatch
├── lib.rs         Library exports and module declarations
├── cli.rs         Argument parser (module declarations and types)
├── cli/           Parser split (parse.rs / options.rs / help.rs / tests.rs)
├── settings.rs    Execution settings
├── error.rs       Error types and exit codes
├── consts.rs      Constants
├── proto.rs       Message definitions and obfuscation
├── encoding.rs    Child output decoding (auto detection)
├── terminal.rs    Local output encoding, VT, hyperlinks
├── log.rs         Logging (--log-level / --log-file)
├── diag.rs        MCP error frame rendering
├── progress.rs    runAll progress bar
├── win.rs         Win32 helpers
├── share.rs       ADMIN$ placement and UNC conversion
├── scm.rs         Service registration, start, delete, orphan sweep
├── pipes.rs       Named pipes
├── client.rs      Client-side execution flow (module declarations and shared utilities)
├── client/        Flow split (run.rs / run_host.rs / relay.rs / sweep.rs / enumerate.rs)
├── cred.rs        Credential Manager set / del / list
├── codemode.rs    Shared Code Mode types (Deadline / JsError)
├── mcp.rs         MCP server (JSON-RPC over stdio) and --eval
├── jsengine.rs    Code Mode JS engine (QuickJS)
└── agent/         Service side
    ├── mod.rs     Dispatcher and body
    ├── spawn.rs   Process creation, stdio relay, self-deletion
    ├── token.rs   Caller verification and tokens
    ├── job.rs     Job object
    ├── session.rs Sessions
    └── pending.rs PendingFileRenameOperations cleanup
```

Win32 calls are confined to `win.rs` / `share.rs` / `scm.rs` / `pipes.rs` / `client.rs` / `agent/*`.

## Security notes

- **Unsigned binary.** Code signing is recommended before distribution
- `-p` is visible in the process list. Prefer `-p@` / `-p@d`, or the prompt when `-p` is omitted
- Credentials are passed via `CreateServiceW`'s `lpPassword`, so they do not appear in `sc qc`
- Passwords are held in `Zeroizing<String>`, and the wide buffer for `lpPassword` is zeroed after use
- Pipe DACLs are restricted to SYSTEM and Administrators, and the SID is verified after connecting
- On each run the service writes a one-time authentication key to a protected directory and authenticates the control pipe and output streams with a nonce handshake. A fake pipe server cannot receive SETTINGS or forge output or exit codes
- The service runs as `LocalSystem` by default. Assume that **a SYSTEM shell is temporarily available on the target**
- Even with `-i`, the service runs as `LocalSystem`; only the child uses the console user's token
- The service and remote exe are removed on normal exit, error exit, Ctrl-C, and forced client termination

### About message obfuscation

Message bodies are obfuscated with 4-byte XOR. **This is not encryption.** The XOR key is appended in plaintext at the start of each message, so anyone who knows the key can decrypt it. Its only purpose is to avoid plaintext string matches; it provides **no confidentiality**.

## Troubleshooting

Common symptoms and solutions are collected in [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) (Japanese). Typical examples:

- If AutoRun (Clink, etc.) pollutes output, use `cmd /d /c ...`
- Store app versions of `notepad` / `calc` do not start even with `-i`
- `-i` runs with the console user's token; it does not work with the `-u` user
- `-c` defaults to "reuse the remote file if a same-named one exists". Use `-v` or `-f` to update it
- If Japanese output looks garbled, check the console code page and the relationship between `--encoding` and `--console-encoding`

## Known limitations

- WMI / Task Scheduler / DCOM execution methods are not supported
- Pass-the-Hash is not supported
- x86 targets are not supported
- The following options are parsed only and not implemented (shown as `(未実装)` in `--help`): `-ntlm` / `-k` / `-kerberos` / `-killhung` / `-rpath` / `-sdname`. Each prints `[!] <flag>: 未実装（無視されます）` to stderr and continues
- `\\*` (enumerate all hosts) works only in a domain-joined environment (`-2` in a workgroup). Enumeration queries the DC's SAM (`NetQueryDisplayInformation`), not the Computer Browser. Disabled accounts are excluded, but deleted computer accounts may remain, so specifying `-n` is recommended (a warning is printed with the host count)
- `-x` requires `-s` (`-2` if missing). Without `-i`, output goes to the session 0 Winlogon desktop and is not visible on screen (a warning is printed)
- `-x` + `-i` runs with the target session's SYSTEM token (not the console user)
- `-s` + `-i` uses the target session's SYSTEM token on the Default desktop. `-i` alone uses the console user's token
- `-a` is 1-based and supports ranges (`1-3`) and comma lists (`1,3-4`). `0` is invalid (`-2`). Specifying more CPUs than this machine has warns and continues
- Child output is discarded with `-d` (there is no receiver). With a remote `-d`, `-stdin` / `-stdout` / `-stderr` are ignored with a warning (they work with local execution)
- On the next run, sweep also deletes orphan exes listed in `known.txt` (no same-named service, remote creation time at least 60 seconds old = more than 60 seconds since transfer). Files younger than 60 seconds are kept to avoid disrupting transfers in parallel runs
- With `-d`, the service and exe remain until the child exits
- By default (without `-i`), the child is started with `CREATE_NO_WINDOW` (hidden console). No window appears, but console APIs such as `title` / `mode` / `chcp` work. A window is shown only with `-i` (`CREATE_NEW_CONSOLE` + `SW_SHOWNORMAL`), and `-x` shows only when `-i` is also given
- `-i` requires a logged-on session
- Store app versions of `notepad` / `calc` etc. do not start even with `-i` (AppModel activation is not supported). See [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) for the `explorer.exe "shell:AppsFolder\<AUMID>"` workaround
- `-n` applies to TCP connections, pipe connections, and name resolution (DNS). SMB authentication/negotiation (`WNetAddConnection2W`) cannot be interrupted, so a host that does not respond on TCP 445 fails with `-4` after the OS default wait (about 50 seconds for an unreachable host)
- Real-machine automated integration tests live in `scripts/test_e2e.ps1`. The `build` workflow on push/PR runs `cargo fmt --check` / `cargo build --release` / `cargo test --release` / `tests/mcp.ps1 -NoExec` / `tests/diag.ps1` / `tests/log.ps1` / clippy, build, and test with `--no-default-features` / `cargo audit`; the `nightly` workflow (daily at 03:00 JST and manual) runs `scripts/test_e2e.ps1` / `tests/sweep.ps1` / `tests/mcp.ps1` (without `-NoExec`) / `tests/diag.ps1` / `tests/log.ps1` / `scripts/verify_clean.ps1`

## Roadmap

- [x] M0 Repository setup (remove unused modules, wiring, dependency cleanup, docs)
- [x] M1 Service mode (dispatcher, control handler)
- [x] M2 Pipe connectivity and protocol
- [x] M3 Process launch, stdio relay, exit codes, cleanup
- [x] M4 Authentication and main flags (`-p@`, prompt, `-d` detach, orphan sweep)
- [x] M5 Interactive session (`-i`), file transfer
- [x] M6 Multiple hosts and remaining flags, polish
- [x] 1.0.0 release (2026-12-17)
- [x] Work for 1.1.0 (`--console-encoding` / `--hyperlink` / `mcp --eval` / progress bar / trailing host / child output encoding fixes)
- [x] 1.1.0 release (2026-12-18)
- [x] 1.1.1 release (2026-12-22)
- [x] 1.1.2 release (2026-12-23)
- [x] 1.1.3 release (2026-12-23)
- [x] 1.1.4 release (2026-12-23)
- [x] 1.1.5 release (2026-12-23)

## Tests

```bat
cargo build --release   :: Must pass with zero warnings
cargo test --release
```

```powershell
# Residue check for services, exes, and pipes (limited to C:\Windows\psexec_rs_*.exe)
powershell -File scripts\verify_clean.ps1

# Real-machine E2E
powershell -File scripts\test_e2e.ps1

# MCP protocol (-NoExec is SMB-independent; without it, psexec_run is also verified with admin rights)
powershell -File tests\mcp.ps1 -NoExec

# sweep (orphan cleanup) candidate filtering, known.txt, orphan exe recovery (admin rights)
powershell -File tests\sweep.ps1

# MCP diagnostic rendering, --eval, child output encoding (--encoding auto / raw, etc.)
powershell -File tests\diag.ps1

# Log levels, log files, append limit, redaction, Guard retry, StartServiceW -6/hint (admin rights)
powershell -File tests\log.ps1
```

`test_e2e.ps1` checks `-s` running as `NT AUTHORITY\SYSTEM`, forced termination with `-t`, continuation with `-d`, cleanup after `-c`, starting with `-i`, launch failure for a non-exe, failure when `-w` points at a file, and zero residue. The `build` CI runs `build` / `test` / `tests/mcp.ps1 -NoExec` / `tests/diag.ps1` / `tests/log.ps1` / the `--no-default-features` check; `nightly` runs the full integration suite.

One step = one commit. If `cargo build --release` produces a warning, do not proceed.

## License

Dual-licensed under MIT or Apache-2.0. You may choose either.

- [LICENSE-MIT](LICENSE-MIT)
- [LICENSE-APACHE](LICENSE-APACHE)

Attribution notices are in [NOTICE](NOTICE). If you distribute a derivative work, carry over the contents of NOTICE. Copyright notices are in each license file.

PsExec is a trademark of Microsoft Corporation. This project is not affiliated with Microsoft.

Add `// SPDX-License-Identifier: MIT OR Apache-2.0` to new source files.

CLI syntax and exit-code conventions follow Sysinternals PsExec and PowerAdmin PAExec. The implementation is independent.

### Key differences from PsExec

- **Child output encoding is resolved per stream.** `--encoding` (default `auto`) handles the child's stdout and stderr separately. Even when the console output code page (`GetConsoleOutputCP`) is not 65001, `auto` passes ASCII through and performs strict UTF-8 validation from the first non-ASCII byte; valid UTF-8 is re-encoded to the console code page, while invalid bytes pass through as that code page (on a CP932 console, CP932 passes through). For 65001 (or no console, e.g. a pipe), it sniffs UTF-8 and converts CP932 to UTF-8. `raw` passes raw bytes through. `--console-encoding` encodes psexec_rs's own local output and is distinct from child output decoding
- **Local output encoding and hyperlinks are controlled separately.** `--console-encoding` encodes psexec_rs's own messages and frames; `--hyperlink` turns http(s) URLs in stderr error frames into OSC 8 links. Unknown `-` / `--` options are not swallowed as the application name; they fail with `unknown option: ...` and `-2`, and `-nobanner` is accepted and ignored
- `-c` verifies size and SHA-256 after copying and stops with `-8` without executing on mismatch
- Detects non-elevation before connecting and stops with `-13` (avoiding reaching `-4` with an unclear cause)
- `--parallel N` runs multiple hosts in parallel (output is grouped per host)
- `--dry-run` shows the execution plan without connecting
- `-h` / `-elevated` runs with the linked token (UAC elevated token) of the obtained token. It does nothing if already elevated. It does not perform local self-elevation (UAC prompt)
- `-l` starts with a restricted token (`DISABLE_MAX_PRIVILEGE`) plus low integrity. Even without `-i`, it moves to the console session if one exists and uses the session user's filtered token, so Administrators becomes deny-only. If there is no console session, it stays in session 0 with reduced privileges and low integrity (one warning line)
- `-background` attempts background mode: CPU IDLE, memory Low, I/O Very Low (since Windows does not allow `PROCESS_MODE_BACKGROUND_BEGIN` on other processes, CPU uses IDLE instead)
- Ships with an MCP server (`psexec_rs mcp`) and a CLI evaluator (`psexec_rs mcp --eval`)

[日本語 README](README.md)
