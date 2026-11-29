// SPDX-License-Identifier: AGPL-3.0-or-later
//! The local time of day, from the C library (no time-zone crate for one clock).

use std::time::{SystemTime, UNIX_EPOCH};

/// Hour and minute in the local time zone, `secs_from_now` seconds from now.
pub fn hour_minute_in(secs_from_now: u64) -> (u32, u32) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let t = (now + secs_from_now) as i64;
    // `struct tm` starts with int tm_sec, tm_min, tm_hour on every C library; the buffer is
    // larger than the whole struct.
    let mut tm = [0i32; 16];
    // SAFETY: valid pointers; the C library writes at most sizeof(struct tm) bytes.
    let ok = unsafe { local(&t, tm.as_mut_ptr()) };
    if ok {
        (tm[2] as u32, tm[1] as u32)
    } else {
        (((t / 3600) % 24) as u32, ((t / 60) % 60) as u32)
    }
}

#[cfg(unix)]
unsafe fn local(t: &i64, tm: *mut i32) -> bool {
    unsafe extern "C" {
        fn localtime_r(t: *const i64, tm: *mut i32) -> *mut i32;
    }
    // SAFETY: see the caller.
    !unsafe { localtime_r(t, tm) }.is_null()
}

#[cfg(windows)]
unsafe fn local(t: &i64, tm: *mut i32) -> bool {
    unsafe extern "C" {
        fn _localtime64_s(tm: *mut i32, t: *const i64) -> i32;
    }
    // SAFETY: see the caller.
    unsafe { _localtime64_s(tm, t) == 0 }
}

/// The local `struct tm` fields of unix time `t` (sec, min, hour, mday, mon, year…).
fn fields(t: i64) -> Option<[i32; 16]> {
    let mut tm = [0i32; 16];
    // SAFETY: valid pointers; the C library writes at most sizeof(struct tm) bytes.
    unsafe { local(&t, tm.as_mut_ptr()) }.then_some(tm)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// The local time zone's offset from UTC now, in minutes (east positive).
pub fn utc_offset_minutes() -> i32 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let Some(tm) = fields(now) else { return 0 };
    let local = days_from_civil(tm[5] as i64 + 1900, tm[4] as i64 + 1, tm[3] as i64) * 86_400
        + tm[2] as i64 * 3600
        + tm[1] as i64 * 60
        + tm[0] as i64;
    ((local - now) / 60) as i32
}

/// "22 Nov 2026" in the app's language, the local day of unix time `t`.
pub fn medium(t: i64) -> String {
    match fields(t) {
        Some(tm) => civil_medium(i64::from(tm[5]) + 1900, (tm[4] + 1) as u32, tm[3] as u32),
        None => String::new(),
    }
}

/// "3 Nov 2026" for a `YYYY-MM-DD` day (as the server sends history days), or it unchanged.
pub fn medium_iso(iso: &str) -> String {
    let mut p = iso.splitn(3, '-');
    match (
        p.next().and_then(|y| y.parse().ok()),
        p.next().and_then(|m| m.parse().ok()),
        p.next().and_then(|d| d.parse().ok()),
    ) {
        (Some(y), Some(m @ 1..=12), Some(d)) => civil_medium(y, m, d),
        _ => iso.to_owned(),
    }
}

/// "22 Nov 2026" in the app's language.
pub fn civil_medium(year: i64, month: u32, day: u32) -> String {
    let month = match month {
        1 => i18n::tr!("Jan"),
        2 => i18n::tr!("Feb"),
        3 => i18n::tr!("Mar"),
        4 => i18n::tr!("Apr"),
        5 => i18n::tr!("May"),
        6 => i18n::tr!("Jun"),
        7 => i18n::tr!("Jul"),
        8 => i18n::tr!("Aug"),
        9 => i18n::tr!("Sep"),
        10 => i18n::tr!("Oct"),
        11 => i18n::tr!("Nov"),
        _ => i18n::tr!("Dec"),
    };
    i18n::tr!(
        "{day} {month} {year}",
        day = day,
        month = month,
        year = year
    )
}

/// `v` with `places` decimals, with the app language's decimal mark ("1,5" in French).
pub fn decimal(v: f64, places: usize) -> String {
    let s = format!("{v:.places$}");
    // Languages writing a decimal point; the others (French, German…) a comma.
    if matches!(
        i18n::language(),
        "en" | "ja" | "zh" | "ko" | "he" | "th" | "hi"
    ) {
        s
    } else {
        s.replace('.', ",")
    }
}

/// "21:47", `secs_from_now` seconds from now.
pub fn clock_in(secs_from_now: u64) -> String {
    let (h, m) = hour_minute_in(secs_from_now);
    format!("{h}:{m:02}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_time_of_day() {
        let (h, m) = super::hour_minute_in(0);
        assert!(h < 24 && m < 60);
        assert!(super::clock_in(0).len() >= 4);
        assert!(super::utc_offset_minutes().abs() <= 14 * 60);
        assert_eq!(super::medium_iso("2026-11-03"), "3 Nov 2026");
        assert_eq!(super::medium_iso("soon"), "soon");
        assert!(!super::medium(0).is_empty());
    }
}
