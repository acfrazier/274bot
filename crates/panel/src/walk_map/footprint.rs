//! Process memory footprint probe used for map renderer profiling.

/// macOS `proc_pid_rusage` v4 physical footprint. Other platforms use RSS.
pub fn phys_footprint_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: `rusage_info_v4` is a plain C struct for which all-zero is a
        // valid value; `proc_pid_rusage` writes only into `info` for our own
        // pid, and `info` outlives the call.
        unsafe {
            let mut info: libc::rusage_info_v4 = std::mem::zeroed();
            let rc = libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V4,
                &mut info as *mut libc::rusage_info_v4 as *mut libc::rusage_info_t,
            );
            if rc != 0 {
                return None;
            }
            let n = info.ri_phys_footprint;
            if n == 0 {
                None
            } else {
                Some(n)
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        match frontend_core::resources::probe_process() {
            frontend_core::resources::ProcessProbe::Sampled { resident, .. } => resident,
            _ => None,
        }
    }
}
