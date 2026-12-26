# Post-run residue check (M3+). Verifies zero leftovers after a run.
param([string]$HostName = "localhost")

# Named pipes cannot be listed through the .NET FileSystem API, so use FindFirstFileW.
# Mirror the Win32 WIN32_FIND_DATAW layout exactly (DWORD attributes, three FILETIMEs
# made of two DWORDs, sizes, reserved DWORDs, then fixed WCHAR arrays).
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
public static class NamedPipe {
    [StructLayout(LayoutKind.Sequential)]
    struct FILETIME {
        public uint dwLowDateTime;
        public uint dwHighDateTime;
    }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct WIN32_FIND_DATAW {
        public uint dwFileAttributes;
        public FILETIME ftCreationTime;
        public FILETIME ftLastAccessTime;
        public FILETIME ftLastWriteTime;
        public uint nFileSizeHigh;
        public uint nFileSizeLow;
        public uint dwReserved0;
        public uint dwReserved1;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string cFileName;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 14)] public string cAlternateFileName;
    }
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern IntPtr FindFirstFileW(string lpFileName, out WIN32_FIND_DATAW lpFindFileData);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool FindNextFileW(IntPtr hFindFile, out WIN32_FIND_DATAW lpFindFileData);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool FindClose(IntPtr hFindFile);
    public static string[] List() {
        var list = new List<string>();
        WIN32_FIND_DATAW fd;
        IntPtr h = FindFirstFileW(@"\\.\pipe\*", out fd);
        if (h == new IntPtr(-1)) return list.ToArray();
        try { do { list.Add(fd.cFileName); } while (FindNextFileW(h, out fd)); }
        finally { FindClose(h); }
        return list.ToArray();
    }
}
'@ -ErrorAction SilentlyContinue

$fail = 0
$trimmedHost = $HostName.Trim().TrimStart('\')
$isLocal = ($trimmedHost -in @('', 'localhost', '127.0.0.1', '::1', '.')) -or ($trimmedHost -ieq $env:COMPUTERNAME)

$svc = $null
if ($isLocal) {
    $svc = Get-Service -Name 'psexec_rs_*' -ErrorAction SilentlyContinue
} else {
    $svc = Get-Service -Name 'psexec_rs_*' -ComputerName $trimmedHost -ErrorAction SilentlyContinue
}
if ($svc) { Write-Host "LEFT service: $(@($svc | ForEach-Object { $_.Name }) -join ', ')" -ForegroundColor Red; $fail++ }
else      { Write-Host "service: none" -ForegroundColor Green }

if ($isLocal) {
    $exe = Get-ChildItem 'C:\Windows\psexec_rs_*.exe' -ErrorAction SilentlyContinue
} else {
    $exe = Get-ChildItem "\\$trimmedHost\ADMIN$\psexec_rs_*.exe" -ErrorAction SilentlyContinue
}
if ($exe) { Write-Host "LEFT exe: $(@($exe | ForEach-Object { $_.Name }) -join ', ')" -ForegroundColor Red; $fail++ }
else      { Write-Host "remote exe: none" -ForegroundColor Green }

if ($isLocal) {
    $keys = Get-ChildItem (Join-Path (Join-Path $env:ProgramData 'psexec_rs') 'auth-*.key') -ErrorAction SilentlyContinue
    if ($keys) { Write-Host "LEFT auth key: $(@($keys | ForEach-Object { $_.Name }) -join ', ')" -ForegroundColor Red; $fail++ }
    else       { Write-Host "auth key: none" -ForegroundColor Green }
}

if ($isLocal) {
    $pipe = @([NamedPipe]::List() | Where-Object { $_ -match 'psexec_rs' })
    if ($pipe.Count -gt 0) { Write-Host "LEFT pipe: $($pipe -join ', ')" -ForegroundColor Red; $fail++ }
    else                   { Write-Host "pipe: none" -ForegroundColor Green }
} else {
    Write-Host "pipe: skipped (remote host)" -ForegroundColor Yellow
}

if ($fail -gt 0) { exit 1 } else { Write-Host "OK" -ForegroundColor Green; exit 0 }
