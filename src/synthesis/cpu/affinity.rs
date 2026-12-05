#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> isize;
    fn GetCurrentThread() -> isize;
    fn GetProcessAffinityMask(
        process: isize,
        process_mask: *mut usize,
        system_mask: *mut usize,
    ) -> i32;
    fn SetThreadAffinityMask(thread: isize, mask: usize) -> usize;
}

pub(super) fn available() -> u64 {
    #[cfg(windows)]
    {
        let mut process = 0;
        let mut system = 0;
        // Both output pointers are valid and the API accepts the process pseudo-handle.
        if unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut process, &mut system) } != 0 {
            return process as u64;
        }
    }
    0
}

pub(super) fn pin(mask: u64) -> Option<u64> {
    #[cfg(windows)]
    if let Ok(mask) = usize::try_from(mask)
        && mask != 0
    {
        // The return value is the old mask for this thread.
        let previous = unsafe { SetThreadAffinityMask(GetCurrentThread(), mask) };
        return (previous != 0).then_some(previous as u64);
    }
    let _ = mask;
    None
}
