//! Compare a slot against what is on disk right now.
//!
//! The question this answers is "what would `owl-env use` change, and what
//! would `owl-env save --force` overwrite". Both are destructive and both
//! are routinely run on a half-remembered setup.
//!
//! Contents are never shown. Every file here is a credential, so a diff
//! that printed lines would be a diff that printed API keys into a
//! terminal and a scrollback buffer. Paths and a verdict per file are
//! enough to decide, and that is all this produces.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What happened to one file between the slot and the disk.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    Same,
    /// Present in both, different bytes.
    Differs,
    /// In the slot, absent on disk — `use` would create it.
    OnlyInSlot,
    /// On disk, absent from the slot — `use` would delete it.
    OnlyOnDisk,
}

impl Change {
    /// The marker and the colour it is drawn in, as a pair, so the
    /// legend in `main` and the rows themselves cannot drift apart.
    pub fn marker(self) -> (&'static str, fn(&str) -> String) {
        match self {
            Change::Same => ("=", crate::fmt::dim as fn(&str) -> String),
            Change::Differs => ("~", crate::fmt::yellow),
            Change::OnlyInSlot => ("+", crate::fmt::green),
            Change::OnlyOnDisk => ("-", crate::fmt::red),
        }
    }
}

#[derive(serde::Serialize)]
pub struct FileDiff {
    /// The captured item this belongs to, e.g. `env` or `personas`.
    pub item: String,
    /// Path relative to that item, or the item name for a single file.
    pub path: String,
    pub change: Change,
}

#[derive(Default, serde::Serialize)]
pub struct Diff {
    pub files: Vec<FileDiff>,
}

impl Diff {
    pub fn count(&self, change: Change) -> usize {
        self.files.iter().filter(|f| f.change == change).count()
    }

    /// Would `use` change anything?
    pub fn is_clean(&self) -> bool {
        self.files.iter().all(|f| f.change == Change::Same)
    }

    /// Items in the order they were compared, for grouped output.
    pub fn items(&self) -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        for file in &self.files {
            if !seen.contains(&file.item) {
                seen.push(file.item.clone());
            }
        }
        seen
    }
}

/// Compare one captured item: `stored` inside the slot against `live`
/// where it was captured from.
pub fn compare_item(item: &str, stored: &Path, live: &Path, diff: &mut Diff) {
    let mut seen: BTreeMap<PathBuf, (bool, bool)> = BTreeMap::new();
    collect(stored, stored, &mut seen, |e| e.0 = true);
    collect(live, live, &mut seen, |e| e.1 = true);

    // A single-file item has one entry under an empty relative path; name
    // it after the item so the output does not show a blank column.
    //
    // `join("")` is not the identity -- it appends a separator, and the
    // resulting `/path/to/file/` fails to open with ENOTDIR -- so the
    // empty case has to resolve back to the root itself.
    let resolve = |root: &Path, relative: &Path| {
        if relative.as_os_str().is_empty() {
            root.to_path_buf()
        } else {
            root.join(relative)
        }
    };

    for (relative, (in_slot, on_disk)) in seen {
        let change = match (in_slot, on_disk) {
            (true, true) => {
                if same_bytes(&resolve(stored, &relative), &resolve(live, &relative)) {
                    Change::Same
                } else {
                    Change::Differs
                }
            }
            (true, false) => Change::OnlyInSlot,
            (false, true) => Change::OnlyOnDisk,
            (false, false) => continue,
        };
        let path = if relative.as_os_str().is_empty() {
            item.to_string()
        } else {
            relative.display().to_string()
        };
        diff.files.push(FileDiff {
            item: item.to_string(),
            path,
            change,
        });
    }
}

/// Record every file under `root`, keyed by its path relative to `root`.
/// A `root` that is itself a file is recorded under the empty path.
fn collect(
    root: &Path,
    current: &Path,
    out: &mut BTreeMap<PathBuf, (bool, bool)>,
    mark: impl Fn(&mut (bool, bool)) + Copy,
) {
    let Ok(meta) = std::fs::symlink_metadata(current) else {
        return;
    };
    if meta.is_file() {
        let relative = current.strip_prefix(root).unwrap_or(Path::new("")).to_path_buf();
        mark(out.entry(relative).or_default());
        return;
    }
    if !meta.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(current) else {
        return;
    };
    for entry in entries.flatten() {
        collect(root, &entry.path(), out, mark);
    }
}

/// Byte-equality, with size as a cheap first pass.
///
/// No hashing: these files are small, and a comparison that can never
/// collide is worth more here than one that is faster.
fn same_bytes(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    if ma.len() != mb.len() {
        return false;
    }
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "owl-env-diff-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_single_file_is_named_after_its_item() {
        let dir = scratch("file");
        std::fs::write(dir.join("stored"), "A=1").unwrap();
        std::fs::write(dir.join("live"), "A=1").unwrap();

        let mut diff = Diff::default();
        compare_item("env", &dir.join("stored"), &dir.join("live"), &mut diff);
        assert_eq!(diff.files.len(), 1);
        assert_eq!(diff.files[0].path, "env");
        assert_eq!(diff.files[0].change, Change::Same);
        assert!(diff.is_clean());

        std::fs::write(dir.join("live"), "A=2").unwrap();
        let mut diff = Diff::default();
        compare_item("env", &dir.join("stored"), &dir.join("live"), &mut diff);
        assert_eq!(diff.files[0].change, Change::Differs);
        assert!(!diff.is_clean());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_tree_reports_each_side_of_the_difference() {
        let dir = scratch("tree");
        let (stored, live) = (dir.join("stored"), dir.join("live"));
        std::fs::create_dir_all(stored.join("oc-amaya/config")).unwrap();
        std::fs::create_dir_all(live.join("oc-amaya/config")).unwrap();

        std::fs::write(stored.join("oc-amaya/config/same"), "x").unwrap();
        std::fs::write(live.join("oc-amaya/config/same"), "x").unwrap();
        std::fs::write(stored.join("oc-amaya/config/changed"), "a").unwrap();
        std::fs::write(live.join("oc-amaya/config/changed"), "b").unwrap();
        std::fs::write(stored.join("oc-amaya/only-slot"), "s").unwrap();
        std::fs::write(live.join("oc-amaya/only-disk"), "d").unwrap();

        let mut diff = Diff::default();
        compare_item("personas", &stored, &live, &mut diff);

        assert_eq!(diff.count(Change::Same), 1);
        assert_eq!(diff.count(Change::Differs), 1);
        // These two are the ones that matter: `use` would create one and
        // delete the other, and neither is visible from a file count.
        assert_eq!(diff.count(Change::OnlyInSlot), 1);
        assert_eq!(diff.count(Change::OnlyOnDisk), 1);
        assert_eq!(diff.items(), ["personas"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn same_length_but_different_content_is_not_mistaken_for_equal() {
        let dir = scratch("len");
        std::fs::write(dir.join("a"), "hunter2").unwrap();
        std::fs::write(dir.join("b"), "hunter3").unwrap();
        assert!(!same_bytes(&dir.join("a"), &dir.join("b")));
        assert!(same_bytes(&dir.join("a"), &dir.join("a")));
        // A path that is not there is never "the same" as one that is.
        assert!(!same_bytes(&dir.join("a"), &dir.join("absent")));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_item_absent_from_both_sides_produces_no_rows() {
        let dir = scratch("absent");
        let mut diff = Diff::default();
        compare_item("openshell-state", &dir.join("nope"), &dir.join("also-nope"), &mut diff);
        assert!(diff.files.is_empty());
        assert!(diff.is_clean(), "nothing to change is clean");
        std::fs::remove_dir_all(&dir).ok();
    }
}
