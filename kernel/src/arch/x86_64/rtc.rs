//! CMOS real-time clock (RTC) reading on x86_64.
//!
//! Provides wall-clock time for `clock_gettime(CLOCK_REALTIME)` / `time()`.
//! The clock is read through I/O ports 0x70 (index) / 0x71 (data).

use x86_64::instructions::port::Port;

const CMOS_ADDR: u16 = 0x70;
const CMOS_DATA: u16 = 0x71;

fn cmos_read(reg: u8) -> u8 {
    unsafe {
        let mut addr = Port::<u8>::new(CMOS_ADDR);
        let mut data = Port::<u8>::new(CMOS_DATA);
        addr.write(reg & 0x7F);
        data.read()
    }
}

/// Convert a packed BCD byte (e.g. 0x42) to binary (42).
pub fn bcd_to_bin(v: u8) -> u8 {
    (v >> 4) * 10 + (v & 0x0F)
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Convert a UTC civil date/time to Unix epoch seconds (0 if before 1970).
pub fn civil_to_unix(year: u16, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> u64 {
    if month == 0 || month > 12 || day == 0 || day > 31 || hour > 23 || minute > 59 || second > 60 {
        return 0;
    }
    let days = days_from_civil(year as i64, month as i64, day as i64);
    if days < 0 {
        return 0;
    }
    let secs = days as u64 * 86_400 + hour as u64 * 3600 + minute as u64 * 60 + second as u64;
    secs
}

/// Broken-down RTC datetime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RtcDateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// Read the RTC. Returns `None` if the values are obviously invalid.
pub fn read_rtc() -> Option<RtcDateTime> {
    // Wait for any update-in-progress to finish (reg A bit 7).
    for _ in 0..100_000 {
        if cmos_read(0x0A) & 0x80 == 0 {
            break;
        }
    }
    let mut sec = cmos_read(0x00);
    let mut min = cmos_read(0x02);
    let mut hour_raw = cmos_read(0x04);
    let mut day = cmos_read(0x07);
    let mut month = cmos_read(0x08);
    let mut year = cmos_read(0x09);
    let century_raw = cmos_read(0x32);
    let reg_b = cmos_read(0x0B);
    // Re-read seconds once: if it advanced during the read, the other fields
    // may belong to the previous second — a cheap torn-read guard.
    if cmos_read(0x00) != sec {
        sec = cmos_read(0x00);
        min = cmos_read(0x02);
        hour_raw = cmos_read(0x04);
        day = cmos_read(0x07);
        month = cmos_read(0x08);
        year = cmos_read(0x09);
    }

    let binary = reg_b & 0x04 != 0;
    let is_24h = reg_b & 0x02 != 0;

    let pm_flag = hour_raw & 0x80 != 0;
    if !binary {
        sec = bcd_to_bin(sec);
        min = bcd_to_bin(min);
        hour_raw = bcd_to_bin(hour_raw & 0x7F);
        day = bcd_to_bin(day);
        month = bcd_to_bin(month);
        year = bcd_to_bin(year);
    } else {
        hour_raw &= 0x7F;
    }
    let hour = if is_24h {
        hour_raw
    } else if pm_flag {
        if hour_raw < 12 {
            hour_raw + 12
        } else {
            hour_raw
        }
    } else if hour_raw == 12 {
        0
    } else {
        hour_raw
    };

    // Full year: prefer the century register when it looks sane.
    let mut cent_bin = century_raw;
    if !binary && century_raw != 0xFF {
        cent_bin = bcd_to_bin(century_raw);
    }
    let year_u16 = if century_raw != 0 && century_raw != 0xFF && cent_bin >= 19 && cent_bin <= 21 {
        cent_bin as u16 * 100 + year as u16
    } else {
        2000 + year as u16
    };

    if month == 0 || month > 12 || day == 0 || day > 31 || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    Some(RtcDateTime {
        year: year_u16,
        month,
        day,
        hour,
        minute: min,
        second: sec,
    })
}

/// Wall-clock seconds since the Unix epoch from the RTC.
pub fn unix_time() -> Option<u64> {
    let dt = read_rtc()?;
    let t = civil_to_unix(dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second);
    if t == 0 { None } else { Some(t) }
}

#[cfg(feature = "test_mode")]
pub fn run_tests() {
    use crate::test::run_test;

    run_test("rtc_bcd_to_bin", || {
        bcd_to_bin(0x00) == 0
            && bcd_to_bin(0x09) == 9
            && bcd_to_bin(0x42) == 42
            && bcd_to_bin(0x59) == 59
            && bcd_to_bin(0x99) == 99
    });

    run_test("rtc_civil_to_unix_epoch_constants", || {
        civil_to_unix(1970, 1, 1, 0, 0, 0) == 0
            && civil_to_unix(1970, 1, 2, 0, 0, 0) == 86_400
            && civil_to_unix(2000, 1, 1, 0, 0, 0) == 946_684_800
            && civil_to_unix(2000, 3, 1, 0, 0, 0) == 951_868_800 // leap year Feb
            && civil_to_unix(2026, 12, 25, 0, 0, 0) == 1_798_156_800
            && civil_to_unix(2026, 12, 25, 15, 53, 28) == 1_798_156_800 + 15 * 3600 + 53 * 60 + 28
    });

    run_test("rtc_civil_to_unix_rejects_garbage", || {
        civil_to_unix(2026, 0, 1, 0, 0, 0) == 0
            && civil_to_unix(2026, 13, 1, 0, 0, 0) == 0
            && civil_to_unix(2026, 1, 0, 0, 0, 0) == 0
            && civil_to_unix(1969, 12, 31, 0, 0, 0) == 0
    });

    // Live RTC read: only assert plausibility (any year 2000..2100).
    run_test("rtc_read_plausible", || match read_rtc() {
        Some(dt) => dt.year >= 2000 && dt.year <= 2100 && dt.month >= 1 && dt.month <= 12,
        None => false,
    });
}
