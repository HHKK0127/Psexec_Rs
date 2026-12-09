fn main() {
    #[cfg(target_os = "windows")]
    {
        // TODO(M5): アイコンと署名
        winresource::WindowsResource::new()
            .set("ProductName", "PsexecRs")
            .set("FileDescription", "Windows Remote Command Execution Tool")
            .set("ProductVersion", "1.0.0.0")
            .set("FileVersion", "1.0.0.0")
            .set("InternalName", "psexec_rs")
            .set("OriginalFilename", "psexec_rs.exe")
            .compile()
            .unwrap();
    }
}
