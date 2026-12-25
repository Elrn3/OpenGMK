use crate::{gml::Value, math::Real};
use time::{OffsetDateTime, PrimitiveDateTime, UtcOffset};

/// Sleep for T minus 1 millisecond, and busywait for the rest of the duration.
pub fn sleep(dur: std::time::Duration) {
    // TODO: find a more precise way to sleep?
    let begin = std::time::Instant::now();
    if let Some(sleep_time) = dur.checked_sub(std::time::Duration::from_millis(1)) {
        std::thread::sleep(sleep_time);
    }
    while std::time::Instant::now() < begin + dur {}
}

fn epoch() -> PrimitiveDateTime {
    time::macros::date!(1899 - 12 - 30).midnight()
}

/// How far local time is ahead of UTC
pub fn local_offset() -> UtcOffset {
    // IWannaOpen: on Android the time crate doesn't tell, as another thread could be changing the environment while it
    // looks. Nothing in the app does, and Android's own library takes care of its other threads.
    #[cfg(target_os = "android")]
    {
        let now = OffsetDateTime::now_utc().unix_timestamp() as libc::time_t;
        let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
        if unsafe { !libc::localtime_r(&now, local.as_mut_ptr()).is_null() } {
            let seconds = unsafe { local.assume_init() }.tm_gmtoff as i32;
            return UtcOffset::from_whole_seconds(seconds).unwrap_or(UtcOffset::UTC)
        }
    }
    UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC)
}

fn now() -> time::OffsetDateTime {
    OffsetDateTime::now_utc() + time::Duration::seconds(local_offset().whole_seconds().into())
}

pub fn now_as_nanos() -> u128 {
    let datetime = now();
    datetime.unix_timestamp_nanos().try_into().unwrap_or(0)
}

fn i32_to_month(m: i32) -> Option<time::Month> {
    use time::Month::*;
    Some(match m {
        1 => January,
        2 => February,
        3 => March,
        4 => April,
        5 => May,
        6 => June,
        7 => July,
        8 => August,
        9 => September,
        10 => October,
        11 => November,
        12 => December,
        _ => return None,
    })
}

/// How many days a month has
pub fn days_in_month(year: i32, month: i32) -> u32 {
    i32_to_month(month).map_or(30, |month| time::util::days_in_month(month, year).into())
}

/// IWannaOpen: how many days lie between two times
pub fn days_apart((first, second): (Real, Real)) -> f64 {
    (first.into_inner() - second.into_inner()).abs()
}

/// IWannaOpen: -1, 0 or 1 if the first time is before, the same as or after the second. Less than a millisecond between
/// them doesn't count, as in Delphi's CompareDateTime.
pub fn compare(first: f64, second: f64) -> f64 {
    if (first - second).abs() < 1.0 / 86400000.0 { 0.0 } else { (first - second).signum() }
}

/// IWannaOpen: the same time of the same day some months later, or of the month's last day if it doesn't have that one
pub fn add_months(datetime: Real, amount: i32) -> Real {
    let date = DateTime::from(datetime);
    let months = date.year() * 12 + date.month() as i32 - 1;
    let months = months.saturating_add(amount);
    let (year, month) = (months.div_euclid(12), months.rem_euclid(12) + 1);
    let day = date.day().min(days_in_month(year, month));
    match DateTime::from_ymd(year, month, day as i32) {
        Some(date) => Real::from(date) + datetime.fract(),
        None => datetime,
    }
}

pub struct DateTime(PrimitiveDateTime);

impl DateTime {
    pub fn now() -> Self {
        let dt = now();
        Self(dt.date().with_time(dt.time()))
    }

    pub fn from_nanos(nanos: u128) -> Self {
        // manual unix timestamp because we need a PrimitiveDateTime
        // also split into seconds and nanos because time::Duration::nanoseconds takes an i64
        Self(time::macros::date!(1970 - 1 - 1).midnight()
            + time::Duration::new((nanos / 1_000_000_000) as _, (nanos % 1_000_000_000) as _))
    }

    pub fn date(&self) -> Self {
        Self(self.0.date().midnight())
    }

    pub fn time(&self) -> Self {
        Self(epoch().date().with_time(self.0.time()))
    }

    pub fn from_ymd(y: i32, m: i32, d: i32) -> Option<Self> {
        // GM doesn't support BCE so we won't either
        time::Date::from_calendar_date(y, i32_to_month(m)?, d as _).ok().map(|d| Self(d.midnight()))
    }

    pub fn from_hms(h: i32, m: i32, s: i32) -> Option<Self> {
        epoch().date().with_hms(h as _, m as _, s as _).ok().map(|dt| Self(dt))
    }

    pub fn from_ymdhms(y: i32, mo: i32, d: i32, h: i32, mi: i32, s: i32) -> Option<Self> {
        time::Date::from_calendar_date(y, i32_to_month(mo)?, d as _)
                .and_then(|d| d.with_hms(h as _, mi as _, s as _))
                .ok()
                .map(Self)
    }

    pub fn year(&self) -> i32 {
        self.0.date().year()
    }

    pub fn month(&self) -> u32 {
        (self.0.date().month() as u8).into()
    }

    pub fn day(&self) -> u32 {
        self.0.date().day().into()
    }

    pub fn day_of_year(&self) -> u32 {
        self.0.date().ordinal().into()
    }

    pub fn hour_of_year(&self) -> u32 {
        (self.day_of_year() - 1) * 24 + u32::from(self.0.time().hour())
    }

    pub fn minute_of_year(&self) -> u32 {
        self.hour_of_year() * 60 + u32::from(self.0.time().minute())
    }

    pub fn second_of_year(&self) -> u32 {
        self.minute_of_year() * 60 + u32::from(self.0.time().second())
    }

    pub fn hour(&self) -> u32 {
        self.0.time().hour().into()
    }

    pub fn minute(&self) -> u32 {
        self.0.time().minute().into()
    }

    pub fn second(&self) -> u32 {
        self.0.time().second().into()
    }

    pub fn week(&self) -> u32 {
        self.0.iso_week().into()
    }

    pub fn weekday(&self) -> u32 {
        self.0.weekday().number_from_sunday().into()
    }

    /// IWannaOpen: the date as Windows writes it in a language by default (1041 is Japanese; the others the app speaks
    /// or games ask for aren't told apart from English)
    pub fn date_text(&self, language: u32) -> String {
        let (year, month, day) = (self.year(), self.month(), self.day());
        match language {
            1041 => format!("{:04}/{:02}/{:02}", year, month, day),
            _ => format!("{}/{}/{:04}", month, day, year),
        }
    }

    /// IWannaOpen: the time as Windows writes it in a language by default
    pub fn time_text(&self, language: u32) -> String {
        let (hour, minute, second) = (self.hour(), self.minute(), self.second());
        match language {
            1041 => format!("{}:{:02}:{:02}", hour, minute, second),
            _ => {
                let half = if hour < 12 { "AM" } else { "PM" };
                format!("{}:{:02}:{:02} {}", (hour + 11) % 12 + 1, minute, second, half)
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months_and_texts() {
        let time = |y, mo, d, h, mi, s| Real::from(DateTime::from_ymdhms(y, mo, d, h, mi, s).unwrap());
        let january = time(2024, 1, 31, 15, 4, 5);
        let ymd = |x: Real| (DateTime::from(x).year(), DateTime::from(x).month(), DateTime::from(x).day());
        assert_eq!(ymd(add_months(january, 1)), (2024, 2, 29));
        assert_eq!(ymd(add_months(january, 13)), (2025, 2, 28));
        assert_eq!(ymd(add_months(january, -2)), (2023, 11, 30));
        assert_eq!(add_months(january, 12).fract(), january.fract());
        let afternoon = DateTime::from_ymdhms(2024, 1, 31, 15, 4, 5).unwrap();
        assert_eq!((afternoon.date_text(1041), afternoon.time_text(1041)), ("2024/01/31".into(), "15:04:05".into()));
        assert_eq!((afternoon.date_text(1033), afternoon.time_text(1033)), ("1/31/2024".into(), "3:04:05 PM".into()));
        let midnight = DateTime::from_hms(0, 7, 9).unwrap();
        assert_eq!((midnight.time_text(1041), midnight.time_text(1033)), ("0:07:09".into(), "12:07:09 AM".into()));
        assert_eq!((compare(1.0, 2.0), compare(2.0, 1.0), compare(1.0, 1.000000001)), (-1.0, 1.0, 0.0));
    }
}

impl From<DateTime> for Real {
    fn from(dt: DateTime) -> Self {
        // calculate the ipart and fpart separately for maybe better precision?
        let ipart = Real::from((dt.0 - epoch()).whole_days() as f64);
        let fpart = Real::from((dt.time().0 - epoch()).whole_milliseconds() as f64) / Real::from(86400000);
        // the time part is the abs(fract()) of the datetime so that part increases backwards before the epoch
        if dt.0 >= epoch() { ipart + fpart } else { ipart - 1.into() - fpart }
    }
}

impl From<DateTime> for Value {
    fn from(dt: DateTime) -> Self {
        Real::from(dt).into()
    }
}

impl From<Real> for DateTime {
    fn from(dt: Real) -> Self {
        let days = time::Duration::days(dt.trunc().to_i32().into());
        let ms = time::Duration::milliseconds((dt.fract() * Real::from(86400000)).floor().to_i32().into());
        // negate the time (see the inverse function for explanation)
        Self(epoch() + days + if dt > 0.into() { ms } else { -ms })
    }
}
