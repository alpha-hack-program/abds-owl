//! Terminal formatting: colour, paths, times, durations.
//!
//! Deliberately the only module that knows about ANSI. Everything else
//! returns facts and lets this decide how they look, so `--json` and
//! `--no-color` need no special cases anywhere else.

use std::io::IsTerminal;
use std::path::Path;
use std::sync::OnceLock;

use chrono::{DateTime, Local, Utc};

static COLOR: OnceLock<bool> = OnceLock::new();

/// Decide once whether to emit ANSI. Honours `NO_COLOR` and `--no-color`;
/// output is also plain when stdout is not a terminal, so piping into a
/// file or a log stays readable.
pub fn init_color(forced_off: bool) {
    let on = !forced_off && std::env::var_os("NO_COLOR").is_none() && std::io::stdout().is_terminal();
    let _ = COLOR.set(on);
}

fn paint(s: &str, code: &str) -> String {
    if *COLOR.get().unwrap_or(&false) {
        format!("\x1b[{code}m{s}\x1b[0m")
    } else {
        s.to_string()
    }
}

pub fn green(s: &str) -> String {
    paint(s, "32")
}

pub fn yellow(s: &str) -> String {
    paint(s, "33")
}

pub fn red(s: &str) -> String {
    paint(s, "31")
}

pub fn cyan(s: &str) -> String {
    paint(s, "36")
}

pub fn bold(s: &str) -> String {
    paint(s, "1")
}

pub fn dim(s: &str) -> String {
    paint(s, "2")
}

/// Shorten `$HOME/...` to `~/...` so path columns stay narrow.
pub fn tilde(path: &Path) -> String {
    let text = path.display().to_string();
    for home in home_prefixes() {
        if text.starts_with(home) {
            return format!("~{}", &text[home.len()..]);
        }
    }
    text
}

/// `$HOME`, and the path it resolves to once symlinks are followed.
///
/// Both are needed on an image-based system: Fedora Silverblue sets
/// `HOME=/home/<user>` while `/home` is a symlink to `/var/home`, so a
/// path discovered by walking up from the working directory comes back as
/// `/var/home/<user>/...` and matches neither. Without the second form
/// every repository path in the output stays at full length.
fn home_prefixes() -> &'static [String] {
    static PREFIXES: OnceLock<Vec<String>> = OnceLock::new();
    PREFIXES.get_or_init(|| {
        let Ok(home) = std::env::var("HOME") else {
            return Vec::new();
        };
        if home.is_empty() {
            return Vec::new();
        }
        let canonical = std::fs::canonicalize(&home)
            .map(|p| p.display().to_string())
            .ok()
            .filter(|c| *c != home);
        // Longest first, so the more specific prefix wins when one is a
        // prefix of the other.
        let mut all: Vec<String> = std::iter::once(home).chain(canonical).collect();
        all.sort_by_key(|p| std::cmp::Reverse(p.len()));
        all
    })
}

/// Render a stored RFC3339 stamp in the local timezone, falling back to
/// the raw string if it will not parse.
pub fn local_time(stamp: &str) -> String {
    match DateTime::parse_from_rfc3339(stamp) {
        Ok(dt) => dt.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string(),
        Err(_) => stamp.to_string(),
    }
}

pub fn now_rfc3339() -> String {
    Utc::now().to_rfc3339()
}

/// "2d 3h", "47m", "12s" — coarse on purpose. This answers "does this
/// expire before the demo ends", not "when exactly".
pub fn human_duration(seconds: i64) -> String {
    let s = seconds.abs();
    if s >= 86_400 {
        let (days, hours) = (s / 86_400, (s % 86_400) / 3_600);
        if hours > 0 { format!("{days}d {hours}h") } else { format!("{days}d") }
    } else if s >= 3_600 {
        let (hours, mins) = (s / 3_600, (s % 3_600) / 60);
        if mins > 0 { format!("{hours}h {mins}m") } else { format!("{hours}h") }
    } else if s >= 60 {
        format!("{}m", s / 60)
    } else {
        format!("{s}s")
    }
}

/// Seconds between now and a unix timestamp; negative once it is past.
pub fn seconds_until(unix: i64) -> i64 {
    unix - Utc::now().timestamp()
}

pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_round_coarsely() {
        assert_eq!(human_duration(45), "45s");
        assert_eq!(human_duration(600), "10m");
        assert_eq!(human_duration(3_600), "1h");
        assert_eq!(human_duration(5_400), "1h 30m");
        assert_eq!(human_duration(90_000), "1d 1h");
        assert_eq!(human_duration(172_800), "2d");
        // Already expired: the sign is carried by the caller's wording,
        // not by the number, so "expired 10m ago" reads correctly.
        assert_eq!(human_duration(-600), "10m");
    }

    #[test]
    fn bytes_stay_readable() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(2048), "2.0 KiB");
    }

    #[test]
    fn home_is_shortened_however_it_was_spelled() {
        let home = std::env::var("HOME").expect("HOME is set");
        assert_eq!(tilde(&Path::new(&home).join(".kube/config")), "~/.kube/config");
        // A path outside $HOME is left alone.
        assert_eq!(tilde(Path::new("/etc/hosts")), "/etc/hosts");
        // And the symlink-resolved spelling is shortened too, where the
        // two differ -- on Silverblue, /home -> /var/home.
        if let Ok(canonical) = std::fs::canonicalize(&home)
            && canonical.display().to_string() != home
        {
            assert_eq!(tilde(&canonical.join(".kube/config")), "~/.kube/config");
        }
    }

    #[test]
    fn colour_is_off_until_initialised_so_tests_compare_plain_text() {
        // Every assertion elsewhere compares unpainted strings. If this
        // ever defaults to on, those comparisons break for a reason that
        // takes an afternoon to find.
        assert_eq!(green("ok"), "ok");
    }
}
