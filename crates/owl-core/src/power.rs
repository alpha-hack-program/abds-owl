//! The abstract combat-power model.
//!
//! Enemy strength is never a single number: the seed gives count ranges
//! (`B_range`, `INF_range`) and every ratio carries them through. Collapsing a
//! range into one value is the "false precision" failure the scene is built to
//! avoid, so `PowerRange` is the only way to express enemy power here.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::geometry::{round_ratio, round_to};
use crate::seed::Seed;

/// A power figure with the uncertainty it inherited from the counts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PowerRange {
    pub nominal: f64,
    pub min: f64,
    pub max: f64,
}

impl PowerRange {
    pub fn exact(v: f64) -> Self {
        Self {
            nominal: v,
            min: v,
            max: v,
        }
    }

    pub const ZERO: Self = Self {
        nominal: 0.0,
        min: 0.0,
        max: 0.0,
    };

    #[allow(clippy::should_implement_trait, reason = "PowerRange addition is \
        deliberately not std::ops::Add: a range is not a number, and making \
        `+` work on it invites collapsing one into a scalar by accident.")]
    pub fn add(self, other: Self) -> Self {
        Self {
            nominal: self.nominal + other.nominal,
            min: self.min + other.min,
            max: self.max + other.max,
        }
    }

    pub fn scale(self, factor: f64) -> Self {
        Self {
            nominal: self.nominal * factor,
            min: self.min * factor,
            max: self.max * factor,
        }
    }

    pub fn rounded(self, places: u32) -> Self {
        Self {
            nominal: round_to(self.nominal, places),
            min: round_to(self.min, places),
            max: round_to(self.max, places),
        }
    }

    /// `[min, max]`, the shape tool payloads use alongside the nominal.
    pub fn range(self) -> [f64; 2] {
        [self.min, self.max]
    }
}

impl std::iter::Sum for PowerRange {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::ZERO, |a, b| a.add(b))
    }
}

/// Counts of each vehicle class, with the ranges the seed attaches to the
/// uncertain ones.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Composition {
    /// class id -> nominal count
    pub counts: BTreeMap<String, f64>,
    /// class id -> [min, max], present only where the seed gives a range
    pub ranges: BTreeMap<String, [f64; 2]>,
}

impl Composition {
    /// Read a seed `composition` (blue, exact counts) or `classification`
    /// (red, counts plus `<CLASS>_range` entries).
    pub fn from_seed_map(map: &BTreeMap<String, serde_json::Value>) -> Self {
        let mut c = Composition::default();
        for (key, value) in map {
            match key.strip_suffix("_range") {
                Some(class) => {
                    if let Some(arr) = value.as_array()
                        && arr.len() == 2
                        && let (Some(lo), Some(hi)) = (arr[0].as_f64(), arr[1].as_f64())
                    {
                        c.ranges.insert(class.to_string(), [lo, hi]);
                    }
                }
                None => {
                    if let Some(n) = value.as_f64() {
                        c.counts.insert(key.clone(), n);
                    }
                }
            }
        }
        c
    }

    pub fn from_counts(counts: &BTreeMap<String, f64>) -> Self {
        Self {
            counts: counts.clone(),
            ranges: BTreeMap::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.counts.values().all(|v| *v <= 0.0)
    }

    pub fn count_of(&self, class: &str) -> f64 {
        self.counts.get(class).copied().unwrap_or(0.0)
    }

    /// Classes present in a non-zero count, in seed order.
    pub fn classes(&self) -> Vec<&str> {
        self.counts
            .iter()
            .filter(|(_, n)| **n > 0.0)
            .map(|(k, _)| k.as_str())
            .collect()
    }

    /// Subtract `other`, floored at zero. Used when a COA moves part of a unit
    /// away: what is left keeps defending where it stood.
    pub fn minus(&self, other: &Composition) -> Composition {
        let mut out = self.clone();
        for (class, n) in &other.counts {
            let entry = out.counts.entry(class.clone()).or_insert(0.0);
            *entry = (*entry - n).max(0.0);
        }
        out.ranges.retain(|class, r| {
            let left = out.counts.get(class).copied().unwrap_or(0.0);
            // A range is only meaningful while some of that class remains.
            if left <= 0.0 {
                return false;
            }
            r[1] = r[1].min(left.max(r[0]));
            true
        });
        out
    }

    /// Sum of `count x class combat_power`, with the min/max taken from the
    /// seed's count ranges. Unknown classes contribute nothing.
    pub fn power(&self, seed: &Seed) -> PowerRange {
        let mut out = PowerRange::ZERO;
        for (class, nominal) in &self.counts {
            let Some(vc) = seed.class(class) else { continue };
            let [lo, hi] = self
                .ranges
                .get(class)
                .copied()
                .unwrap_or([*nominal, *nominal]);
            out = out.add(PowerRange {
                nominal: nominal * vc.combat_power,
                min: lo * vc.combat_power,
                max: hi * vc.combat_power,
            });
        }
        out
    }

    /// Slowest cross-country speed among the classes being moved.
    ///
    /// Classes with no cross-country speed are carried rather than driven: the
    /// seed gives Infantry a dismounted speed only, and the scene's dismounts
    /// ride in the vehicles that move with them, so they do not set the pace.
    /// Returns `None` when nothing in the composition can drive itself.
    pub fn slowest_cross_country_kmh(&self, seed: &Seed) -> Option<f64> {
        self.classes()
            .iter()
            .filter_map(|c| seed.class(c))
            .filter_map(|vc| vc.cross_country_kmh())
            .fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |a| a.min(v))))
    }

    /// Longest direct-fire range in the composition, for threat envelopes.
    pub fn max_direct_fire_range_km(&self, seed: &Seed) -> f64 {
        self.classes()
            .iter()
            .filter_map(|c| seed.class(c))
            .filter_map(|vc| vc.direct_fire_range_km)
            .fold(0.0, f64::max)
    }
}

/// Posture names as the seed spells them, plus `raw` for "readiness only".
///
/// The severity rule compares enemy power against a company's *raw* power on
/// purpose: an alert must not get quieter because a unit happens to be dug in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Posture {
    Prepared,
    Hasty,
    Moving,
    Raw,
}

impl Posture {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "prepared" | "prepared_defense" => Some(Self::Prepared),
            "hasty" | "hasty_defense" => Some(Self::Hasty),
            "moving" => Some(Self::Moving),
            "raw" => Some(Self::Raw),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared_defense",
            Self::Hasty => "hasty_defense",
            Self::Moving => "moving",
            Self::Raw => "raw",
        }
    }

    pub fn multiplier(self, seed: &Seed) -> f64 {
        match self {
            Self::Raw => 1.0,
            other => seed
                .modifiers
                .posture
                .get(other.as_str())
                .copied()
                .unwrap_or(1.0),
        }
    }
}

pub fn readiness_multiplier(seed: &Seed, readiness: &str) -> f64 {
    seed.modifiers
        .readiness
        .get(readiness)
        .copied()
        .unwrap_or(1.0)
}

/// Readiness ordering, so "below C2" has a meaning. Lower is better.
pub fn readiness_rank(readiness: &str) -> u8 {
    match readiness {
        "C1" => 1,
        "C2" => 2,
        "C3" => 3,
        _ => 4,
    }
}

/// Friendly effective power: nominal power x readiness x posture.
pub fn friendly_effective_power(
    seed: &Seed,
    composition: &Composition,
    readiness: &str,
    posture: Posture,
) -> f64 {
    composition.power(seed).nominal
        * readiness_multiplier(seed, readiness)
        * posture.multiplier(seed)
}

/// Enemy power divided by friendly effective power, carrying the enemy's
/// uncertainty. Below 1.0 favours the defender.
pub fn force_ratio(enemy: PowerRange, friendly_effective: f64) -> Option<PowerRange> {
    (friendly_effective > 0.0).then(|| PowerRange {
        nominal: round_ratio(enemy.nominal / friendly_effective),
        min: round_ratio(enemy.min / friendly_effective),
        max: round_ratio(enemy.max / friendly_effective),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seed::seed;

    fn classification(id: &str) -> Composition {
        Composition::from_seed_map(&seed().track_seed(id).unwrap().classification)
    }

    fn blue(id: &str) -> Composition {
        Composition::from_counts(&seed().blue(id).unwrap().composition)
    }

    #[test]
    fn enemy_power_is_fifty_one_with_a_forty_six_to_fifty_six_range() {
        let total: PowerRange = ["T-101", "T-102", "T-103"]
            .iter()
            .map(|t| classification(t).power(seed()))
            .sum();
        assert_eq!(total.nominal, 51.0);
        assert_eq!(total.range(), [46.0, 56.0]);
    }

    #[test]
    fn readiness_adjusted_company_power() {
        let s = seed();
        for (unit, expected) in [("CO-A", 26.25), ("CO-B", 35.0), ("RES-1", 4.5)] {
            let b = s.blue(unit).unwrap();
            let p = blue(unit).power(s).nominal * readiness_multiplier(s, &b.readiness);
            assert_eq!(p, expected, "{unit}");
        }
    }

    #[test]
    fn posture_multiplies_on_top_of_readiness() {
        let s = seed();
        // CO-A dug in at BP-1: 35 x C3 0.75 x prepared 1.5.
        assert_eq!(
            friendly_effective_power(s, &blue("CO-A"), "C3", Posture::Prepared),
            39.375
        );
        // Raw deliberately ignores posture.
        assert_eq!(
            friendly_effective_power(s, &blue("CO-A"), "C3", Posture::Raw),
            26.25
        );
    }

    #[test]
    fn the_baseline_ratio_at_bp1_is_one_point_three() {
        let s = seed();
        let enemy: PowerRange = ["T-101", "T-102", "T-103"]
            .iter()
            .map(|t| classification(t).power(s))
            .sum();
        let r = force_ratio(
            enemy,
            friendly_effective_power(s, &blue("CO-A"), "C3", Posture::Prepared),
        )
        .unwrap();
        assert_eq!((r.nominal, r.range()), (1.30, [1.17, 1.42]));
    }

    #[test]
    fn dismounts_do_not_set_the_pace_of_a_mounted_move() {
        let s = seed();
        // CO-A holds tanks, IFVs and 60 infantry; the tanks are the slowest
        // thing that drives itself.
        assert_eq!(blue("CO-A").slowest_cross_country_kmh(s), Some(25.0));
        // A pure dismount element cannot drive itself at all.
        let inf = Composition::from_counts(&BTreeMap::from([("INF".to_string(), 30.0)]));
        assert_eq!(inf.slowest_cross_country_kmh(s), None);
    }

    #[test]
    fn detaching_two_tanks_leaves_the_rest_of_the_company() {
        let s = seed();
        let detached = Composition::from_counts(&BTreeMap::from([("M".to_string(), 2.0)]));
        let left = blue("CO-B").minus(&detached);
        // 3 x B + 60 INF = 12 + 3.
        assert_eq!(left.power(s).nominal, 15.0);
    }

    #[test]
    fn readiness_rank_orders_c1_best() {
        assert!(readiness_rank("C1") < readiness_rank("C2"));
        assert!(readiness_rank("C3") > readiness_rank("C2"));
    }
}
