//! サービス側での子プロセス起動（トークン・コンソール・優先度・ジョブ）。
//!
//! 公開関数は呼び出し側が管理する有効な HANDLE を受け取る。`unsafe fn` にすると
//! 同じ前提を全呼び出し元の `unsafe` ブロックへ押し広げるだけで、実際の安全境界は
//! 変わらないため、このモジュールでは lint を許可する。
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileAttributesW, MoveFileExW, FILE_ATTRIBUTE_DIRECTORY, INVALID_FILE_ATTRIBUTES,
    MOVEFILE_DELAY_UNTIL_REBOOT,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, CreateProcessW, ProcessMemoryPriority, ResumeThread, SetPriorityClass,
    SetProcessAffinityMask, SetProcessInformation, TerminateProcess, WaitForSingleObject,
    CREATE_NEW_CONSOLE, CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
    DETACHED_PROCESS, IDLE_PRIORITY_CLASS, MEMORY_PRIORITY_INFORMATION, MEMORY_PRIORITY_LOW,
    PROCESS_INFORMATION, PROCESS_MODE_BACKGROUND_BEGIN, STARTF_USESHOWWINDOW, STARTF_USESTDHANDLES,
    STARTUPINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::agent::job::Job;
use crate::cli::quote_windows_arg;
use crate::error::{PsexecRsError, Result, EXIT_REMOTE_SPAWN};
use crate::win::Wide;

pub struct Spawned {
    pub process: HANDLE,
    pub pid: u32,
    /// 起動時に発生した非致命的な警告（クライアントへ中継する）。
    pub warnings: Vec<String>,
}

pub struct SpawnArgs<'a> {
    pub app: &'a str,
    pub args: &'a str,
    pub working_dir: &'a str,
    pub stdin: HANDLE,
    pub stdout: HANDLE,
    pub stderr: HANDLE,
    pub priority_class: u32,
    /// `-background`: `PROCESS_MODE_BACKGROUND_BEGIN` を設定する。
    pub background: bool,
    pub affinity_mask: usize,
    pub no_profile: bool,
    pub interactive: bool,
    /// `-i`: 可視の新しいコンソールで起動する（既定は非表示の `CREATE_NO_WINDOW`）。
    ///
    /// `-l` はコンソールセッションへ適応するとき `interactive` を真にするが、それは
    /// デスクトップ指定のためで、窓は出さない。窓を出すのは利用者が `-i` を付けたときだけ。
    pub visible_console: bool,
    /// `-x`: Winlogon デスクトップ（`winsta0\winlogon`）に出す。
    pub show_on_winlogon: bool,
    /// `-l`: 制限トークン。デスクトップを明示しないと初期化に失敗する。
    pub limited: bool,
    pub token: Option<HANDLE>,
    /// CreateEnvironmentBlock のブロック（-i 用）。通常は null。
    pub env: *mut c_void,
    pub job: Option<&'a Job>,
}

/// 子プロセスのコマンドライン。アプリパスは必ず Windows の引用規則でクォートし
/// （末尾バックスラッシュの二重化を含む）、引数はクライアントが指定した生の文字列を使う。
fn build_cmdline(app: &str, args: &str) -> String {
    format!("{} {}", quote_windows_arg(app), args)
}

/// 子プロセスのコンソール生成フラグ（`CREATE_SUSPENDED` を含む）。
///
/// `-i`（可視コンソール）だけが `CREATE_NEW_CONSOLE`。それ以外は `CREATE_NO_WINDOW`
/// で、窓は出さないがコンソール自体は作る（`GetConsoleWindow` / `title` / `mode` は動く）。
/// 両者は排他で、併用すると `CREATE_NEW_CONSOLE` が勝って窓が出る。
fn process_creation_flags(visible_console: bool) -> u32 {
    let console = if visible_console {
        CREATE_NEW_CONSOLE
    } else {
        CREATE_NO_WINDOW
    };
    console | CREATE_SUSPENDED
}

pub fn spawn(a: &SpawnArgs<'_>) -> Result<Spawned> {
    // -w が指定されていれば、子を起動する前に存在確認する（無ければ -9）。
    // クライアントからはリモートパスなので届かず、サービス側でしか判定できない。
    if !a.working_dir.is_empty() {
        let wd = Wide::new(a.working_dir);
        let attrs = unsafe { GetFileAttributesW(wd.pcwstr()) };
        if attrs == INVALID_FILE_ATTRIBUTES || attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err(PsexecRsError::RemoteSpawn(format!(
                "-w: 作業ディレクトリが存在しないかディレクトリではありません: {}",
                a.working_dir
            )));
        }
    }

    let mut cmdline = Wide::new(&build_cmdline(a.app, a.args));
    let cwd = Wide::new(if a.working_dir.is_empty() {
        "."
    } else {
        a.working_dir
    });
    let mut desktop = Wide::new(if a.show_on_winlogon {
        "winsta0\\winlogon"
    } else {
        "winsta0\\default"
    });

    let mut si = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTF_USESTDHANDLES,
        hStdInput: a.stdin,
        hStdOutput: a.stdout,
        hStdError: a.stderr,
        ..Default::default()
    };
    if a.interactive || a.show_on_winlogon || a.limited {
        si.lpDesktop = desktop.pwstr();
    }
    if a.visible_console {
        // `-i` は窓を出す。`wShowWindow` は `STARTF_USESHOWWINDOW` を dwFlags に
        // 立てないと効かない。
        si.dwFlags |= STARTF_USESHOWWINDOW;
        si.wShowWindow = SW_SHOWNORMAL as u16;
    }

    let mut flags = process_creation_flags(a.visible_console);
    // Unicode の環境ブロックを渡すときは必ずこのフラグを付ける（-e で
    // no_profile=true でも、-i などで env が非 null なら必要）。
    if !a.no_profile || !a.env.is_null() {
        flags |= CREATE_UNICODE_ENVIRONMENT;
    }

    let mut pi = PROCESS_INFORMATION::default();

    let r = unsafe {
        // lpApplicationName は拡張子とパスを要求し "cmd" では解決できない。
        // NULL にして lpCommandLine の先頭トークンから PATH 探索させる。
        match a.token {
            Some(t) => CreateProcessAsUserW(
                t,
                std::ptr::null(),
                cmdline.pwstr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                flags,
                a.env,
                cwd.pcwstr(),
                &si,
                &mut pi,
            ),
            None => CreateProcessW(
                std::ptr::null(),
                cmdline.pwstr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                flags,
                a.env,
                cwd.pcwstr(),
                &si,
                &mut pi,
            ),
        }
    };

    if r == 0 {
        return Err(PsexecRsError::RemoteSpawn(
            std::io::Error::from_raw_os_error(crate::win::last_error() as i32).to_string(),
        ));
    }

    if let Some(job) = a.job {
        if let Err(e) = job.assign(pi.hProcess) {
            unsafe {
                TerminateProcess(pi.hProcess, 1);
                CloseHandle(pi.hThread);
                CloseHandle(pi.hProcess);
            }
            return Err(e);
        }
    }

    // CREATE_SUSPENDED で止めた状態でアフィニティ → 優先度を設定してから実行開始する。
    // 起動直後に全 CPU で走る窓を作らない。
    let mut warnings = Vec::new();
    unsafe {
        if a.affinity_mask != 0 && SetProcessAffinityMask(pi.hProcess, a.affinity_mask) == 0 {
            warnings.push(format!(
                "-a: アフィニティの設定に失敗しました (mask {:#x}): {}",
                a.affinity_mask,
                std::io::Error::from_raw_os_error(crate::win::last_error() as i32)
            ));
        }
        if !a.background
            && a.priority_class != 0
            && SetPriorityClass(pi.hProcess, a.priority_class) == 0
        {
            warnings.push(format!(
                "優先度: 設定に失敗しました: {}",
                std::io::Error::from_raw_os_error(crate::win::last_error() as i32)
            ));
        }
        // 背景モード。`PROCESS_MODE_BACKGROUND_BEGIN` は Windows が自プロセスにしか
        // 設定を許さない（他プロセスでは ERROR_INVALID_PARAMETER 87）。他プロセスには
        // CPU を IDLE、メモリを Low、I/O を Very Low にして近づける（`-low` との差は
        // メモリと I/O だけ）。ResumeThread より前に設定して起動直後の窓を作らない。
        if a.background {
            if SetPriorityClass(pi.hProcess, PROCESS_MODE_BACKGROUND_BEGIN) == 0
                && SetPriorityClass(pi.hProcess, IDLE_PRIORITY_CLASS) == 0
            {
                warnings.push(format!(
                    "-background: CPU 優先度の設定に失敗しました: {}",
                    std::io::Error::from_raw_os_error(crate::win::last_error() as i32)
                ));
            }
            let mp = MEMORY_PRIORITY_INFORMATION {
                MemoryPriority: MEMORY_PRIORITY_LOW,
            };
            if SetProcessInformation(
                pi.hProcess,
                ProcessMemoryPriority,
                &mp as *const MEMORY_PRIORITY_INFORMATION as *const c_void,
                size_of::<MEMORY_PRIORITY_INFORMATION>() as u32,
            ) == 0
            {
                warnings.push(format!(
                    "-background: メモリ優先度の設定に失敗しました: {}",
                    std::io::Error::from_raw_os_error(crate::win::last_error() as i32)
                ));
            }
            set_io_priority_very_low(pi.hProcess);
        }
        if ResumeThread(pi.hThread) == u32::MAX {
            let err = crate::win::last_error();
            TerminateProcess(pi.hProcess, 1);
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
            return Err(PsexecRsError::RemoteSpawn(format!(
                "ResumeThread: {}",
                std::io::Error::from_raw_os_error(err as i32)
            )));
        }
        CloseHandle(pi.hThread);
    }

    Ok(Spawned {
        process: pi.hProcess,
        pid: pi.dwProcessId,
        warnings,
    })
}

/// true = 終了した / false = タイムアウト
pub fn wait(process: HANDLE, timeout_ms: u32) -> Result<bool> {
    match unsafe { WaitForSingleObject(process, timeout_ms) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(PsexecRsError::win32_exit(
            "WaitForSingleObject",
            EXIT_REMOTE_SPAWN,
        )),
    }
}

pub fn kill(process: HANDLE) {
    unsafe {
        TerminateProcess(process, 1);
    }
}

pub fn close(process: HANDLE) {
    if !process.is_null() {
        unsafe {
            CloseHandle(process);
        }
    }
}

/// 再起動時に削除するよう予約する（実行中で消せない場合の保険）。
pub fn move_file_delay_until_reboot(path: &Path) {
    let w = Wide::from_path(path);
    unsafe {
        MoveFileExW(w.pcwstr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT);
    }
}

/// システムディレクトリの `cmd.exe`（`%SystemRoot%\System32\cmd.exe`）のフルパスを返す。
///
/// `CreateProcessW` にアプリ名 null で `cmd.exe` だけを渡すと、カレントディレクトリや
/// PATH 上の別の `cmd.exe` を起動し得るため、システムディレクトリを明示する。
fn system_cmd_exe() -> String {
    let needed = unsafe { GetSystemDirectoryW(std::ptr::null_mut(), 0) };
    if needed == 0 {
        return "cmd.exe".to_string();
    }
    let mut buf = vec![0u16; needed as usize];
    let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), needed) };
    if len == 0 || len >= needed {
        return "cmd.exe".to_string();
    }
    let dir = String::from_utf16_lossy(&buf[..len as usize]);
    format!("{}\\cmd.exe", dir.trim_end_matches('\\'))
}

/// cmd.exe のコマンドラインに埋め込むパスの `%` を `%%` にエスケープする。
/// これをしないと `%TEMP%` のような名前が環境変数展開される。
fn escape_cmd_percent(path: &str) -> String {
    path.replace('%', "%%")
}

/// デタッチしたヘルパーでファイル群を後から削除する。起動できたら true。
///
/// サービス自身の exe は実行中に消せないため、サービス終了後に削除する
/// ヘルパー（cmd.exe）を起動する。最大 15 回リトライする。
pub fn spawn_self_delete(paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    let quoted: Vec<String> = paths
        .iter()
        .map(|p| format!("\"{}\"", escape_cmd_percent(&p.display().to_string())))
        .collect();
    // 実行中の exe が先頭でも後続が消えるよう、del は1パスずつ独立に実行する。
    let dels: String = quoted
        .iter()
        .map(|q| format!("del /f /q {} >nul 2>&1 & ", q))
        .collect();
    let first = &quoted[0];
    let script = format!(
        "/d /c for /l %i in (1,1,15) do @(ping -n 2 127.0.0.1>nul & {}if not exist {} exit /b)",
        dels, first
    );
    let cmd = system_cmd_exe();
    let mut cmdline = Wide::new(&format!("\"{}\" {}", cmd, script));
    let si = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    let r = unsafe {
        CreateProcessW(
            std::ptr::null(),
            cmdline.pwstr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            DETACHED_PROCESS,
            std::ptr::null(),
            std::ptr::null(),
            &si,
            &mut pi,
        )
    };
    if r == 0 {
        return false;
    }
    unsafe {
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
    }
    true
}

pub fn _unused(_: *const c_void) {}

/// `-background`: I/O 優先度を Very Low にする。`NtSetInformationProcess` は windows-sys に
/// 無いため ntdll から直に呼ぶ。失敗は無視する（未対応環境）。
fn set_io_priority_very_low(process: HANDLE) {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    // NtSetInformationProcess(HANDLE, PROCESSINFOCLASS, PVOID, ULONG) -> NTSTATUS
    type NtSetInformationProcess =
        unsafe extern "system" fn(HANDLE, u32, *const c_void, u32) -> i32;

    unsafe {
        let ntdll = Wide::new("ntdll.dll");
        let h = GetModuleHandleW(ntdll.pcwstr());
        if h.is_null() {
            return;
        }
        let Some(addr) = GetProcAddress(h, c"NtSetInformationProcess".as_ptr() as *const u8) else {
            return;
        };
        let f: NtSetInformationProcess = std::mem::transmute(addr);
        // ProcessIoPriority = 33、IO_PRIORITY_VERY_LOW = 0
        let prio: u32 = 0;
        let _ = f(process, 33, &prio as *const u32 as *const c_void, 4);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_no_window_not_new_console() {
        let f = process_creation_flags(false);
        assert_ne!(f & CREATE_NO_WINDOW, 0, "既定は CREATE_NO_WINDOW");
        assert_eq!(
            f & CREATE_NEW_CONSOLE,
            0,
            "既定で CREATE_NEW_CONSOLE を立てない"
        );
    }

    #[test]
    fn interactive_uses_new_console_not_no_window() {
        let f = process_creation_flags(true);
        assert_ne!(f & CREATE_NEW_CONSOLE, 0, "-i は CREATE_NEW_CONSOLE");
        assert_eq!(f & CREATE_NO_WINDOW, 0, "-i で CREATE_NO_WINDOW を立てない");
    }

    #[test]
    fn system_cmd_exe_uses_system_directory() {
        let p = system_cmd_exe().to_ascii_lowercase();
        assert!(p.ends_with("\\cmd.exe"), "unexpected cmd path: {}", p);
        assert!(p.contains("\\system32\\"), "unexpected cmd path: {}", p);
    }

    #[test]
    fn cmdline_quotes_app_with_trailing_backslash() {
        assert_eq!(
            build_cmdline("C:\\dir with space\\", "/c echo"),
            "\"C:\\dir with space\\\\\" /c echo"
        );
    }

    #[test]
    fn cmd_percent_is_escaped_for_self_delete() {
        assert_eq!(
            escape_cmd_percent("C:\\Windows\\psexec_rs_1_pct_%TEMP%_hostname.exe"),
            "C:\\Windows\\psexec_rs_1_pct_%%TEMP%%_hostname.exe"
        );
    }

    #[test]
    fn console_flags_are_exclusive_and_suspended_always_set() {
        for visible in [false, true] {
            let f = process_creation_flags(visible);
            assert_eq!(
                f & CREATE_SUSPENDED,
                CREATE_SUSPENDED,
                "CREATE_SUSPENDED は常に立つ (visible_console={})",
                visible
            );
            let both = (f & CREATE_NEW_CONSOLE != 0) && (f & CREATE_NO_WINDOW != 0);
            assert!(!both, "CREATE_NEW_CONSOLE と CREATE_NO_WINDOW は排他");
            let neither = (f & CREATE_NEW_CONSOLE == 0) && (f & CREATE_NO_WINDOW == 0);
            assert!(!neither, "どちらか一方は必ず立つ");
        }
    }
}
