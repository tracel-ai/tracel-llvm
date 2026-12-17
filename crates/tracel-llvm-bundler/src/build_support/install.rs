use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use anyhow::{Context as _, anyhow};

const LOCK_SUFFIX: &str = ".lock";
const STAGING_SUFFIX: &str = ".staging";
const RENAME_ATTEMPT_COUNT: u32 = 5;
const RENAME_RETRY_DELAY: Duration = Duration::from_millis(500);

/// Exclusive lock on one installation directory, held while a build script
/// downloads, extracts and installs into it.
///
/// # Guarantees
///
/// - At most one process holds the lock of an installation directory at a
///   time, among the processes that share its filesystem.
/// - The operating system releases the lock when its holder exits, even when
///   the holder is killed, so a lock is never left stale.
pub struct InstallLock {
    _file: File,
}

impl InstallLock {
    /// Blocks until this process holds the lock of `install_dir`, creating
    /// the parent directory of `install_dir` when it is missing.
    pub fn acquire(install_dir: &Path) -> anyhow::Result<Self> {
        let path = sibling_path(install_dir, LOCK_SUFFIX)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("creating directory {}", parent.display()))?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("opening lock file {}", path.display()))?;
        file.lock()
            .with_context(|| format!("locking {}", path.display()))?;
        Ok(Self { _file: file })
    }
}

/// Directory an archive is extracted into before it is installed, removed
/// when dropped.
pub struct StagingDir {
    path: PathBuf,
}

impl StagingDir {
    /// Creates the empty staging directory of `install_dir`.
    ///
    /// # Guarantees
    ///
    /// - Removes a staging directory an interrupted build left behind: the
    ///   held `InstallLock` proves no other build is using it.
    pub fn create_for(install_dir: &Path, _lock: &InstallLock) -> anyhow::Result<Self> {
        let path = sibling_path(install_dir, STAGING_SUFFIX)?;
        remove_dir_if_exists(&path)?;
        fs::create_dir_all(&path)
            .with_context(|| format!("creating staging directory {}", path.display()))?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Moves `staged_dir` to `install_dir`.
///
/// # Assumptions
///
/// - `install_dir` holds no complete installation: the caller checked its
///   sentinel while holding the `InstallLock`.
/// - `staged_dir` and `install_dir` are on the same filesystem.
///
/// # Guarantees
///
/// - Removes an incomplete `install_dir` an interrupted build left behind.
/// - Retries a rename refused with a permission error, which Windows returns
///   while a scanner still holds freshly extracted files open.
pub fn install_staged(
    staged_dir: &Path,
    install_dir: &Path,
    _lock: &InstallLock,
) -> anyhow::Result<()> {
    remove_dir_if_exists(install_dir)?;
    rename_retrying(staged_dir, install_dir).with_context(|| {
        format!(
            "installing extracted bundle from {} to {}",
            staged_dir.display(),
            install_dir.display()
        )
    })
}

fn rename_retrying(from: &Path, to: &Path) -> io::Result<()> {
    let mut attempt = 1;
    loop {
        match fs::rename(from, to) {
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    && attempt < RENAME_ATTEMPT_COUNT =>
            {
                thread::sleep(RENAME_RETRY_DELAY * attempt);
                attempt += 1;
            }
            result => return result,
        }
    }
}

fn remove_dir_if_exists(path: &Path) -> anyhow::Result<()> {
    match fs::remove_dir_all(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result.with_context(|| format!("removing directory {}", path.display())),
    }
}

fn sibling_path(dir: &Path, suffix: &str) -> anyhow::Result<PathBuf> {
    let name = dir
        .file_name()
        .ok_or_else(|| anyhow!("{} has no final component", dir.display()))?;
    let mut sibling = name.to_os_string();
    sibling.push(suffix);
    Ok(dir.with_file_name(sibling))
}

#[cfg(test)]
mod tests {
    use std::fs::TryLockError;

    use super::*;
    use crate::build_support::test_dir::TestDir;

    #[test]
    fn lock_is_exclusive_until_dropped() {
        let temp = TestDir::new("install-lock");
        let install_dir = temp.path().join("llvm");
        let lock = InstallLock::acquire(&install_dir).unwrap();

        let other = File::open(sibling_path(&install_dir, LOCK_SUFFIX).unwrap()).unwrap();
        assert!(matches!(other.try_lock(), Err(TryLockError::WouldBlock)));

        drop(lock);
        other.try_lock().unwrap();
    }

    #[test]
    fn staging_dir_replaces_leftover_and_is_removed_on_drop() {
        let temp = TestDir::new("install-staging");
        let install_dir = temp.path().join("llvm");
        let lock = InstallLock::acquire(&install_dir).unwrap();
        let leftover = sibling_path(&install_dir, STAGING_SUFFIX).unwrap();
        fs::create_dir_all(&leftover).unwrap();
        fs::write(leftover.join("partial"), b"interrupted").unwrap();

        let staging = StagingDir::create_for(&install_dir, &lock).unwrap();
        assert_eq!(fs::read_dir(staging.path()).unwrap().count(), 0);

        drop(staging);
        assert!(!leftover.exists());
    }

    #[test]
    fn install_staged_replaces_incomplete_install() {
        let temp = TestDir::new("install-stale");
        let install_dir = temp.path().join("llvm");
        let lock = InstallLock::acquire(&install_dir).unwrap();
        fs::create_dir_all(&install_dir).unwrap();
        fs::write(install_dir.join("stale"), b"old").unwrap();
        let staged = temp.path().join("staged");
        fs::create_dir_all(&staged).unwrap();
        fs::write(staged.join("fresh"), b"new").unwrap();

        install_staged(&staged, &install_dir, &lock).unwrap();

        assert!(!install_dir.join("stale").exists());
        assert_eq!(fs::read(install_dir.join("fresh")).unwrap(), b"new");
        assert!(!staged.exists());
    }

    #[test]
    fn sibling_path_rejects_path_without_final_component() {
        assert!(sibling_path(Path::new("/"), LOCK_SUFFIX).is_err());
    }
}
