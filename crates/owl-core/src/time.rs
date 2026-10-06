//! Scenario time.
//!
//! Everything in OWL is timed against the scenario clock, never wall time.
//! `ScenarioTime` is a point on that clock, serialised as `HH:MMZ` so it round
//! trips through the seed, the database and tool payloads unchanged.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

/// A scenario instant, held as whole milliseconds since 00:00Z of scenario day
/// one. Milliseconds keep `now + 23.93 min` exact enough that flooring to the
/// minute is never a coin flip.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScenarioTime(i64);

impl ScenarioTime {
    pub const fn from_millis(ms: i64) -> Self {
        Self(ms)
    }

    pub const fn millis(self) -> i64 {
        self.0
    }

    pub fn from_hms(h: i64, m: i64, s: i64) -> Self {
        Self(((h * 60 + m) * 60 + s) * 1000)
    }

    /// Parse `HH:MMZ`, `HH:MM:SSZ` or the same without the trailing `Z`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let body = raw.trim().trim_end_matches(['Z', 'z']);
        let mut parts = body.split(':');
        let h: i64 = parts
            .next()
            .ok_or("missing hour")?
            .parse()
            .map_err(|_| format!("bad hour in {raw:?}"))?;
        let m: i64 = parts
            .next()
            .ok_or("missing minute")?
            .parse()
            .map_err(|_| format!("bad minute in {raw:?}"))?;
        let s: i64 = match parts.next() {
            Some(s) => s.parse().map_err(|_| format!("bad second in {raw:?}"))?,
            None => 0,
        };
        if parts.next().is_some() {
            return Err(format!("too many fields in {raw:?}"));
        }
        if !(0..24).contains(&h) || !(0..60).contains(&m) || !(0..60).contains(&s) {
            return Err(format!("out of range: {raw:?}"));
        }
        Ok(Self::from_hms(h, m, s))
    }

    pub fn plus_minutes(self, minutes: f64) -> Self {
        Self(self.0 + (minutes * 60_000.0).round() as i64)
    }

    pub fn plus_seconds(self, seconds: f64) -> Self {
        Self(self.0 + (seconds * 1000.0).round() as i64)
    }

    /// Signed difference in minutes, `self - other`.
    pub fn minutes_since(self, other: Self) -> f64 {
        (self.0 - other.0) as f64 / 60_000.0
    }

    /// Drop seconds and milliseconds. Every deadline OWL reports is floored:
    /// a decision time of 05:56:55 is advertised as 05:56, never 05:57.
    pub fn floor_to_minute(self) -> Self {
        Self(self.0.div_euclid(60_000) * 60_000)
    }

    /// `HH:MMZ`, the form used everywhere a time is shown.
    pub fn hhmm(self) -> String {
        let total = self.0.div_euclid(60_000);
        format!("{:02}:{:02}Z", total.div_euclid(60) % 24, total.rem_euclid(60))
    }

    /// `HH:MM:SSZ`, used by the audit trail where the extra precision matters.
    pub fn hhmmss(self) -> String {
        let total = self.0.div_euclid(1000);
        format!(
            "{:02}:{:02}:{:02}Z",
            total.div_euclid(3600) % 24,
            total.div_euclid(60).rem_euclid(60),
            total.rem_euclid(60)
        )
    }
}

impl fmt::Display for ScenarioTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hhmm())
    }
}

impl Serialize for ScenarioTime {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.hhmm())
    }
}

impl<'de> Deserialize<'de> for ScenarioTime {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        Self::parse(&raw).map_err(D::Error::custom)
    }
}

/// The scenario clock, owned by the player and read by every server.
///
/// `offset` absorbs `set_time` jumps and the time accumulated across pauses, so
/// `now()` stays monotonic across a pause/resume pair.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ClockState {
    /// Scenario time the clock reads when `elapsed_wall_s` is zero.
    pub start: ScenarioTime,
    /// Scenario seconds per wall second.
    pub speed_factor: f64,
    pub paused: bool,
    /// Scenario seconds added on top of `start + elapsed * speed`.
    pub offset_s: f64,
}

impl ClockState {
    pub fn at(t: ScenarioTime) -> Self {
        Self {
            start: t,
            speed_factor: 0.0,
            paused: true,
            offset_s: 0.0,
        }
    }

    pub fn now(&self, elapsed_wall_s: f64) -> ScenarioTime {
        let advanced = if self.paused {
            0.0
        } else {
            elapsed_wall_s * self.speed_factor
        };
        self.start.plus_seconds(advanced + self.offset_s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_the_seed_forms() {
        assert_eq!(ScenarioTime::parse("05:33Z").unwrap().hhmm(), "05:33Z");
        assert_eq!(ScenarioTime::parse("05:12").unwrap().hhmm(), "05:12Z");
        assert_eq!(
            ScenarioTime::parse("06:08:44Z").unwrap().hhmmss(),
            "06:08:44Z"
        );
        assert!(ScenarioTime::parse("25:00Z").is_err());
        assert!(ScenarioTime::parse("05:60Z").is_err());
    }

    #[test]
    fn deadlines_floor_rather_than_round() {
        // 05:33 + 23.93 min is 05:56:55.8 — advertised as 05:56.
        let t = ScenarioTime::parse("05:33Z").unwrap().plus_minutes(23.93);
        assert_eq!(t.floor_to_minute().hhmm(), "05:56Z");
    }

    #[test]
    fn minutes_since_is_signed() {
        let a = ScenarioTime::parse("05:33Z").unwrap();
        let b = ScenarioTime::parse("06:10Z").unwrap();
        assert_eq!(b.minutes_since(a), 37.0);
        assert_eq!(a.minutes_since(b), -37.0);
    }

    #[test]
    fn a_paused_clock_does_not_advance() {
        let c = ClockState::at(ScenarioTime::parse("05:33Z").unwrap());
        assert_eq!(c.now(0.0), c.now(10_000.0));
    }

    #[test]
    fn speed_factor_four_runs_four_times_wall_time() {
        let c = ClockState {
            start: ScenarioTime::parse("05:12Z").unwrap(),
            speed_factor: 4.0,
            paused: false,
            offset_s: 0.0,
        };
        // 21 scenario minutes (05:12 -> 05:33) takes 315 wall seconds at 4x.
        assert_eq!(c.now(315.0).hhmm(), "05:33Z");
    }
}
