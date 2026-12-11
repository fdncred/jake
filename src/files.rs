//! Writing a file whole, so that a write cut short never leaves it half
//! written.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Writes `contents` to `path`, replacing what is there only once all of it
/// is written.
///
/// It writes a new file beside the one at `path` and renames it over that
/// one, so a full disk, a crash or jake quitting partway leaves the old file
/// as it was. The new file keeps the old one's permissions, and a link is
/// followed, so the file it points to is the one replaced.
///
/// # Arguments
///
/// * `path` - The file to write, which needn't exist yet.
/// * `contents` - What it holds afterwards.
///
/// # Errors
///
/// Returns an error when the old file is read-only, or the new one can't
/// be written or put in its place. Nothing is left behind then.
///
/// # Examples
///
/// ```
/// let path = std::env::temp_dir().join("jake-files-example.txt");
/// jake::files::write(&path, "kept whole")?;
/// assert_eq!(std::fs::read_to_string(&path)?, "kept whole");
/// # std::fs::remove_file(&path)?;
/// # Ok::<(), std::io::Error>(())
/// ```
pub fn write(path: &Path, contents: impl AsRef<[u8]>) -> io::Result<()> {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let old = fs::metadata(&target).ok();
    if old.as_ref().is_some_and(|old| old.permissions().readonly()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is read-only", target.display()),
        ));
    }
    let beside = beside(&target)?;
    let written = put(&beside, &target, contents.as_ref(), old.as_ref());
    if written.is_err() {
        let _ = fs::remove_file(&beside);
    }
    written
}

/// A hidden name beside `target` that nothing else uses, for the new file.
fn beside(target: &Path) -> io::Result<PathBuf> {
    // Two writes to the same file at once, from two exports, get two names.
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let name = target.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} names no file", target.display()),
        )
    })?;
    let mut hidden = OsString::from(".");
    hidden.push(name);
    let write = WRITES.fetch_add(1, Ordering::Relaxed);
    hidden.push(format!(".{}-{write}.tmp", std::process::id()));
    Ok(target.with_file_name(hidden))
}

/// Writes the new file at `beside` and puts it in place of `target`.
fn put(
    beside: &Path,
    target: &Path,
    contents: &[u8],
    old: Option<&fs::Metadata>,
) -> io::Result<()> {
    let mut file = File::create_new(beside)?;
    file.write_all(contents)?;
    if let Some(old) = old {
        file.set_permissions(old.permissions())?;
    }
    // On disk before the rename, so a crash can't leave the name pointing
    // at a file whose contents never arrived.
    file.sync_all()?;
    // Windows won't rename a file that is still open.
    drop(file);
    fs::rename(beside, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty folder of its own for each test.
    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("jake-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).expect("a scratch folder");
        folder
    }

    /// The names in `folder`.
    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .expect("the folder")
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn writes_a_new_file_and_replaces_one() {
        let folder = scratch("replace");
        let path = folder.join("notes.jakenb");

        write(&path, "first").expect("writes a new file");
        write(&path, "second").expect("replaces it");

        assert_eq!(fs::read_to_string(&path).ok().as_deref(), Some("second"));
        assert_eq!(names(&folder), ["notes.jakenb"]);
        let _ = fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_failed_write_leaves_nothing_behind() {
        let folder = scratch("failed");
        let path = folder.join("gone").join("notes.jakenb");

        let written = write(&path, "text");

        assert!(written.is_err());
        assert_eq!(names(&folder), Vec::<String>::new());
        let _ = fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_read_only_file_is_kept() {
        let folder = scratch("read-only");
        let path = folder.join("notes.jakenb");
        fs::write(&path, "kept").expect("a file");
        let mut permissions = fs::metadata(&path).expect("its metadata").permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions.clone()).expect("made read-only");

        let written = write(&path, "lost");

        assert_eq!(
            written.map_err(|err| err.kind()),
            Err(io::ErrorKind::PermissionDenied)
        );
        assert_eq!(fs::read_to_string(&path).ok().as_deref(), Some("kept"));
        // Windows won't remove a read-only file. Elsewhere this would make it
        // writable by everyone, but it is about to go.
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        let _ = fs::set_permissions(&path, permissions);
        let _ = fs::remove_dir_all(&folder);
    }

    #[cfg(unix)]
    #[test]
    fn keeps_the_permissions_and_the_link() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let folder = scratch("link");
        let path = folder.join("build.nu");
        let link = folder.join("linked.nu");
        fs::write(&path, "old").expect("a script");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("made runnable");
        symlink(&path, &link).expect("a link to it");

        write(&link, "new").expect("writes through the link");

        let mode = fs::metadata(&path)
            .expect("the script")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
        assert_eq!(fs::read_to_string(&path).ok().as_deref(), Some("new"));
        assert!(
            fs::symlink_metadata(&link)
                .expect("the link")
                .file_type()
                .is_symlink()
        );
        let _ = fs::remove_dir_all(&folder);
    }
}
