pub mod job;
pub mod pending;
pub mod session;
pub mod spawn;
pub mod token;

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, HANDLE,
};
use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
use windows_sys::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SetServiceStatus, StartServiceCtrlDispatcherW,
    SERVICE_ACCEPT_STOP, SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_START_PENDING,
    SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOPPED, SERVICE_STOP_PENDING,
    SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, TerminateProcess, WaitForSingleObject, INFINITE,
};

use crate::error::EXIT_INTERNAL;
use crate::proto::{RemMsg, MSGID_STARTED};
use crate::win::{from_wide_ptr, Wide};

pub static STOP: AtomicBool = AtomicBool::new(false);
// HANDLE は生ポインタで Send/Sync でないため、isize に落として保持する。
static CHILD: AtomicIsize = AtomicIsize::new(0);
static STATUS: AtomicIsize = AtomicIsize::new(0);
static PIPE_BASE: Mutex<String> = Mutex::new(String::new());
static KEY_PATH: Mutex<String> = Mutex::new(String::new());
static PARENT_PID: Mutex<u32> = Mutex::new(0);

fn report(state: u32, accepted: u32, exit_code: u32) {
    let h = STATUS.load(Ordering::Relaxed);
    if h == 0 {
        return;
    }
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: accepted,
        dwWin32ExitCode: exit_code,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 0,
    };
    unsafe {
        SetServiceStatus(h as SERVICE_STATUS_HANDLE, &status);
    }
}

unsafe extern "system" fn handler(
    control: u32,
    _event: u32,
    _data: *mut c_void,
    _context: *mut c_void,
) -> u32 {
    if control == SERVICE_CONTROL_STOP {
        STOP.store(true, Ordering::Relaxed);
        let p = CHILD.load(Ordering::Relaxed);
        if p != 0 {
            spawn::kill(p as HANDLE);
        }
    }
    0
}

unsafe extern "system" fn ctrl(_ctrl_type: u32) -> windows_sys::core::BOOL {
    STOP.store(true, Ordering::Relaxed);
    let p = CHILD.load(Ordering::Relaxed);
    if p != 0 {
        spawn::kill(p as HANDLE);
    }
    1
}

/// 削除対象。サービス自身の exe（フルパス）と、`-c` で転送されたファイル
/// （`psexec_rs_<hash>_*` のワイルドカード。basename のメタ文字を避ける）。
fn cleanup_targets(app: &str) -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    if let Ok(p) = crate::win::module_path() {
        paths.push(p);
    }
    let app_path = std::path::Path::new(app);
    let name = app_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(rest) = name.strip_prefix(crate::consts::SERVICE_PREFIX) {
        if let Some(i) = rest.find('_') {
            let pat = format!("{}{}_*", crate::consts::SERVICE_PREFIX, &rest[..i]);
            if let Some(dir) = app_path.parent() {
                paths.push(dir.join(pat));
            }
        }
    }
    paths
}

/// 再起動時の削除を予約する（ヘルパーが失敗しても残らないための保険）。
/// ワイルドカードは MoveFileExW では使えないのでスキップする。
fn register_reboot_delete(app: &str) {
    for p in cleanup_targets(app) {
        if !p.to_string_lossy().contains('*') {
            spawn::move_file_delay_until_reboot(&p);
        }
    }
}

/// サービス自身の exe と転送ファイルを後始末する。
fn self_cleanup(app: &str) {
    let paths = cleanup_targets(app);
    if !spawn::spawn_self_delete(&paths) {
        for p in &paths {
            if !p.to_string_lossy().contains('*') {
                spawn::move_file_delay_until_reboot(p);
            }
        }
        teprintln!("[!] self-delete helper failed; scheduled deletion at reboot");
        crate::win::debug_line(
            "psexec_rs: self-delete helper failed; scheduled deletion at reboot",
        );
    }
}

/// 親クライアントが消えたときにサービスを終了する終了コード。
pub const WATCHDOG_EXIT_CODE: u32 = 0xE000_0001;

/// 待機経路（`-parent` あり）で、親クライアントの終了を監視する。
///
/// `OpenProcess(SYNCHRONIZE)` はサービス開始直後（`ConnectNamedPipe` の前）に開く。
/// これにより PID 再利用の影響を受けない。開けなければ監視せず続行する。
/// `-d` はクライアントが `-parent` を渡さないので呼ばれない。
fn start_parent_watchdog(parent_pid: u32) {
    if parent_pid == 0 {
        return;
    }
    let h = unsafe { OpenProcess(SYNCHRONIZE, 0, parent_pid) };
    if h.is_null() {
        return;
    }
    // HANDLE は生ポインタで Send でないため isize に落としてスレッドへ渡す。
    let raw = h as isize;
    std::thread::spawn(move || {
        let h = raw as HANDLE;
        unsafe {
            WaitForSingleObject(h, INFINITE);
            CloseHandle(h);
        }
        crate::win::debug_line(&format!(
            "psexec_rs: parent process {} exited; terminating service (code=0x{:08X})",
            parent_pid, WATCHDOG_EXIT_CODE
        ));
        unsafe {
            TerminateProcess(GetCurrentProcess(), WATCHDOG_EXIT_CODE);
        }
    });
}

/// クライアントが制御パイプを閉じる（peek がエラーになる）まで最大 max_ms 待つ。
/// 時間ではなく状態で待つので、速い経路では即座に進む。
fn wait_client_close(h: HANDLE, max_ms: u64) {
    let deadline = std::time::Instant::now() + Duration::from_millis(max_ms);
    while std::time::Instant::now() < deadline {
        if crate::pipes::peek_available(h).is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 子の終了を待つ。待機 API の失敗を終了コード 0 として扱わない。
fn wait_child(session: &session::Session) -> u32 {
    match session.wait(session.settings.timeout_secs) {
        Ok(code) => code,
        Err(e) => {
            crate::win::debug_line(&format!("psexec_rs: wait failed: {}", e));
            e.code() as u32
        }
    }
}

/// サービス本体。SCM 経由でもコンソールからでも同じ処理を通る。
fn run_body() {
    report(SERVICE_START_PENDING, 0, 0);

    // 親クライアントの監視は ConnectNamedPipe より前に開始する。
    // クライアントが強制終了されてパイプ接続が来なくなっても、ここで終了できる。
    let parent_pid = *PARENT_PID.lock().unwrap();
    start_parent_watchdog(parent_pid);

    // 無意味になった自ツールの再起動時削除エントリを先に掃除する（失敗は無視）。
    pending::sweep();

    // 高優先度（`-high` 以上）の設定に要る特権を有効化する。付与されていなければ
    // 無視して続行する（SetPriorityClass 側が失敗時に警告する）。
    let _ = token::enable_increase_base_priority();

    let base = PIPE_BASE.lock().map(|g| g.clone()).unwrap_or_default();
    let key_path = KEY_PATH.lock().map(|g| g.clone()).unwrap_or_default();
    let mut session = match session::open(&base, &key_path) {
        Ok(s) => s,
        Err(e) => {
            teprintln!("[!] session setup failed: {}", e);
            crate::win::debug_line(&format!("psexec_rs: session setup failed: {}", e));
            report(SERVICE_STOPPED, 0, 1);
            return;
        }
    };

    if let Err(e) = session.start() {
        // 失敗を通知（エラーコード + メッセージ。クライアントはコードをそのまま返す）
        crate::win::debug_line(&format!(
            "psexec_rs: session start failed (code={}): {}",
            e.code(),
            e
        ));
        session.fail(e.code(), &e.to_string());
        // クライアントが FAILED を読んで閉じるまで待つ（最大2秒、50ms間隔）
        wait_client_close(session.control, 2_000);
        // ジョブを閉じてプロセスツリーを止め、転送ファイルと自 exe を後始末する
        session.close();
        self_cleanup(&session.settings.app);
        report(SERVICE_STOPPED, 0, 1);
        return;
    }

    CHILD.store(
        session.child_handle().map(|h| h as isize).unwrap_or(0),
        Ordering::Relaxed,
    );

    // 起動を通知（通常・切り離し共通。クライアントはこれで起動を確認する）。
    // payload にサービスの OEM コードページを載せ、クライアントの出力変換に使う。
    let mut started = RemMsg::new(MSGID_STARTED, 0);
    started
        .writer()
        .u32(unsafe { windows_sys::Win32::Globalization::GetOEMCP() });
    let _ = crate::pipes::write_msg(session.control, &started);

    if session.settings.detach {
        // 切り離し: 子の終了まで待つ。制御パイプ切断では止めない。
        register_reboot_delete(&session.settings.app);
        report(SERVICE_RUNNING, 0, 0);
        let code = wait_child(&session);
        // クライアントは既に去っていることが多い。失敗 (232/109) は無視する。
        let _ = crate::pipes::write_msg(session.control, &session.exit_code_msg(code));
        report(SERVICE_STOP_PENDING, 0, 0);
        session.close();
        self_cleanup(&session.settings.app);
        report(SERVICE_STOPPED, 0, 0);
        return;
    }

    if let Err(e) = session.spawn_control_reader(session.job_raw()) {
        crate::win::debug_line(&format!("psexec_rs: control reader failed: {}", e));
        let msg = session.exit_code_msg(e.code() as u32);
        let _ = crate::pipes::write_msg(session.control, &msg);
        report(SERVICE_STOP_PENDING, 0, 0);
        session.close();
        self_cleanup(&session.settings.app);
        report(SERVICE_STOPPED, 0, 0);
        return;
    }

    register_reboot_delete(&session.settings.app);
    report(SERVICE_RUNNING, SERVICE_ACCEPT_STOP, 0);

    if !session.settings.dont_wait {
        let code = wait_child(&session);
        let msg = session.exit_code_msg(code);
        let _ = crate::pipes::write_msg(session.control, &msg);
    } else {
        let msg = session.exit_code_msg(0);
        let _ = crate::pipes::write_msg(session.control, &msg);
    }

    // STOP 制御を受け取るまで RUNNING のままにする。ここで STOP_PENDING を報告すると
    // SCM が停止処理中とみなし、以後の STOP 制御を受け付けなくなる。
    while !STOP.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(20));
    }
    report(SERVICE_STOP_PENDING, 0, 0);
    session.close();
    self_cleanup(&session.settings.app);
    report(SERVICE_STOPPED, 0, 0);
}

unsafe extern "system" fn service_proc(_argc: u32, argv: *mut windows_sys::core::PWSTR) {
    let name = if argv.is_null() {
        Wide::new("psexec_rs")
    } else {
        Wide::new(&from_wide_ptr(*argv))
    };

    // SCM 経由でない場合は NULL が返る。STATUS が 0 のまま report() は no-op になる。
    let h = RegisterServiceCtrlHandlerExW(name.pcwstr(), Some(handler), std::ptr::null_mut());
    if !h.is_null() {
        STATUS.store(h as isize, Ordering::Relaxed);
    }
    run_body();
}

fn arg_value(flag: &str) -> Option<String> {
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if a == flag {
            return it.next();
        }
    }
    None
}

pub fn service_main() -> i32 {
    let name = arg_value("-name").unwrap_or_else(|| "psexec_rs".into());
    *PIPE_BASE.lock().unwrap() = arg_value("-pipe").unwrap_or_default();
    *KEY_PATH.lock().unwrap() = arg_value("-key").unwrap_or_default();
    *PARENT_PID.lock().unwrap() = arg_value("-parent")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let mut name_buf = Wide::new(&name);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name_buf.pwstr(),
            lpServiceProc: Some(service_proc),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: std::ptr::null_mut(),
            lpServiceProc: None,
        },
    ];

    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } != 0 {
        return 0;
    }

    // SCM 以外（コンソール）から起動された場合は直接実行する
    if unsafe { GetLastError() } == ERROR_FAILED_SERVICE_CONTROLLER_CONNECT {
        teprintln!("[!] not started by SCM; running service body directly");
        // Ctrl-C で STOP を立てる
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(ctrl), 1);
        }
        run_body();
        return 0;
    }

    EXIT_INTERNAL
}
