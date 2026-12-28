//! This process's memory, in bytes.

/// Physical footprint: the "Memory" column in Activity Monitor.
#[cfg(target_os = "macos")]
pub fn used() -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
    // SAFETY: the buffer is a `rusage_info_v4`, matching the flavor we ask for,
    // and it is only read after the call reports success.
    unsafe {
        let status = libc::proc_pid_rusage(
            std::process::id() as libc::c_int,
            libc::RUSAGE_INFO_V4,
            info.as_mut_ptr().cast(),
        );
        (status == 0).then(|| info.assume_init().ri_phys_footprint)
    }
}

/// Private memory. Shared library pages are left out, as on macOS.
#[cfg(target_os = "linux")]
pub fn used() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("RssAnon:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib * 1024)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn used() -> Option<u64> {
    None
}
