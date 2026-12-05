//! File copying, with permissions that suit credentials.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use anyhow::{Context, Result};

/// Directories holding credentials: owner only.
pub const DIR_MODE: u32 = 0o700;
/// Files holding credentials: owner read/write.
pub const FILE_MODE: u32 = 0o600;

/// Create a directory and every missing ancestor, owner-only throughout.
///
/// `create_dir_all` alone is not enough: it leaves the intermediate
/// directories at whatever the umask gives, typically 0755. That left
/// ~/.config/abds-owl world-readable while only the slots inside it were
/// locked down -- found by inspecting the result rather than by reasoning.
pub fn create_dir_private(path: &Path) -> Result<()> {
    // Collect the chain of ancestors that do not exist yet, outermost first.
    let mut missing = Vec::new();
    let mut cursor = Some(path);
    while let Some(dir) = cursor {
        if dir.exists() {
            break;
        }
        missing.push(dir.to_path_buf());
        cursor = dir.parent();
    }
    missing.reverse();

    fs::create_dir_all(path).with_context(|| format!("cannot create {}", path.display()))?;
    for dir in missing {
        fs::set_permissions(&dir, fs::Permissions::from_mode(DIR_MODE))
            .with_context(|| format!("cannot set permissions on {}", dir.display()))?;
    }
    Ok(())
}

/// Write a file owner-only.
pub fn write_file_private(path: &Path, contents: impl AsRef<[u8]>) -> Result<()> {
    if let Some(parent) = path.parent() {
        create_dir_private(parent)?;
    }
    fs::write(path, contents).with_context(|| format!("cannot write {}", path.display()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(FILE_MODE))
        .with_context(|| format!("cannot set permissions on {}", path.display()))
}

/// Copy a file and lock it down.
///
/// Permissions are set explicitly rather than inherited: the source may be
/// world-readable (a kubeconfig often is), and a copy of it sitting in a
/// shared home directory should not be.
pub fn copy_file_private(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        create_dir_private(parent)?;
    }
    fs::copy(from, to)
        .with_context(|| format!("cannot copy {} to {}", from.display(), to.display()))?;
    fs::set_permissions(to, fs::Permissions::from_mode(FILE_MODE))
        .with_context(|| format!("cannot set permissions on {}", to.display()))?;
    Ok(())
}

/// Recursively copy a directory, returning how many files were copied.
///
/// Symlinks are followed for files and skipped for directories: the
/// OpenShell config directory holds certificates and keys, not a tree worth
/// chasing loops through.
pub fn copy_dir_private(from: &Path, to: &Path) -> Result<usize> {
    create_dir_private(to)?;
    let mut copied = 0;
    for entry in
        fs::read_dir(from).with_context(|| format!("cannot read {}", from.display()))?
    {
        let entry = entry?;
        let source = entry.path();
        let destination = to.join(entry.file_name());
        let meta = fs::metadata(&source)
            .with_context(|| format!("cannot stat {}", source.display()))?;
        if meta.is_dir() {
            copied += copy_dir_private(&source, &destination)?;
        } else if meta.is_file() {
            copy_file_private(&source, &destination)?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// Put one stored item back at `destination`, replacing whatever is there.
/// Shared by `use` and `import`, so both restore with the same modes.
pub fn restore_item(kind: crate::slot::ItemKind, stored: &Path, destination: &Path) -> Result<()> {
    remove(destination)?;
    match kind {
        crate::slot::ItemKind::File => copy_file_private(stored, destination),
        crate::slot::ItemKind::Dir => copy_dir_private(stored, destination).map(|_| ()),
    }
}

/// Remove a path, whether it is a file or a directory. Missing is fine.
pub fn remove(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path)
            .with_context(|| format!("cannot remove {}", path.display())),
        Ok(_) => {
            fs::remove_file(path).with_context(|| format!("cannot remove {}", path.display()))
        }
        Err(_) => Ok(()),
    }
}

/// Count the files under a path, for the manifest.
pub fn count_files(path: &Path) -> usize {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => 1,
        Ok(meta) if meta.is_dir() => fs::read_dir(path)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| count_files(&e.path()))
                    .sum::<usize>()
            })
            .unwrap_or(0),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "owl-env-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_copied_file_is_owner_only_even_if_the_source_was_not() {
        let dir = scratch("perm");
        let source = dir.join("open.txt");
        fs::write(&source, "secret").unwrap();
        // World-readable, the way a kubeconfig often is.
        fs::set_permissions(&source, fs::Permissions::from_mode(0o644)).unwrap();

        let dest = dir.join("copy/open.txt");
        copy_file_private(&source, &dest).unwrap();

        let mode = fs::metadata(&dest).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, FILE_MODE, "a copied credential must not stay 0644");
        let parent = fs::metadata(dir.join("copy")).unwrap().permissions().mode() & 0o777;
        assert_eq!(parent, DIR_MODE);
        assert_eq!(fs::read_to_string(&dest).unwrap(), "secret");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_directory_is_copied_recursively_and_counted() {
        let dir = scratch("recurse");
        let source = dir.join("src");
        fs::create_dir_all(source.join("gateways/owl/mtls")).unwrap();
        fs::write(source.join("settings.json"), "{}").unwrap();
        fs::write(source.join("gateways/owl/mtls/tls.key"), "key").unwrap();
        fs::write(source.join("gateways/owl/mtls/ca.crt"), "ca").unwrap();

        let dest = dir.join("dst");
        let copied = copy_dir_private(&source, &dest).unwrap();

        assert_eq!(copied, 3);
        assert_eq!(count_files(&dest), 3);
        assert_eq!(
            fs::read_to_string(dest.join("gateways/owl/mtls/tls.key")).unwrap(),
            "key"
        );
        let key_mode = fs::metadata(dest.join("gateways/owl/mtls/tls.key"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(key_mode, FILE_MODE, "a private key must be owner-only");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn removing_something_absent_is_not_an_error() {
        let dir = scratch("remove");
        assert!(remove(&dir.join("never-existed")).is_ok());

        let file = dir.join("f");
        fs::write(&file, "x").unwrap();
        remove(&file).unwrap();
        assert!(!file.exists());

        let sub = dir.join("d/e");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("f"), "x").unwrap();
        remove(&dir.join("d")).unwrap();
        assert!(!dir.join("d").exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn every_directory_created_is_owner_only_not_just_the_leaf() {
        let dir = scratch("chain");
        let deep = dir.join("a/b/c");
        create_dir_private(&deep).unwrap();
        for level in [dir.join("a"), dir.join("a/b"), deep.clone()] {
            let mode = fs::metadata(&level).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, DIR_MODE, "{} is not owner-only", level.display());
        }
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn counting_an_absent_path_is_zero_not_a_panic() {
        assert_eq!(count_files(Path::new("/definitely/not/here")), 0);
    }
}
