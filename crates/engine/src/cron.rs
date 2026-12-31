//! Five-field cron expressions (minute hour day-of-month month day-of-week).
use chrono::{DateTime, Datelike, Days, TimeZone, Timelike};

#[derive(Clone, Debug)]
pub struct Cron { minutes: u64, hours: u64, days: u64, months: u64, weekdays: u64, any_day: bool, any_weekday: bool }

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

fn field(text: &str, min: u32, max: u32, names: &[&str]) -> anyhow::Result<u64> {
    let value = |v: &str| -> anyhow::Result<u32> {
        if let Some(i) = names.iter().position(|n| v.eq_ignore_ascii_case(n)) { return Ok(i as u32 + min); }
        let n: u32 = v.parse().map_err(|_| anyhow::anyhow!("bad cron value '{v}'"))?;
        anyhow::ensure!((min..=max).contains(&n), "cron value {n} is outside {min}-{max}");
        Ok(n)
    };
    let mut bits = 0u64;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') { Some((r, s)) => (r, Some(s.parse::<u32>().ok().filter(|s| *s > 0).ok_or_else(|| anyhow::anyhow!("bad cron step '{s}'"))?)), None => (part, None) };
        let (from, to) = match range.split_once('-') {
            Some((a, b)) => (value(a)?, value(b)?),
            None if range == "*" => (min, max),
            // `5/10` means "from 5, every 10".
            None => { let v = value(range)?; (v, if step.is_some() { max } else { v }) }
        };
        anyhow::ensure!(from <= to, "cron range '{range}' is reversed");
        for v in (from..=to).step_by(step.unwrap_or(1) as usize) { bits |= 1 << v; }
    }
    Ok(bits)
}

impl Cron {
    pub fn parse(s: &str) -> anyhow::Result<Cron> {
        let f: Vec<&str> = s.split_whitespace().collect();
        anyhow::ensure!(f.len() == 5, "a cron expression has 5 fields: minute hour day month weekday");
        let mut weekdays = field(f[4], 0, 7, &WEEKDAYS)?;
        if weekdays & (1 << 7) != 0 { weekdays |= 1; }
        Ok(Cron { minutes: field(f[0], 0, 59, &[])?, hours: field(f[1], 0, 23, &[])?, days: field(f[2], 1, 31, &[])?, months: field(f[3], 1, 12, &MONTHS)?, weekdays, any_day: f[2].starts_with('*'), any_weekday: f[4].starts_with('*') })
    }

    fn day_matches(&self, d: chrono::NaiveDate) -> bool {
        let day = self.days & (1 << d.day()) != 0;
        let weekday = self.weekdays & (1 << d.weekday().num_days_from_sunday()) != 0;
        // Standard cron: two restricted day fields are alternatives.
        self.months & (1 << d.month()) != 0 && if self.any_day || self.any_weekday { day && weekday } else { day || weekday }
    }

    /// First matching minute strictly after `after`; `None` for dates that never occur.
    pub fn next_after<Z: TimeZone>(&self, after: DateTime<Z>) -> Option<DateTime<Z>> {
        let zone = after.timezone();
        let start = after.naive_local();
        let mut date = start.date();
        // Eight years covers every leap-day schedule.
        for _ in 0..366 * 8 {
            if self.day_matches(date) {
                for hour in 0..24 {
                    for minute in 0..60 {
                        if self.hours & (1 << hour) == 0 || self.minutes & (1 << minute) == 0 { continue; }
                        if date == start.date() && (hour, minute) <= (start.hour(), start.minute()) { continue; }
                        // Times skipped by a DST jump do not exist and are passed over.
                        if let Some(t) = zone.from_local_datetime(&date.and_hms_opt(hour, minute, 0)?).earliest() {
                            if t > after { return Some(t); }
                        }
                    }
                }
            }
            date = date.checked_add_days(Days::new(1))?;
        }
        None
    }
}
