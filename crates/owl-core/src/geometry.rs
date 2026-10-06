//! Map geometry: grid labels, dead reckoning, distances and crossing times.
//!
//! Coordinates are kilometres with the origin at the south-west corner of the
//! 40x40 km map. Headings are degrees, 0 = north, clockwise.

use serde::{Deserialize, Serialize};

/// A position on the map, in kilometres from the south-west corner.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "[f64; 2]", into = "[f64; 2]")]
pub struct Pos {
    pub x: f64,
    pub y: f64,
}

impl Pos {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn distance_to(self, other: Pos) -> f64 {
        ((self.x - other.x).powi(2) + (self.y - other.y).powi(2)).sqrt()
    }

    /// Column letter `A`-`T` for `floor(x/2)`, row `floor(y/2)+1`.
    /// `(33.2, 29.2)` is `Q-15`.
    pub fn grid(self) -> String {
        let col = (self.x / GRID_CELL_KM).floor().clamp(0.0, 19.0) as u8;
        let row = (self.y / GRID_CELL_KM).floor().clamp(0.0, 19.0) as u32 + 1;
        format!("{}-{}", (b'A' + col) as char, row)
    }
}

impl From<[f64; 2]> for Pos {
    fn from(v: [f64; 2]) -> Self {
        Self { x: v[0], y: v[1] }
    }
}

impl From<Pos> for [f64; 2] {
    fn from(p: Pos) -> Self {
        [p.x, p.y]
    }
}

pub const GRID_CELL_KM: f64 = 2.0;

/// Unit vector for a compass heading: 0 deg = north (+y), clockwise.
pub fn heading_vector(heading_deg: f64) -> (f64, f64) {
    let r = heading_deg.to_radians();
    (r.sin(), r.cos())
}

/// Dead reckoning: where an element sits `minutes` after its last fix.
pub fn dead_reckon(from: Pos, heading_deg: f64, speed_kmh: f64, minutes: f64) -> Pos {
    let (dx, dy) = heading_vector(heading_deg);
    let travelled = speed_kmh * (minutes / 60.0);
    Pos::new(from.x + dx * travelled, from.y + dy * travelled)
}

/// Minutes for something moving at `speed_kmh` to cover `distance_km`.
/// `None` when it is not moving.
pub fn travel_minutes(distance_km: f64, speed_kmh: f64) -> Option<f64> {
    (speed_kmh > 0.0).then(|| distance_km / speed_kmh * 60.0)
}

/// Shortest distance from a point to a segment.
pub fn distance_point_to_segment(p: Pos, a: Pos, b: Pos) -> f64 {
    let (vx, vy) = (b.x - a.x, b.y - a.y);
    let len_sq = vx * vx + vy * vy;
    if len_sq == 0.0 {
        return p.distance_to(a);
    }
    let t = (((p.x - a.x) * vx + (p.y - a.y) * vy) / len_sq).clamp(0.0, 1.0);
    p.distance_to(Pos::new(a.x + t * vx, a.y + t * vy))
}

/// Distance from a point to a polygon: zero inside, else the distance to the
/// nearest edge.
pub fn distance_point_to_polygon(p: Pos, polygon: &[Pos]) -> f64 {
    if polygon.len() < 3 {
        return polygon.iter().fold(f64::INFINITY, |m, v| m.min(p.distance_to(*v)));
    }
    if point_in_polygon(p, polygon) {
        return 0.0;
    }
    polygon
        .iter()
        .zip(polygon.iter().cycle().skip(1))
        .fold(f64::INFINITY, |m, (a, b)| {
            m.min(distance_point_to_segment(p, *a, *b))
        })
}

/// Ray casting. Points exactly on an edge may fall either way; the scene never
/// places one there.
pub fn point_in_polygon(p: Pos, polygon: &[Pos]) -> bool {
    let mut inside = false;
    let n = polygon.len();
    for i in 0..n {
        let (a, b) = (polygon[i], polygon[(i + 1) % n]);
        if (a.y > p.y) != (b.y > p.y) {
            let x_cross = a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x);
            if p.x < x_cross {
                inside = !inside;
            }
        }
    }
    inside
}

/// Distance travelled along `heading_deg` from `from` until the infinite line
/// through `a`-`b` is crossed. `None` when the heading runs parallel to the
/// line or points away from it.
pub fn distance_along_heading_to_line(from: Pos, heading_deg: f64, a: Pos, b: Pos) -> Option<f64> {
    let (dx, dy) = heading_vector(heading_deg);
    // Normal of the line (not normalised; the scale cancels in the ratio).
    let (nx, ny) = (-(b.y - a.y), b.x - a.x);
    let denom = nx * dx + ny * dy;
    if denom.abs() < 1e-12 {
        return None;
    }
    let s = (nx * (a.x - from.x) + ny * (a.y - from.y)) / denom;
    (s >= 0.0).then_some(s)
}

/// Minutes until a mover reaches `target_km` of `point`, zero if already
/// inside that radius. `None` when it is not moving.
pub fn minutes_to_close_within(
    from: Pos,
    speed_kmh: f64,
    point: Pos,
    radius_km: f64,
) -> Option<f64> {
    let gap = (from.distance_to(point) - radius_km).max(0.0);
    travel_minutes(gap, speed_kmh)
}

/// Round to `places` decimals. Every number OWL reports goes through this so a
/// value is identical in a tool result, a test and the console.
pub fn round_to(value: f64, places: u32) -> f64 {
    let f = 10f64.powi(places as i32);
    (value * f).round() / f
}

/// Ratios are reported to two decimals.
pub fn round_ratio(value: f64) -> f64 {
    round_to(value, 2)
}

/// Minutes are reported to one decimal.
pub fn round_minutes(value: f64) -> f64 {
    round_to(value, 1)
}

/// Distances are reported to two decimals (kilometres).
pub fn round_km(value: f64) -> f64 {
    round_to(value, 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f64 = 1e-6;

    #[test]
    fn grid_labels_match_the_seed_convention() {
        assert_eq!(Pos::new(33.2, 29.2).grid(), "Q-15");
        assert_eq!(Pos::new(18.0, 8.0).grid(), "J-5");
        assert_eq!(Pos::new(20.0, 13.0).grid(), "K-7");
        assert_eq!(Pos::new(0.0, 0.0).grid(), "A-1");
    }

    #[test]
    fn heading_225_runs_south_west() {
        let (dx, dy) = heading_vector(225.0);
        assert!(dx < 0.0 && dy < 0.0);
        assert!((dx - dy).abs() < EPS);
        let (nx, ny) = heading_vector(0.0);
        assert!((nx - 0.0).abs() < EPS && (ny - 1.0).abs() < EPS);
        let (ex, ey) = heading_vector(90.0);
        assert!((ex - 1.0).abs() < EPS && ey.abs() < EPS);
    }

    #[test]
    fn dead_reckoning_moves_along_the_heading() {
        // T-101 at 15 km/h on 225 deg, 37 minutes on from 05:33 (the
        // slow_approval check at 06:10) sits 0.93 km short of TAI-2.
        let p = dead_reckon(Pos::new(33.2, 29.2), 225.0, 15.0, 37.0);
        assert!((p.distance_to(Pos::new(26.0, 22.0)) - 0.9325).abs() < 1e-3);
    }

    #[test]
    fn distance_to_area_a_is_zero_inside_and_edge_distance_outside() {
        let area = [
            Pos::new(10.0, 5.0),
            Pos::new(25.0, 5.0),
            Pos::new(25.0, 18.0),
            Pos::new(10.0, 18.0),
        ];
        assert_eq!(distance_point_to_polygon(Pos::new(18.0, 8.0), &area), 0.0);
        // Due east of the eastern edge: a straight 3.4 km.
        assert!((distance_point_to_polygon(Pos::new(28.4, 9.6), &area) - 3.4).abs() < EPS);
        // Off the north-east corner.
        let d = distance_point_to_polygon(Pos::new(33.2, 29.2), &area);
        assert!((d - 192.68f64.sqrt()).abs() < EPS);
    }

    #[test]
    fn crossing_distance_to_pl_amber() {
        // PL-AMBER is y = 20; T-101 is 9.2 km north of it on a 225 deg track.
        let d = distance_along_heading_to_line(
            Pos::new(33.2, 29.2),
            225.0,
            Pos::new(10.0, 20.0),
            Pos::new(40.0, 20.0),
        )
        .unwrap();
        assert!((d - 9.2 * 2f64.sqrt()).abs() < 1e-9);
    }

    #[test]
    fn a_heading_that_never_crosses_returns_none() {
        // Driving north, away from a line to the south.
        assert!(
            distance_along_heading_to_line(
                Pos::new(33.2, 29.2),
                0.0,
                Pos::new(10.0, 20.0),
                Pos::new(40.0, 20.0),
            )
            .is_none()
        );
        // Driving due east, parallel to it.
        assert!(
            distance_along_heading_to_line(
                Pos::new(33.2, 29.2),
                90.0,
                Pos::new(10.0, 20.0),
                Pos::new(40.0, 20.0),
            )
            .is_none()
        );
    }

    #[test]
    fn closing_within_a_radius_clamps_at_zero() {
        let p = Pos::new(22.0, 16.0);
        assert_eq!(minutes_to_close_within(p, 15.0, p, 3.0), Some(0.0));
    }

    #[test]
    fn a_stationary_mover_has_no_eta() {
        assert_eq!(travel_minutes(10.0, 0.0), None);
    }
}
