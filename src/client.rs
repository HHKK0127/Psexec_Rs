use std::path::PathBuf;
use std::time::Duration;

use windows_sys::Win32::Storage::FileSystem::DeleteFileW;
use windows_sys::Win32::System::Services::SC_HANDLE;

use crate::cli::RunOptions;
use crate::consts::{PIPE_PREFIX, SERVICE_PREFIX};
use crate::error::{PsexecRsError, Result, EXIT_INTERNAL};
use crate::pipes::{self, Direction};
use crate::proto::MSGID_OK;
use crate::scm::{self, Scm};
use crate::share;
use crate::win::{self, Wide};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

fn rand_suffix() -> String {
    format!("{:08x}", rand::random::<u32>())
}

pub fn run(opts: &RunOptions) -> i32 {
    if !win::is_admin() {
        eprintln!("[!] 管理者権限で実行してください");
        return EXIT_INTERNAL;
    }

    let local_exe = match win::module_path() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[!] {}", e);
            return e.code();
        }
    };

    let mut code = 0;
    for host in &opts.hosts {
        let host = host.trim_start_matches('\\');
        if host == "*" {
            eprintln!("[!] \\\\* は未対応です（M5）");
            continue;
        }
        println!("=== {} ===", host);
        match run_host(opts, host, &local_exe) {
            Ok(c) => {
                if c != 0 {
                    code = c;
                }
            }
            Err(e) => {
                eprintln!("[!] {}: {}", host, e);
                code = e.code();
            }
        }
    }
    code
}

/// サービスとリモート exe の後始末を保証する。
struct Guard {
    host: String,
    name: String,
    service: SC_HANDLE,
    copied: bool,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if !self.service.is_null() {
            for _ in 0..25 {
                if scm::stop(self.service, 5_000).is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            // 起動前に失敗した場合など、削除マークが未付与なら付ける
            scm::mark_delete(self.service);
            scm::close(self.service);
        }
        if self.copied {
            let w = Wide::new(&format!("\\\\{}\\ADMIN$\\{}.exe", self.host, self.name));
            unsafe {
                DeleteFileW(w.pcwstr());
            }
        }
    }
}

fn run_host(opts: &RunOptions, host: &str, local_exe: &PathBuf) -> Result<i32> {
    let mut settings = opts.settings.clone();
    let suffix = rand_suffix();
    let name = opts
        .service_name_override
        .clone()
        .unwrap_or_else(|| format!("{}{}", SERVICE_PREFIX, suffix));
    let base = format!("{}{}", PIPE_PREFIX, suffix);

    let session = share::open(host, opts.user.as_deref(), opts.password.as_deref())?;

    if !settings.copy_files.is_empty() {
        let src = opts.copy_source.clone().unwrap_or_else(|| settings.app.clone());
        let file = std::path::Path::new(&src)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .ok_or_else(|| PsexecRsError::CopyApp("invalid copy source".into()))?;
        settings.app = session.copy_to_windows_dir(std::path::Path::new(&src), &file)?;
    }

    let exe_name = format!("{}.exe", name);
    let remote_exe = session.copy_to_windows_dir(local_exe, &exe_name)?;

    let mut guard = Guard {
        host: host.to_string(),
        name: name.clone(),
        service: std::ptr::null_mut(),
        copied: true,
    };

    let scm = Scm::connect(Some(host))?;

    let account = match (&opts.user, opts.use_system_account) {
        (Some(u), false) => Some((u.as_str(), opts.password.as_deref().unwrap_or(""))),
        _ => None,
    };

    let bin_path = format!(
        "\"{}\" -service -name {} -pipe {} -parent {}",
        remote_exe,
        name,
        base,
        std::process::id()
    );

    let service = scm::create(&scm, &name, &bin_path, account)?;
    guard.service = service;
    scm::start(service)?;
    scm::mark_delete(service);

    let pipe = |s: &str| format!("\\\\{}\\pipe\\{}-{}", host, base, s);

    let control = pipes::connect_client(&pipe("ctl"), Direction::Duplex, CONNECT_TIMEOUT)?;
    pipes::write_msg(control, &settings.to_msg(std::process::id()))?;

    let stdin = pipes::connect_client(&pipe("in"), Direction::ToService, CONNECT_TIMEOUT)?;
    let stdout = pipes::connect_client(&pipe("out"), Direction::FromService, CONNECT_TIMEOUT)?;
    let stderr = pipes::connect_client(&pipe("err"), Direction::FromService, CONNECT_TIMEOUT)?;

    let reply = pipes::read_msg(control)?;
    if reply.msg_id != MSGID_OK {
        let text = reply
            .reader()
            .str()
            .unwrap_or_else(|| format!("unexpected message {}", reply.msg_id));
        for h in [control, stdin, stdout, stderr] {
            pipes::close(h);
        }
        return Err(PsexecRsError::PipeComm(text));
    }

    // M2 はここまで。M3 で子プロセスの中継に置き換える。
    for h in [control, stdin, stdout, stderr] {
        pipes::disconnect(h);
        pipes::close(h);
    }
    drop(guard);
    drop(session);

    println!("[+] handshake ok");
    Ok(0)
}
