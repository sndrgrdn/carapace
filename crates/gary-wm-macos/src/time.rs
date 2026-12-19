/// Monotonic uptime in nanoseconds, excluding system sleep (`CLOCK_UPTIME_RAW`).
#[must_use]
pub fn uptime_nanos() -> u64 {
    // SAFETY: `t` is a valid stack `timespec` initialized by `clock_gettime`.
    let now = unsafe {
        let mut t: libc::timespec = std::mem::zeroed();
        if libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &raw mut t) != 0 {
            return 0;
        }
        t
    };
    let s = u64::try_from(now.tv_sec).unwrap_or(0);
    let ns = u64::try_from(now.tv_nsec).unwrap_or(0);
    s.saturating_mul(1_000_000_000).saturating_add(ns)
}

/// Local wall-clock timestamp formatted as `HH:MM:SS.mmm`.
#[must_use]
pub fn local_time_stamp() -> String {
    // SAFETY: `now` and `l` are valid stack structs; `localtime_r` is reentrant.
    let [h, m, s, ms] = unsafe {
        let (mut now, mut l): (libc::timespec, libc::tm) = std::mem::zeroed();
        if libc::clock_gettime(libc::CLOCK_REALTIME, &raw mut now) == 0
            && !libc::localtime_r(&raw const now.tv_sec, &raw mut l).is_null()
        {
            let ms = i32::try_from(now.tv_nsec / 1_000_000).unwrap_or(0);
            [l.tm_hour, l.tm_min, l.tm_sec, ms]
        } else {
            [0; 4]
        }
    };
    let (h, m, s, ms) = (
        h.clamp(0, 99),
        m.clamp(0, 99),
        s.clamp(0, 99),
        ms.clamp(0, 999),
    );
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}
