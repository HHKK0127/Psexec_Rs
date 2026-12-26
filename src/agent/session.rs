use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{SECURITY_ATTRIBUTES, SE_TCB_NAME};
use windows_sys::Win32::System::Environment::{
    CreateEnvironmentBlock, DestroyEnvironmentBlock, FreeEnvironmentStringsW,
    GetEnvironmentStringsW,
};
use windows_sys::Win32::UI::Shell::{LoadUserProfileW, UnloadUserProfile, PROFILEINFOW};

use crate::agent::job::{self, Job};
use crate::agent::spawn::{self, SpawnArgs};
use crate::agent::token::{self, Caller};
use crate::error::{PsexecRsError, Result, EXIT_REMOTE_SPAWN, EXIT_TIMEOUT};
use crate::pipe_auth::{self, SECRET_LEN};
use crate::pipes::{self, Direction, PipeSd};
use crate::proto::{
    RemMsg, MSGID_CHALLENGE, MSGID_EXIT_CODE, MSGID_FAILED, MSGID_HELLO, MSGID_INFO, MSGID_OK,
    MSGID_SETTINGS, MSGID_STOP, MSGID_WARNING,
};
use crate::settings::Settings;
use crate::win::Wide;

/// サービス側がクライアントのパイプ接続を待つ上限。`-d` は親監視も効かないため、
/// 接続しないクライアントでサービスが永久に残らないようにする。
/// 通常の接続は数十 ms で完了するので影響しない。
const PIPE_CONNECT_TIMEOUT: Duration = Duration::from_secs(60);

/// `-i` のセッション ID を決める。明示指定が無ければコンソールセッション。
/// 明示指定が存在しなければ -2、コンソールセッションが無ければ -9。
fn resolve_session(session_id: u32) -> Result<u32> {
    if session_id != u32::MAX {
        if !token::session_exists(session_id) {
            return Err(PsexecRsError::Args(format!(
                "-i {}: そのセッションは存在しません",
                session_id
            )));
        }
        return Ok(session_id);
    }
    // 既定はコンソールセッション（PsExec 互換）。RDP 接続中でもコンソールへ出す。
    let console = token::active_console_session();
    if console == u32::MAX {
        return Err(PsexecRsError::RemoteSpawn(
            "コンソールセッションがありません。-i <n> で指定してください".into(),
        ));
    }
    Ok(console)
}

pub struct Session {
    pub control: HANDLE,
    pub stdin: HANDLE,
    pub stdout: HANDLE,
    pub stderr: HANDLE,
    pub settings: Settings,
    pub caller: Caller,
    child: Option<HANDLE>,
    job: Option<Job>,
    /// `-d` のとき子の stdio に使う NUL ハンドル。
    nul: Option<HANDLE>,
    pid: u32,
    /// このセッションで LoadUserProfileW したハンドル（Drop で Unload）。
    loaded_profile: Option<HANDLE>,
}

/// 認証用の秘密鍵を、SYSTEM と Administrators だけが読めるファイルへ書く。
fn write_secret_file(path: &str, secret: &[u8; SECRET_LEN]) -> Result<()> {
    if path.is_empty() {
        return Err(PsexecRsError::PipeComm("認証鍵のパスが空です".into()));
    }
    let p = std::path::Path::new(path);
    let parent = p
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .ok_or_else(|| PsexecRsError::PipeComm("認証鍵のパスが不正です".into()))?;
    std::fs::create_dir_all(parent).map_err(|e| {
        PsexecRsError::PipeComm(format!("認証鍵ディレクトリを作成できません: {}", e))
    })?;
    let parent_s = parent.to_string_lossy();
    if !crate::win::protect_system_admins_dacl(&parent_s, true) {
        return Err(PsexecRsError::PipeComm(
            "認証鍵ディレクトリの ACL を設定できません".into(),
        ));
    }
    std::fs::write(p, secret)
        .map_err(|e| PsexecRsError::PipeComm(format!("認証鍵を書き込めません: {}", e)))?;
    if !crate::win::protect_system_admins_dacl(path, false) {
        let _ = std::fs::remove_file(p);
        return Err(PsexecRsError::PipeComm(
            "認証鍵ファイルの ACL を設定できません".into(),
        ));
    }
    Ok(())
}

/// オープン途中のパイプを失敗経路で切断・クローズするガード。
struct OpenPipes {
    handles: Vec<HANDLE>,
    armed: bool,
}

impl OpenPipes {
    fn new() -> Self {
        Self {
            handles: Vec::new(),
            armed: true,
        }
    }
    fn push(&mut self, h: HANDLE) {
        self.handles.push(h);
    }
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for OpenPipes {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        for h in self.handles.drain(..) {
            pipes::disconnect(h);
            pipes::close(h);
        }
    }
}

/// セッションを開く。秘密鍵ファイルはハンドシェイクが終わったら必ず消す。
pub fn open(base: &str, key_path: &str) -> Result<Session> {
    let secret = pipe_auth::random_secret();
    write_secret_file(key_path, &secret)?;
    let res = open_inner(base, &secret);
    let _ = std::fs::remove_file(key_path);
    res
}

fn open_inner(base: &str, secret: &[u8; SECRET_LEN]) -> Result<Session> {
    let mut sd = PipeSd::new()?;
    let mut cleanup = OpenPipes::new();

    let control = pipes::create(
        &format!("\\\\.\\pipe\\{}-ctl", base),
        Direction::Duplex,
        &mut sd,
    )?;
    cleanup.push(control);
    let stdin = pipes::create(
        &format!("\\\\.\\pipe\\{}-in", base),
        Direction::ToService,
        &mut sd,
    )?;
    cleanup.push(stdin);
    let stdout = pipes::create(
        &format!("\\\\.\\pipe\\{}-out", base),
        Direction::FromService,
        &mut sd,
    )?;
    cleanup.push(stdout);
    let stderr = pipes::create(
        &format!("\\\\.\\pipe\\{}-err", base),
        Direction::FromService,
        &mut sd,
    )?;
    cleanup.push(stderr);

    pipes::connect_server_timeout(control, PIPE_CONNECT_TIMEOUT)?;
    let caller = token::verify_admin(control)?;

    // まず nonce ハンドシェイクでクライアントを認証し、サービスを証明する。
    let hello = pipes::read_msg(control)?;
    if hello.msg_id != MSGID_HELLO {
        return Err(PsexecRsError::PipeComm("expected HELLO".into()));
    }
    let nonce = pipe_auth::verify_hello(secret, hello.payload())
        .ok_or_else(|| PsexecRsError::PipeComm("client authentication failed".into()))?;
    let mut challenge = RemMsg::new(MSGID_CHALLENGE, 0);
    challenge
        .writer()
        .raw(&pipe_auth::server_proof(secret, &nonce));
    pipes::write_msg(control, &challenge)?;

    let msg = pipes::read_msg(control)?;
    if msg.msg_id != MSGID_SETTINGS {
        return Err(PsexecRsError::PipeComm("expected SETTINGS".into()));
    }
    let settings = Settings::from_msg(&msg)?;
    let process_id = msg.process_id;

    pipes::connect_server_timeout(stdin, PIPE_CONNECT_TIMEOUT)?;
    if !token::same_caller(&caller, stdin)? {
        return Err(PsexecRsError::Internal("stream caller mismatch".into()));
    }
    pipes::connect_server_timeout(stdout, PIPE_CONNECT_TIMEOUT)?;
    if !token::same_caller(&caller, stdout)? {
        return Err(PsexecRsError::Internal("stream caller mismatch".into()));
    }
    pipes::write_raw_all(
        stdout,
        &pipe_auth::stream_tag(secret, pipe_auth::STREAM_OUT),
    )?;
    pipes::connect_server_timeout(stderr, PIPE_CONNECT_TIMEOUT)?;
    if !token::same_caller(&caller, stderr)? {
        return Err(PsexecRsError::Internal("stream caller mismatch".into()));
    }
    pipes::write_raw_all(
        stderr,
        &pipe_auth::stream_tag(secret, pipe_auth::STREAM_ERR),
    )?;

    pipes::write_msg(control, &RemMsg::new(MSGID_OK, process_id))?;
    cleanup.disarm();

    Ok(Session {
        control,
        stdin,
        stdout,
        stderr,
        settings,
        caller,
        child: None,
        job: None,
        nul: None,
        pid: 0,
        loaded_profile: None,
    })
}
impl Drop for Session {
    fn drop(&mut self) {
        if let Some(h) = self.loaded_profile.take() {
            unsafe {
                UnloadUserProfile(self.caller.token(), h);
            }
        }
    }
}

/// 環境ブロック（UTF-16 の `KEY=VALUE\0...\0\0`）に指定の接頭辞があるか。
fn env_block_has(block: *const c_void, prefix: &str) -> bool {
    if block.is_null() {
        return false;
    }
    unsafe {
        let mut p = block as *const u16;
        loop {
            if *p == 0 {
                return false;
            }
            let mut len = 0usize;
            while *p.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
            if s.starts_with(prefix) {
                return true;
            }
            p = p.add(len + 1);
        }
    }
}

/// 環境ブロック（UTF-16 の `KEY=VALUE\0...\0\0`）をキーと値へ分解する。
/// `=C:=C:\dir` のような隠し変数もキー `=C:` として保持する。
///
/// # Safety
/// `block` はヌル終端が二重になった有効な UTF-16 環境ブロックを指すこと。
unsafe fn parse_env_block(block: *const c_void) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if block.is_null() {
        return out;
    }
    let mut p = block as *const u16;
    loop {
        if *p == 0 {
            return out;
        }
        let mut len = 0usize;
        while *p.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
        let sep = if let Some(rest) = s.strip_prefix('=') {
            rest.find('=').map(|i| i + 1)
        } else {
            s.find('=')
        };
        if let Some(eq) = sep {
            if eq > 0 {
                out.push((s[..eq].to_string(), s[eq + 1..].to_string()));
            }
        }
        p = p.add(len + 1);
    }
}

/// 現在のプロセス環境を `KEY=VALUE` の組として取得する（`-s` 用のベース）。
fn process_env_pairs() -> Result<Vec<(String, String)>> {
    let ptr = unsafe { GetEnvironmentStringsW() };
    if ptr.is_null() {
        return Err(PsexecRsError::win32_exit(
            "GetEnvironmentStringsW",
            EXIT_REMOTE_SPAWN,
        ));
    }
    let pairs = unsafe { parse_env_block(ptr as *const c_void) };
    unsafe {
        FreeEnvironmentStringsW(ptr);
    }
    Ok(pairs)
}

/// ベース環境へ上書きを適用し、CreateProcessW へ渡す UTF-16 ブロックを作る。
/// キーは大文字小文字を区別せず置換し、名前順（大文字小文字を無視）に並べる。
fn encode_env_block(base: &[(String, String)], overrides: &[(String, String)]) -> Vec<u16> {
    let mut pairs = base.to_vec();
    for (k, v) in overrides {
        if let Some(existing) = pairs.iter_mut().find(|(ek, _)| ek.eq_ignore_ascii_case(k)) {
            existing.1 = v.clone();
        } else {
            pairs.push((k.clone(), v.clone()));
        }
    }
    pairs.sort_by(|a, b| {
        a.0.to_uppercase()
            .cmp(&b.0.to_uppercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    let mut out = Vec::new();
    for (k, v) in &pairs {
        if k.is_empty() || k.contains('\0') || v.contains('\0') {
            continue;
        }
        out.extend(format!("{}={}", k, v).encode_utf16());
        out.push(0);
    }
    if out.is_empty() {
        out.push(0);
    }
    out.push(0);
    out
}

/// `Session::start` の早期エラーでも解放する所有リソース。
struct StartResources {
    prefetched: Option<HANDLE>,
    user_token: Option<HANDLE>,
    env: *mut c_void,
    extra: Vec<HANDLE>,
}

impl StartResources {
    fn new() -> Self {
        Self {
            prefetched: None,
            user_token: None,
            env: std::ptr::null_mut(),
            extra: Vec::new(),
        }
    }
}

impl Drop for StartResources {
    fn drop(&mut self) {
        if let Some(t) = self.prefetched.take() {
            unsafe {
                CloseHandle(t);
            }
        }
        if !self.env.is_null() {
            unsafe {
                DestroyEnvironmentBlock(self.env);
            }
            self.env = std::ptr::null_mut();
        }
        if let Some(t) = self.user_token.take() {
            unsafe {
                CloseHandle(t);
            }
        }
        for h in self.extra.drain(..) {
            unsafe {
                CloseHandle(h);
            }
        }
    }
}

impl Session {
    /// 子プロセスを起動する。子の std ハンドルはパイプのサーバ側そのもの。
    pub fn start(&mut self) -> Result<()> {
        let job = Job::new()?;
        let mut res = StartResources::new();

        // `-l` 単独は、コンソールセッションがあればそこへ寄せる（セッションユーザーの
        // フィルタ済みトークンを使うため Administrators が deny-only になる）。無ければ
        // 従来どおりセッション 0 で `DISABLE_MAX_PRIVILEGE` のみ。
        let mut interactive = self.settings.interactive;
        let mut session_id = self.settings.session_id;
        // 適応 `-l` で先に取得したセッションユーザーのトークン（昇格種別に応じて選別済み）。
        // `-s` は SYSTEM を意味し、制限 SYSTEM はサービス用ウィンドウステーションの
        // DACL で明示許可されているためセッション 0 でも失敗しない。寄せる必要はない。
        if self.settings.run_limited
            && !self.settings.interactive
            && !self.settings.run_as_system
            && !self.settings.show_on_winlogon
        {
            if let Err(e) = token::enable_privilege(SE_TCB_NAME) {
                self.warn(&format!(
                    "-l: SeTcbPrivilege を有効化できないためセッション 0 で起動します（Administrators は deny-only になりません）: {}",
                    e
                ));
            } else {
                // ログオン中のユーザーがいるコンソールセッションにだけ寄せる。
                // セッションが存在してもログオン画面のままだと WTSQueryUserToken が
                // ERROR_NO_TOKEN(1008) で失敗するため、その場合はセッション 0 に留まる。
                match token::console_user_session() {
                    Some(console) => match token::session_user_token(console) {
                        Ok(t) => {
                            // 昇格済み（Full）は Administrators が有効なので、リンク先の
                            // フィルタ済みトークンへ差し替える（deny-only はフィルタ済みでのみ成立）。
                            match token::elevation_type(t) {
                                Ok(e)
                                    if token::decide_elevation(e) == token::TokenChoice::Linked =>
                                {
                                    match token::linked_token(t) {
                                        Ok(Some(filtered)) => {
                                            unsafe {
                                                CloseHandle(t);
                                            }
                                            self.info(
                                                "-l: セッションユーザーのフィルタ済みトークンを使用します（昇格済みのためリンクトークンへ切替）",
                                            );
                                            res.prefetched = Some(filtered);
                                        }
                                        _ => {
                                            self.warn(
                                                "-l: セッションユーザーのトークンが昇格済みで、リンクトークンを取得できませんでした（Administrators は deny-only になりません）",
                                            );
                                            res.prefetched = Some(t);
                                        }
                                    }
                                }
                                Ok(e) if e == token::ELEVATION_LIMITED => {
                                    // Limited: フィルタ済みトークン。deny-only が成立する。
                                    self.info(
                                        "-l: セッションユーザーのフィルタ済みトークンを使用します",
                                    );
                                    res.prefetched = Some(t);
                                }
                                Ok(e) if e == token::ELEVATION_DEFAULT => {
                                    // Default: UAC 無効または組込 Administrator。フィルタされて
                                    // いないトークンなので「フィルタ済み」とは言わない（[info] も出さない）。
                                    // deny-only の検査で警告が出る。
                                    res.prefetched = Some(t);
                                }
                                Ok(other) => {
                                    self.warn(&format!(
                                        "-l: 昇格種別が不明（{}）のためそのまま使用します（Administrators は deny-only にならない可能性があります）",
                                        token::elevation_name(other)
                                    ));
                                    res.prefetched = Some(t);
                                }
                                Err(e) => {
                                    self.warn(&format!(
                                        "-l: 昇格種別を取得できないためそのまま使用します: {}",
                                        e
                                    ));
                                    res.prefetched = Some(t);
                                }
                            }
                            interactive = true;
                            session_id = console;
                        }
                        Err(e) => {
                            self.warn(&format!(
                                "-l: コンソールセッションのユーザートークンを取得できないためセッション 0 で起動します（Administrators は deny-only になりません）: {}",
                                e
                            ));
                        }
                    },
                    None => {
                        self.warn(
                            "-l: コンソールセッションにログオン中のユーザーがいないためセッション 0 で起動します（Administrators は deny-only になりません）",
                        );
                    }
                }
            }
        }

        // -i はアクティブセッションのユーザートークンで起動する
        let mut token = if self.settings.show_on_winlogon {
            // -x: Winlogon デスクトップは SYSTEM でないとアクセスできない。
            // -i 併用時はそのセッションで SYSTEM を動かすため、自トークンを複製して
            // セッション ID を差し替える。 -i 無しはトークン None（サービス権限 = SYSTEM）。
            if interactive {
                let sid = resolve_session(session_id)?;
                token::enable_privilege(SE_TCB_NAME).map_err(|e| {
                    PsexecRsError::RemoteSpawn(format!("SeTcbPrivilege を有効化できません: {}", e))
                })?;
                let t = token::system_token_in_session(sid)
                    .map_err(|e| PsexecRsError::RemoteSpawn(format!("session {}: {}", sid, e)))?;
                res.user_token = Some(t);
                Some(t)
            } else {
                None
            }
        } else if interactive {
            let sid = resolve_session(session_id)?;
            // SeTcbPrivilege は LocalSystem でも既定で無効。無いと
            // WTSQueryUserToken / system_token_in_session が失敗する。
            token::enable_privilege(SE_TCB_NAME).map_err(|e| {
                PsexecRsError::RemoteSpawn(format!("SeTcbPrivilege を有効化できません: {}", e))
            })?;
            if self.settings.run_as_system {
                // -s -i: 対象セッションの SYSTEM トークン（Default デスクトップ）。
                let t = token::system_token_in_session(sid)
                    .map_err(|e| PsexecRsError::RemoteSpawn(format!("session {}: {}", sid, e)))?;
                res.user_token = Some(t);
                Some(t)
            } else if let Some(t) = res.prefetched.take() {
                // 適応 `-l` で取得済みのトークン（昇格種別に応じて選別済み）。
                let mut block: *mut c_void = std::ptr::null_mut();
                if unsafe { CreateEnvironmentBlock(&mut block, t, 0) } == 0 {
                    unsafe {
                        CloseHandle(t);
                    }
                    return Err(PsexecRsError::win32_exit(
                        "CreateEnvironmentBlock",
                        EXIT_REMOTE_SPAWN,
                    ));
                }
                res.user_token = Some(t);
                res.env = block;
                Some(t)
            } else {
                // -i: セッションユーザーのトークン。
                let t = token::session_user_token(sid)
                    .map_err(|e| PsexecRsError::RemoteSpawn(format!("session {}: {}", sid, e)))?;
                let mut block: *mut c_void = std::ptr::null_mut();
                if unsafe { CreateEnvironmentBlock(&mut block, t, 0) } == 0 {
                    unsafe {
                        CloseHandle(t);
                    }
                    return Err(PsexecRsError::win32_exit(
                        "CreateEnvironmentBlock",
                        EXIT_REMOTE_SPAWN,
                    ));
                }
                res.user_token = Some(t);
                res.env = block;
                Some(t)
            }
        } else if self.settings.run_as_system {
            None
        } else {
            // 既定: 呼び出し元のトークンで起動する。環境ブロックを渡さないと
            // CreateProcessAsUserW は親（サービス = SYSTEM）の環境を継承し、
            // USERPROFILE / LOCALAPPDATA が systemprofile になる（-s と同じ）。
            // -e（プロファイル非ロード）でも環境ブロックは作る（ユーザーの
            // USERPROFILE は ProfileList から引ける）。LoadUserProfileW だけをスキップする。
            let t = self.caller.token();
            let mut block: *mut c_void = std::ptr::null_mut();
            if unsafe { CreateEnvironmentBlock(&mut block, t, 0) } == 0 {
                return Err(PsexecRsError::win32_exit(
                    "CreateEnvironmentBlock",
                    EXIT_REMOTE_SPAWN,
                ));
            }
            // プロファイル未ロードのトークン（ネットワークログオン）では
            // LOCALAPPDATA が無いので、既定ではロードしてから作り直す。
            if !self.settings.no_profile && !env_block_has(block, "LOCALAPPDATA=") {
                if let Ok(acct) = token::account_name(t) {
                    let mut name_w = Wide::new(&acct);
                    let mut pi = PROFILEINFOW {
                        dwSize: std::mem::size_of::<PROFILEINFOW>() as u32,
                        dwFlags: 1, // PI_NOUI
                        lpUserName: name_w.pwstr(),
                        lpProfilePath: std::ptr::null_mut(),
                        lpDefaultPath: std::ptr::null_mut(),
                        lpServerName: std::ptr::null_mut(),
                        lpPolicyPath: std::ptr::null_mut(),
                        hProfile: std::ptr::null_mut(),
                    };
                    // LoadUserProfileW は SeRestorePrivilege / SeBackupPrivilege が
                    // 有効でないと一時プロファイルになる（LocalSystem でも既定は無効）。
                    let _ = token::enable_privilege(windows_sys::Win32::Security::SE_RESTORE_NAME);
                    let _ = token::enable_privilege(windows_sys::Win32::Security::SE_BACKUP_NAME);
                    if unsafe { LoadUserProfileW(t, &mut pi) } != 0 && !pi.hProfile.is_null() {
                        self.loaded_profile = Some(pi.hProfile);
                        let mut block2: *mut c_void = std::ptr::null_mut();
                        if unsafe { CreateEnvironmentBlock(&mut block2, t, 0) } != 0 {
                            unsafe {
                                DestroyEnvironmentBlock(block);
                            }
                            block = block2;
                        }
                    }
                }
            }
            res.env = block;
            Some(t)
        };

        // 使われなかった事前取得トークン（-l -x など）を閉じる。
        if let Some(t) = res.prefetched.take() {
            unsafe {
                CloseHandle(t);
            }
        }

        // -h / -l のトークン変換。所有権のあるハンドルは StartResources が閉じる。
        if self.settings.run_limited {
            if self.settings.run_elevated {
                self.warn("-h は -l を優先するため無視します");
            }
            // 制限トークンはベーストークンから作る。SYSTEM（token=None）は自プロセスから。
            let base = match token {
                Some(t) => t,
                None => {
                    let t = token::process_token()
                        .map_err(|e| PsexecRsError::RemoteSpawn(format!("-l: {}", e)))?;
                    res.extra.push(t);
                    t
                }
            };
            let restricted = token::restricted_low_token(base)
                .map_err(|e| PsexecRsError::RemoteSpawn(format!("-l: {}", e)))?;
            // 期待どおり deny-only になったかを**最終トークンで**検査する。
            // 昇格済みのセッショントークンだと Administrators が有効のまま残るため、
            // `-l -i` を含む `-l` で黙って「制限したつもり」を返さない。
            // `-l -s` は SYSTEM で起動する指定なので対象外（SYSTEM のトークンは
            // BUILTIN\Administrators を含み有効のため、検査すると常に警告になる）。
            let deny_only = if self.settings.run_as_system {
                Ok(Some(true))
            } else {
                token::admin_is_deny_only(restricted)
            };
            match deny_only {
                Ok(Some(true)) => {}
                Ok(Some(false)) => self.warn(
                    "-l: Administrators が deny-only になっていません（現在のコンソールが昇格済みのため）。\n    -s を使うか、非昇格のコンソールから実行してください。",
                ),
                Ok(None) => {}
                Err(e) => self.warn(&format!("-l: deny-only を検査できません: {}", e)),
            }
            res.extra.push(restricted);
            token = Some(restricted);
        } else if self.settings.run_elevated {
            if self.settings.run_as_system {
                self.warn("-s は既に SYSTEM のため -h は不要です");
            } else if let Some(t) = token {
                match token::is_elevated(t) {
                    Ok(true) => {}
                    Ok(false) => match token::linked_token(t) {
                        Ok(Some(linked)) => {
                            res.extra.push(linked);
                            token = Some(linked);
                        }
                        Ok(None) => self.warn(
                            "-h: リンクされた管理者トークンが無いため、元のトークンで起動します",
                        ),
                        Err(e) => self.warn(&format!("-h: {}", e)),
                    },
                    Err(e) => self.warn(&format!("-h: {}", e)),
                }
            }
        }

        let (stdin, stdout, stderr, nul) = if self.settings.dont_wait {
            let n = open_nul()?;
            (n, n, n, Some(n))
        } else {
            (self.stdin, self.stdout, self.stderr, None)
        };

        // `-env` の上書き。ベースは経路ごとの環境ブロック、無ければプロセス環境（-s）。
        let custom_env = if self.settings.environment.is_empty() {
            None
        } else {
            let base = if res.env.is_null() {
                process_env_pairs()?
            } else {
                unsafe { parse_env_block(res.env) }
            };
            Some(encode_env_block(&base, &self.settings.environment))
        };
        let env_ptr = match &custom_env {
            Some(block) => block.as_ptr() as *mut c_void,
            None => res.env,
        };

        let spawned = spawn::spawn(&SpawnArgs {
            app: &self.settings.app,
            args: &self.settings.args,
            working_dir: &self.settings.working_dir,
            stdin,
            stdout,
            stderr,
            priority_class: self.settings.priority_class,
            background: self.settings.background,
            affinity_mask: self.settings.affinity_mask,
            no_profile: self.settings.no_profile,
            interactive,
            // 窓を出すのは利用者が `-i` を付けたときだけ。`-l` がコンソールセッションへ
            // 適応した場合（上の `interactive = true`）は非表示のままにする。
            visible_console: self.settings.interactive,
            show_on_winlogon: self.settings.show_on_winlogon,
            limited: self.settings.run_limited,
            token,
            env: env_ptr,
            job: Some(&job),
        });

        // 環境ブロック・トークン・ハンドルは StartResources の Drop で成否を問わず解放する。
        let spawned = spawned?;

        // 非致命的な警告（アフィニティ設定失敗など）をクライアントへ中継する。
        for w in &spawned.warnings {
            self.warn(w);
        }

        self.job = Some(job);
        self.child = Some(spawned.process);
        self.pid = spawned.pid;
        self.nul = nul;

        // 子がサーバ側ハンドルを保持しているので、サービス側の複製は閉じる。
        // これで子の終了時にパイプが切れ、クライアントの中継スレッドが EOF を受け取る。
        for h in [self.stdin, self.stdout, self.stderr] {
            pipes::close(h);
        }
        self.stdin = std::ptr::null_mut();
        self.stdout = std::ptr::null_mut();
        self.stderr = std::ptr::null_mut();
        Ok(())
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn child_handle(&self) -> Option<HANDLE> {
        self.child
    }

    pub fn job_raw(&self) -> isize {
        self.job.as_ref().map(|j| j.raw() as isize).unwrap_or(0)
    }

    /// 制御パイプを読み続ける。STOP かクライアント切断でジョブごと止める。
    ///
    /// メインスレッドが `close()` で control を閉じても競合しないよう、専用に
    /// 複製したハンドルをスレッドへ渡す。複製に失敗した場合はスレッドを起動せず、
    /// 非複製ハンドルも渡さない。
    pub fn spawn_control_reader(&self, job_raw: isize) -> Result<()> {
        use windows_sys::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // HANDLE は Send でないため isize に落として渡す。
        let mut dup: HANDLE = std::ptr::null_mut();
        if unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                self.control,
                GetCurrentProcess(),
                &mut dup,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        } == 0
        {
            return Err(PsexecRsError::win32_exit(
                "DuplicateHandle",
                crate::error::EXIT_PIPE_COMM,
            ));
        }
        let dup_raw = dup as isize;
        let control = dup_raw;
        let child = self.child.map(|c| c as isize);
        std::thread::spawn(move || {
            loop {
                // ブロッキング ReadFile を保留すると同一ハンドルの WriteFile が
                // ERROR_NO_DATA で失敗するため、可用バイトを確認してから読む。
                match pipes::peek_available(control as HANDLE) {
                    None => {
                        // クライアントが消えた: 子を止めてサービスも終了させる
                        job::terminate_raw(job_raw);
                        crate::agent::STOP.store(true, Ordering::Relaxed);
                        break;
                    }
                    Some(0) => {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        continue;
                    }
                    Some(_) => {}
                }
                match pipes::read_msg(control as HANDLE) {
                    Ok(m) if m.msg_id == MSGID_STOP => {
                        if let Some(c) = child {
                            job::terminate_raw(job_raw);
                            spawn::kill(c as HANDLE);
                        }
                    }
                    Ok(_) => continue,
                    Err(_) => {
                        job::terminate_raw(job_raw);
                        crate::agent::STOP.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
            unsafe {
                CloseHandle(dup_raw as HANDLE);
            }
        });
        Ok(())
    }

    pub fn wait(&self, timeout_secs: u32) -> Result<u32> {
        let Some(child) = self.child else {
            return Err(PsexecRsError::Internal("no child".into()));
        };
        let ms = if timeout_secs == 0 {
            u32::MAX
        } else {
            timeout_secs.saturating_mul(1000)
        };
        if spawn::wait(child, ms)? {
            let mut code = 0u32;
            unsafe {
                windows_sys::Win32::System::Threading::GetExitCodeProcess(child, &mut code);
            }
            Ok(code)
        } else {
            // タイムアウト: プロセスツリーごと止める（子の孫も含む）。
            if let Some(job) = &self.job {
                job.terminate();
            }
            spawn::kill(child);
            let _ = spawn::wait(child, 5_000);
            Ok(EXIT_TIMEOUT as u32)
        }
    }

    pub fn exit_code_msg(&self, code: u32) -> RemMsg {
        let mut m = RemMsg::new(MSGID_EXIT_CODE, 0);
        m.writer().u32(code);
        m
    }

    pub fn fail(&self, code: i32, text: &str) {
        let mut m = RemMsg::new(MSGID_FAILED, 0);
        let mut w = m.writer();
        w.u32(code as u32);
        w.str(text);
        let _ = pipes::write_msg(self.control, &m);
    }

    /// 非致命的な警告を送る。クライアントは stderr に出して続行する（終了コードは変えない）。
    pub fn warn(&self, text: &str) {
        let mut m = RemMsg::new(MSGID_WARNING, 0);
        m.writer().str(text);
        let _ = pipes::write_msg(self.control, &m);
    }

    /// 助言を送る（`[info]` で出す）。終了コードは変えない。
    pub fn info(&self, text: &str) {
        let mut m = RemMsg::new(MSGID_INFO, 0);
        m.writer().str(text);
        let _ = pipes::write_msg(self.control, &m);
    }

    pub fn close(&mut self) {
        for h in [self.control, self.stdin, self.stdout, self.stderr] {
            pipes::disconnect(h);
            pipes::close(h);
        }
        if let Some(c) = self.child.take() {
            spawn::close(c);
        }
        if let Some(n) = self.nul.take() {
            pipes::close(n);
        }
        // Job を落とすと kill-on-close で子ツリーごと止まる。
        self.job = None;
    }
}

/// `NUL` デバイスを開く（`-d` の子 stdio 用）。
fn open_nul() -> Result<HANDLE> {
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let name = Wide::new("NUL");
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    };
    let h = unsafe {
        CreateFileW(
            name.pcwstr(),
            0xC000_0000, // GENERIC_READ | GENERIC_WRITE
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &sa,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    if h == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return Err(PsexecRsError::win32_exit(
            "CreateFileW(NUL)",
            EXIT_REMOTE_SPAWN,
        ));
    }
    Ok(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_overrides_replace_case_insensitively_and_sort() {
        let base = vec![
            ("Path".to_string(), "C:\\a".to_string()),
            ("USERPROFILE".to_string(), "C:\\u".to_string()),
        ];
        let overlays = vec![
            ("PATH".to_string(), "C:\\b".to_string()),
            ("NEW".to_string(), "1".to_string()),
        ];
        let block = encode_env_block(&base, &overlays);
        let parsed = unsafe { parse_env_block(block.as_ptr() as *const c_void) };
        assert_eq!(
            parsed,
            vec![
                ("NEW".to_string(), "1".to_string()),
                ("Path".to_string(), "C:\\b".to_string()),
                ("USERPROFILE".to_string(), "C:\\u".to_string()),
            ]
        );
    }

    #[test]
    fn env_block_detects_localappdata() {
        let block: Vec<u16> =
            "USERPROFILE=C:\\Users\\u\0LOCALAPPDATA=C:\\Users\\u\\AppData\\Local\0\0"
                .encode_utf16()
                .collect();
        let p = block.as_ptr() as *const c_void;
        assert!(env_block_has(p, "LOCALAPPDATA="));
        assert!(env_block_has(p, "USERPROFILE="));
        assert!(!env_block_has(p, "APPDATA="));
        assert!(!env_block_has(std::ptr::null(), "LOCALAPPDATA="));
    }
}
