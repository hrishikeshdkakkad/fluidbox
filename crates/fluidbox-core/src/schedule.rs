//! Cron schedule domain (design doc §6.2). Pure: parsing, validation, and
//! DST-correct next-fire computation — no clock, no I/O; the scheduler
//! worker supplies `now`. §17 #5 (settled 2026-07-10): overlap default
//! `allow`, missed-run default `skip`; catch_up fires exactly ONE run —
//! fire-all-missed is a thundering herd and is not representable here.

use chrono::{DateTime, LocalResult, TimeDelta, TimeZone, Utc};
use chrono_tz::{GapInfo, Tz};
use std::str::FromStr;

/// What happens when a firing (or API invoke) comes due while a previous
/// run of the same subscription is still active. Enforced for ALL
/// invocations inside `run_service::create_run`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConcurrencyPolicy {
    #[default]
    Allow,
    SkipIfRunning,
    Replace,
}

impl ConcurrencyPolicy {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "allow" => Some(Self::Allow),
            "skip_if_running" => Some(Self::SkipIfRunning),
            "replace" => Some(Self::Replace),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::SkipIfRunning => "skip_if_running",
            Self::Replace => "replace",
        }
    }
}

/// What happens when the scheduler discovers fire times in the past
/// (control plane down, or the subscription was disabled across them).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MissedRunPolicy {
    #[default]
    Skip,
    CatchUp,
}

impl MissedRunPolicy {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "skip" => Some(Self::Skip),
            "catch_up" => Some(Self::CatchUp),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::CatchUp => "catch_up",
        }
    }
}

/// A parsed cron expression bound to an explicit IANA timezone. The `cron`
/// crate wants a seconds field, so a 5-field expression gets
/// second 0 prepended; 6/7-field expressions pass through — the seconds
/// field doubles as the e2e fire-fast seam (sub-minute cadence).
/// Weekdays use SUN=1 through SAT=7, and both day fields must match.
/// Preserve these rules for expressions already stored in the database.
pub struct CronSchedule {
    schedule: cron::Schedule,
    tz: Tz,
}

impl CronSchedule {
    pub fn parse(cron_expr: &str, timezone: &str) -> Result<Self, String> {
        let tz = Tz::from_str(timezone).map_err(|_| {
            format!(
                "unknown timezone '{timezone}' (use an IANA name like 'America/New_York' or 'UTC')"
            )
        })?;
        let expr = cron_expr.trim();
        let normalized = match expr.split_whitespace().count() {
            5 => format!("0 {expr}"),
            6 | 7 => expr.to_string(),
            n => {
                return Err(format!(
                    "cron expression has {n} fields; want 5 (min hour dom mon dow) or 6-7 (with seconds)"
                ));
            }
        };
        let schedule = cron::Schedule::from_str(&normalized).map_err(|e| {
            format!(
                "invalid cron expression: {e}. Use named weekdays (SUN–SAT) when importing cron. FluidBox numbers weekdays 1 (SUN) through 7 (SAT)."
            )
        })?;
        Ok(Self { schedule, tz })
    }

    /// Next matching UTC instant strictly after `after`. Repeated local
    /// times match twice, and nonexistent local times are skipped.
    pub fn next_fire_after(&self, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let wall_time = after.with_timezone(&self.tz).naive_local();
        let next = self.next_from_wall_time(wall_time.and_utc(), after);
        let LocalResult::Ambiguous(first, second) = self.tz.from_local_datetime(&wall_time) else {
            return next;
        };
        if first.to_utc() != after {
            return next;
        }

        // During the first pass through a repeated hour, the next match
        // may be at an earlier wall time during the second pass. Find the
        // offset change between the two occurrences of this wall time.
        let (mut start, mut end) = (first.timestamp(), second.timestamp());
        while end - start > 1 {
            let midpoint = start + (end - start) / 2;
            let time = DateTime::from_timestamp(midpoint, 0)?;
            if time.with_timezone(&self.tz).offset() == first.offset() {
                start = midpoint;
            } else {
                end = midpoint;
            }
        }
        let transition = DateTime::from_timestamp(end, 0)?;
        let just_before_repeat =
            transition.with_timezone(&self.tz).naive_local().and_utc() - TimeDelta::seconds(1);
        let repeated =
            self.next_from_wall_time(just_before_repeat, transition - TimeDelta::seconds(1));
        next.into_iter().chain(repeated).min()
    }

    fn next_from_wall_time(
        &self,
        mut wall_cursor: DateTime<Utc>,
        after: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        // Enumerate wall times on a fixed-offset calendar. Resolve each
        // through the actual timezone to avoid the cron iterator's local
        // ordering during an offset change.
        loop {
            let wall_time = self.schedule.after(&wall_cursor).next()?.naive_utc();
            let next = match self.tz.from_local_datetime(&wall_time) {
                LocalResult::Single(time) => Some(time.to_utc()).filter(|&time| time > after),
                LocalResult::Ambiguous(first, second) => [first.to_utc(), second.to_utc()]
                    .into_iter()
                    .find(|&time| time > after),
                LocalResult::None => {
                    let gap_end = GapInfo::new(&wall_time, &self.tz)?.end?;
                    wall_cursor = gap_end.naive_local().and_utc() - TimeDelta::seconds(1);
                    continue;
                }
            };
            if next.is_some() {
                return next;
            }
            wall_cursor = wall_time.and_utc();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    #[test]
    fn policies_parse_and_roundtrip() {
        assert_eq!(
            ConcurrencyPolicy::parse("allow"),
            Some(ConcurrencyPolicy::Allow)
        );
        assert_eq!(
            ConcurrencyPolicy::parse("skip_if_running"),
            Some(ConcurrencyPolicy::SkipIfRunning)
        );
        assert_eq!(
            ConcurrencyPolicy::parse("replace"),
            Some(ConcurrencyPolicy::Replace)
        );
        assert_eq!(ConcurrencyPolicy::parse("sometimes"), None);
        assert_eq!(ConcurrencyPolicy::default().as_str(), "allow"); // §17 #5
        assert_eq!(MissedRunPolicy::parse("skip"), Some(MissedRunPolicy::Skip));
        assert_eq!(
            MissedRunPolicy::parse("catch_up"),
            Some(MissedRunPolicy::CatchUp)
        );
        assert_eq!(MissedRunPolicy::parse("fire_all"), None);
        assert_eq!(MissedRunPolicy::default().as_str(), "skip"); // §17 #5
    }

    #[test]
    fn five_field_cron_is_normalized_and_six_field_passes_through() {
        // Standard cron (no seconds) — fires at second 0.
        let s = CronSchedule::parse("*/5 * * * *", "UTC").unwrap();
        let n = s.next_fire_after(utc("2026-07-10T00:01:00Z")).unwrap();
        assert_eq!(n, utc("2026-07-10T00:05:00Z"));
        // Seconds field (the e2e fire-fast seam).
        let s = CronSchedule::parse("*/5 * * * * *", "UTC").unwrap();
        let n = s.next_fire_after(utc("2026-07-10T00:00:01Z")).unwrap();
        assert_eq!(n, utc("2026-07-10T00:00:05Z"));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(CronSchedule::parse("*/5 * * * *", "Mars/Olympus").is_err());
        assert!(CronSchedule::parse("not a cron", "UTC").is_err());
        assert!(CronSchedule::parse("* * * *", "UTC").is_err()); // 4 fields
        assert!(CronSchedule::parse("99 * * * * *", "UTC").is_err()); // bad seconds
    }

    #[test]
    fn imported_cron_keeps_the_fluidbox_day_rules() {
        let after = utc("2028-12-20T00:00:00Z");
        for (day, expected) in [
            ("1", "2028-12-24T09:00:00Z"),
            ("SUN", "2028-12-24T09:00:00Z"),
            ("MON", "2028-12-25T09:00:00Z"),
            ("7", "2028-12-23T09:00:00Z"),
            ("SAT", "2028-12-23T09:00:00Z"),
        ] {
            let schedule = CronSchedule::parse(&format!("0 9 * * {day}"), "UTC").unwrap();
            assert_eq!(
                schedule.next_fire_after(after),
                Some(utc(expected)),
                "{day}"
            );
        }
        let Err(error) = CronSchedule::parse("0 9 * * 0", "UTC") else {
            panic!("weekday 0 should fail validation");
        };
        assert!(error.contains("Use named weekdays"));
        let both = CronSchedule::parse("0 9 15 * MON", "UTC").unwrap();
        assert_eq!(
            both.next_fire_after(after),
            Some(utc("2029-01-15T09:00:00Z"))
        );
    }

    #[test]
    fn next_fire_is_dst_correct() {
        // America/New_York springs forward 2026-03-08 (EST -5 → EDT -4).
        // Daily 09:30 local must be 14:30Z before and 13:30Z after.
        let s = CronSchedule::parse("0 30 9 * * *", "America/New_York").unwrap();
        assert_eq!(
            s.next_fire_after(utc("2026-03-06T00:00:00Z")).unwrap(),
            utc("2026-03-06T14:30:00Z")
        );
        assert_eq!(
            s.next_fire_after(utc("2026-03-09T00:00:00Z")).unwrap(),
            utc("2026-03-09T13:30:00Z")
        );
        // Fixed +05:30 offset (no DST): 09:00 Kolkata = 03:30Z.
        let s = CronSchedule::parse("0 0 9 * * *", "Asia/Kolkata").unwrap();
        assert_eq!(
            s.next_fire_after(utc("2026-07-10T00:00:00Z")).unwrap(),
            utc("2026-07-10T03:30:00Z")
        );
    }

    #[test]
    fn next_fire_is_strictly_after() {
        let s = CronSchedule::parse("*/5 * * * * *", "UTC").unwrap();
        // `after` exactly on a fire boundary → the NEXT slot, never the same.
        let n = s.next_fire_after(utc("2026-07-10T00:00:05Z")).unwrap();
        assert_eq!(n, utc("2026-07-10T00:00:10Z"));
    }

    #[test]
    fn chicago_fall_back_matches_both_occurrences_in_utc_order() {
        let schedule = CronSchedule::parse("15,45 1 * * *", "America/Chicago").unwrap();
        let mut after = utc("2028-11-05T05:59:59Z");
        for expected in [
            "2028-11-05T06:15:00Z",
            "2028-11-05T06:45:00Z",
            "2028-11-05T07:15:00Z",
            "2028-11-05T07:45:00Z",
            "2028-11-06T07:15:00Z",
        ] {
            let next = schedule.next_fire_after(after).unwrap();
            assert!(next > after);
            assert_eq!(next, utc(expected));
            after = next;
        }
        assert_eq!(
            schedule.next_fire_after(utc("2028-11-05T07:00:00Z")),
            Some(utc("2028-11-05T07:15:00Z"))
        );
    }

    #[test]
    fn chicago_spring_forward_skips_the_missing_hour() {
        let schedule = CronSchedule::parse("30 2 * * *", "America/Chicago").unwrap();
        let after = utc("2028-03-11T08:30:00Z");
        assert_eq!(
            schedule.next_fire_after(after),
            Some(utc("2028-03-13T07:30:00Z"))
        );

        let every_second = CronSchedule::parse("* * * * * *", "America/Chicago").unwrap();
        assert_eq!(
            every_second.next_fire_after(utc("2028-03-12T07:59:59.999Z")),
            Some(utc("2028-03-12T08:00:00Z"))
        );
    }

    #[test]
    fn fall_back_does_not_assume_the_clock_repeats_a_full_hour() {
        let schedule = CronSchedule::parse("30 1 * * *", "Australia/Lord_Howe").unwrap();
        assert_eq!(
            schedule.next_fire_after(utc("2028-04-01T14:45:00Z")),
            Some(utc("2028-04-01T15:00:00Z"))
        );
    }
}
