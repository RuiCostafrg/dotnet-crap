//! Safe publication of rendered scan reports.
use crate::error::{fail, ErrorKind, Result, ResultExt};
use same_file::Handle;
use std::{
    io::Write,
    path::{Path, PathBuf},
};

/// Publish a rendered report after rejecting aliases to scan inputs and C# sources.
///
/// Callers should call `ScanResult::verify_sources` before relying on the
/// rendered output. This function verifies the sources again after staging and
/// before the staged file replaces `path`.
pub fn write_report(result: &crate::ScanResult, rendered: &str, path: &Path) -> Result<()> {
    publish(result, rendered, path, "report output", true)
}

/// Reject every destination that publication would refuse: a C# source name, a
/// symbolic link, a directory or another path that is not a regular file, a path
/// without an existing parent directory, and a file that is one of `inputs`, the
/// `dotnet-crap.json` in `root` or any C# source under `root`, hard links
/// included. Each destination comes with the label that names it in errors.
/// The config in `root` counts even when this scan did not load it, because
/// other scans may depend on it.
/// Inputs that are not regular files are left to their readers: a pipe can be
/// read only once.
pub fn check_destinations(
    root: &Path,
    inputs: &[PathBuf],
    destinations: &[(&str, &Path)],
) -> Result<()> {
    let mut existing = Vec::new();
    for &(label, path) in destinations {
        let shown = path.display();
        if is_csharp_path(path) {
            fail!(Output, "{label} cannot overwrite C# source: {shown}");
        }
        if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
            fail!(Output, "{label} cannot be a symbolic link: {shown}");
        }
        if path.is_dir() {
            fail!(Output, "{label} cannot be a directory: {shown}");
        }
        if !destination_parent(path).is_dir() {
            fail!(
                Output,
                "{label} parent must be an existing directory: {shown}"
            );
        }
        // Opening a FIFO or a device could block or have side effects.
        if path.is_file() {
            existing.push((label, path, Handle::from_path(path).kind(ErrorKind::Io)?));
        } else if path.exists() {
            fail!(
                Output,
                "{label} must be a regular file if it exists: {shown}"
            );
        }
    }
    if existing.is_empty() {
        return Ok(());
    }
    let reject = |file: &Path, what: &str| -> Result<()> {
        let handle = Handle::from_path(file).kind(ErrorKind::Io)?;
        match existing.iter().find(|(_, _, h)| *h == handle) {
            Some((label, path, _)) => fail!(Output, "{label} aliases {what}: {}", path.display()),
            None => Ok(()),
        }
    };
    // A config that cannot be opened is no destination: those were opened above.
    let config = root.join(crate::config::FILE_NAME);
    if config.is_file() && Handle::from_path(&config).is_ok() {
        reject(&config, "the config file")?;
    }
    for input in inputs.iter().filter(|input| input.is_file()) {
        reject(input, "an input")?;
    }
    // Also protect ignored/generated/unselected sources. Do not follow
    // directory links while looking for aliases.
    for entry in crate::selection::walk(root) {
        let entry = entry.kind(ErrorKind::Io)?;
        let path = entry.path();
        if !is_csharp_path(path) {
            continue;
        }
        #[cfg(unix)]
        {
            use walkdir::os::unix::DirEntryExt;
            // A directory entry carries a regular file's inode without another
            // syscall. Only open a path when its inode can match a destination.
            // Symlinks carry their own inode and may point at a destination, so
            // they always go through the full identity check below.
            if !entry.file_type().is_symlink()
                && entry.ino() != 0
                && existing
                    .iter()
                    .all(|(_, _, handle)| handle.ino() != 0 && handle.ino() != entry.ino())
            {
                continue;
            }
        }
        if path.is_file() {
            reject(path, "C# source")?;
        }
    }
    Ok(())
}

/// Stage `text` beside `path` and move it into place once the sources are
/// verified again, after the checks `write_report` documents. `label` names the
/// output in errors. Without `replace`, an existing `path` is an error and is
/// never overwritten, even by a file created while staging.
pub(crate) fn publish(
    result: &crate::ScanResult,
    text: &str,
    path: &Path,
    label: &str,
    replace: bool,
) -> Result<()> {
    check_destinations(result.root(), result.input_paths(), &[(label, path)])?;
    let parent = destination_parent(path);
    let mut staged = tempfile::NamedTempFile::new_in(parent).kind(ErrorKind::Output)?;
    staged.write_all(text.as_bytes()).kind(ErrorKind::Output)?;
    staged.as_file().sync_all().kind(ErrorKind::Output)?;
    result.verify_sources()?;
    if replace {
        staged.persist(path).kind(ErrorKind::Output)?;
    } else if let Err(e) = staged.persist_noclobber(path) {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            fail!(
                Output,
                "{label} already exists: {} (use --overwrite-baseline to replace it)",
                path.display()
            );
        }
        Err(e).kind(ErrorKind::Output)?;
    }
    Ok(())
}

/// Whether two output paths name the same file, existing or not. Names in one
/// directory that differ only in letter case count as the same on every
/// platform, because a case-insensitive file system would keep one file.
pub fn same_destination(a: &Path, b: &Path) -> Result<bool> {
    // Existing files are compared by identity, which also catches hard links.
    if a.is_file() && b.is_file() && same_file::is_same_file(a, b).kind(ErrorKind::Io)? {
        return Ok(true);
    }
    // Canonical paths need no permission to list the directory.
    let parent = |path: &Path| destination_parent(path).canonicalize();
    let same_parent = parent(a).kind(ErrorKind::Io)? == parent(b).kind(ErrorKind::Io)?;
    let name = |path: &Path| path.file_name().unwrap_or_default().to_owned();
    // Some letters share only a lowercase or only an uppercase form, so both are
    // applied. Names that are not Unicode compare as ASCII.
    let folded = |path: &Path| Some(name(path).to_str()?.to_lowercase().to_uppercase());
    let same_name = name(a).eq_ignore_ascii_case(name(b))
        || folded(a).is_some_and(|folded_a| folded(b) == Some(folded_a));
    Ok(same_parent && same_name)
}

/// Resolve the directory that receives a staged file.
pub(crate) fn destination_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// Match C# source extensions case-insensitively.
pub(crate) fn is_csharp_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cs"))
}

#[cfg(test)]
mod tests {
    use super::same_destination;

    #[cfg(target_os = "linux")]
    #[test]
    fn names_that_are_not_unicode_are_compared_exactly() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &[u8]| dir.path().join(std::ffi::OsStr::from_bytes(name));
        assert!(same_destination(&path(b"a\xff"), &path(b"a\xff")).unwrap());
        assert!(!same_destination(&path(b"a\xff"), &path(b"a\xfe")).unwrap());
        assert!(same_destination(&path(b"a\xff.json"), &path(b"A\xff.JSON")).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_that_cannot_be_listed_can_still_receive_outputs() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("write-only");
        std::fs::create_dir(&sub).unwrap();
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o300)).unwrap();
        assert!(!same_destination(&sub.join("a"), &sub.join("b")).unwrap());
        assert!(same_destination(&sub.join("a"), &sub.join("A")).unwrap());
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn destinations_are_compared_by_file_not_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.json");
        let b = dir.path().join("b.json");
        // Neither exists: the canonical parent and the name decide.
        assert!(same_destination(&a, &a).unwrap());
        assert!(same_destination(&a, &dir.path().join(".").join("a.json")).unwrap());
        assert!(!same_destination(&a, &b).unwrap());
        // An existing file is identified through its canonical path.
        std::fs::write(&a, "x").unwrap();
        assert!(same_destination(&a, &dir.path().join(".").join("a.json")).unwrap());
        assert!(!same_destination(&a, &b).unwrap());
        // Names that differ only in letter case are the same, existing or not,
        // but only within one directory.
        let upper = dir.path().join("A.JSON");
        assert!(same_destination(&a, &upper).unwrap());
        let missing = |name: &str| dir.path().join(name);
        assert!(same_destination(&missing("\u{e9}.json"), &missing("\u{c9}.JSON")).unwrap());
        // These lowercase differently, but share an uppercase letter.
        assert!(same_destination(&missing("\u{3a3}.json"), &missing("\u{3c2}.JSON")).unwrap());
        // The Kelvin sign and k share only a lowercase letter.
        assert!(same_destination(&missing("\u{3a3}\u{212a}"), &missing("\u{3c2}k")).unwrap());
        std::fs::write(&upper, "y").unwrap();
        std::fs::write(&b, "z").unwrap();
        assert!(same_destination(&a, &upper).unwrap());
        assert!(!same_destination(&a, &b).unwrap());
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        assert!(!same_destination(&a, &sub.join("A.JSON")).unwrap());
        assert!(same_destination(&sub.join("x"), &sub.join("../sub/X")).unwrap());
        // A missing parent directory is an I/O error.
        let missing = dir.path().join("nope").join("a.json");
        assert!(same_destination(&a, &missing).is_err());
    }
}
