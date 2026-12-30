//! Local-timezone presentation of Unix timestamps (std-only; Windows uses the OS zone rules).
use crate::domain::{civil_from_days, days_from_civil};

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// Seconds east of UTC for the local zone at the given instant (0 when unknown).
#[cfg(windows)]
pub fn local_offset(epoch: i64) -> i64 {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        dow: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        ms: u16,
    }
    unsafe extern "system" {
        fn SystemTimeToTzSpecificLocalTime(zone: *const core::ffi::c_void, utc: *const SystemTime, local: *mut SystemTime) -> i32;
    }
    // Valid FILETIME range starts in 1601; stay well inside it.
    if !(0..=253_402_300_799).contains(&epoch) {
        return 0;
    }
    let (y, m, d) = civil_from_days(epoch.div_euclid(86400));
    let s = epoch.rem_euclid(86400);
    let utc = SystemTime {
        year: y as u16,
        month: m as u16,
        day: d as u16,
        hour: (s / 3600) as u16,
        minute: ((s % 3600) / 60) as u16,
        second: (s % 60) as u16,
        ..Default::default()
    };
    let mut local = SystemTime::default();
    // SAFETY: both pointers reference live, correctly laid-out SYSTEMTIME values; a null zone means the current zone.
    let ok = unsafe { SystemTimeToTzSpecificLocalTime(core::ptr::null(), &utc, &mut local) };
    if ok == 0 {
        return 0;
    }
    let local_secs = days_from_civil(local.year as i64, local.month as i64, local.day as i64) * 86400
        + local.hour as i64 * 3600
        + local.minute as i64 * 60
        + local.second as i64;
    local_secs - epoch
}

#[cfg(not(windows))]
pub fn local_offset(_epoch: i64) -> i64 {
    0
}

pub fn now_epoch() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Adaptive, concise rendering of a timestamp relative to `now`, in the zone given by `offset`.
/// `compact` drops the clock time and weekday-style words to save columns.
pub fn format_when(epoch: i64, now: i64, offset: impl Fn(i64) -> i64, compact: bool) -> String {
    let local = epoch + offset(epoch);
    let local_now = now + offset(now);
    let (day, secs) = (local.div_euclid(86400), local.rem_euclid(86400));
    let today = local_now.div_euclid(86400);
    let clock = format!("{:02}:{:02}", secs / 3600, (secs % 3600) / 60);
    let (y, m, d) = civil_from_days(day);
    let (ny, ..) = civil_from_days(today);
    match today - day {
        0 if compact => clock,
        0 => format!("Today, {clock}"),
        1 if compact => "Yesterday".into(),
        1 => format!("Yesterday, {clock}"),
        _ if y == ny && compact => format!("{} {d:02}", MONTHS[(m - 1) as usize]),
        _ if y == ny => format!("{} {d:02}, {clock}", MONTHS[(m - 1) as usize]),
        _ if compact => format!("{y:04}-{m:02}-{d:02}"),
        _ => format!("{y:04}-{m:02}-{d:02} {clock}"),
    }
}

/// Local `YYYY-MM-DD HH:MM` with the zone offset, e.g. `2026-12-04 18:13 (UTC-05:00)`.
pub fn format_exact(epoch: i64, offset: impl Fn(i64) -> i64) -> String {
    let off = offset(epoch);
    let local = epoch + off;
    let (day, secs) = (local.div_euclid(86400), local.rem_euclid(86400));
    let (y, m, d) = civil_from_days(day);
    let sign = if off < 0 { '-' } else { '+' };
    let a = off.abs();
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} (UTC{sign}{:02}:{:02})", secs / 3600, (secs % 3600) / 60, a / 3600, (a % 3600) / 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(y: i64, m: i64, d: i64, h: i64, mi: i64) -> i64 {
        days_from_civil(y, m, d) * 86400 + h * 3600 + mi * 60
    }

    #[test]
    fn formats_relative_to_now_in_local_zone() {
        let off = |_| -5 * 3600; // UTC-5
        let now = ts(2026, 12, 6, 15, 0); // 10:00 local on Dec 6
        assert_eq!(format_when(ts(2026, 12, 6, 13, 30), now, off, false), "Today, 08:30");
        assert_eq!(format_when(ts(2026, 12, 6, 3, 0), now, off, false), "Yesterday, 22:00", "crosses local midnight");
        assert_eq!(format_when(ts(2026, 12, 4, 23, 13), now, off, false), "Dec 04, 18:13");
        assert_eq!(format_when(ts(2025, 12, 4, 23, 13), now, off, false), "2025-12-04 18:13");
        assert_eq!(format_when(ts(2026, 12, 6, 13, 30), now, off, true), "08:30");
        assert_eq!(format_when(ts(2026, 12, 4, 23, 13), now, off, true), "Dec 04");
        assert_eq!(format_when(ts(2025, 12, 4, 23, 13), now, off, true), "2025-12-04");
    }

    #[test]
    fn exact_includes_offset() {
        assert_eq!(format_exact(ts(2026, 12, 4, 23, 13), |_| -5 * 3600), "2026-12-04 18:13 (UTC-05:00)");
        assert_eq!(format_exact(ts(2026, 12, 4, 23, 13), |_| 0), "2026-12-04 23:13 (UTC+00:00)");
    }

    #[test]
    fn os_offset_is_sane() {
        let off = local_offset(ts(2026, 7, 1, 12, 0));
        assert!((-14 * 3600..=14 * 3600).contains(&off));
        assert_eq!(local_offset(-1), 0);
    }
}
