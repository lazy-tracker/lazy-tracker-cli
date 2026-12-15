use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::config::paths::{ensure_private_dir, is_owner_only};
use crate::error::StoreError;

const LOCK_TIMEOUT: Duration = Duration::from_secs(120);
const RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// Exclusive advisory lock on `<config_dir>/auth.lock`, held until dropped.
/// Every token write (refresh, login, logout) happens under it so concurrent
/// `lt` processes never spend the same rotating refresh token twice.
///
/// Each acquisition opens its own handle: flock is per open file, so a shared
/// handle would let two threads of one process in at once.
pub struct AuthLock {
    _file: File,
}

impl AuthLock {
    pub fn acquire(config_dir: &Path) -> Result<Self, StoreError> {
        Self::acquire_within(config_dir, LOCK_TIMEOUT)
    }

    fn acquire_within(config_dir: &Path, timeout: Duration) -> Result<Self, StoreError> {
        let path = config_dir.join("auth.lock");
        let fail = |e: io::Error| {
            StoreError::Unavailable(format!("Failed to lock {}: {e}", path.display()))
        };
        ensure_private_dir(config_dir).map_err(fail)?;
        // O_NONBLOCK keeps the open of a FIFO planted at this path from
        // hanging; O_NOFOLLOW keeps a symlink from making us create or lock
        // a file elsewhere.
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .map_err(fail)?;
        ensure_ours(&file, config_dir).map_err(fail)?;

        let deadline = Instant::now() + timeout;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    thread::sleep(RETRY_INTERVAL);
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(StoreError::Unavailable(format!(
                        "Timed out after {}s waiting for {}: another lt process may be holding it. \
                         Wait for it to finish and retry.",
                        timeout.as_secs(),
                        path.display()
                    )));
                }
                Err(TryLockError::Error(e)) => return Err(fail(e)),
            }
        }
    }
}

/// Same trust rule as `FileStore`: a lock file that is not a regular file, is
/// open to others, or belongs to someone other than the directory's owner may
/// have been planted to stall every token write.
fn ensure_ours(file: &File, config_dir: &Path) -> io::Result<()> {
    let meta = file.metadata()?;
    let dir_owner = std::fs::metadata(config_dir)?.uid();
    if !meta.is_file() {
        return Err(refusal("it is not a regular file"));
    }
    if !is_owner_only(&meta, dir_owner) {
        return Err(refusal(
            "it is not owned by you or is accessible to others (chmod 600)",
        ));
    }
    Ok(())
}

fn refusal(reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("refusing to use it: {reason}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{PermissionsExt, symlink};

    const SHORT: Duration = Duration::from_millis(200);

    fn unavailable(result: Result<AuthLock, StoreError>) -> String {
        match result {
            Err(StoreError::Unavailable(message)) => message,
            Err(other) => panic!("unexpected error: {other}"),
            Ok(_) => panic!("expected the lock to be refused"),
        }
    }

    #[test]
    fn creates_an_owner_only_lock_file() {
        let tmp = tempfile::tempdir().unwrap();
        let _lock = AuthLock::acquire(tmp.path()).unwrap();

        let mode = fs::metadata(tmp.path().join("auth.lock"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_held_lock_is_acquired_once_the_holder_drops_it() {
        let tmp = tempfile::tempdir().unwrap();
        drop(AuthLock::acquire(tmp.path()).unwrap());
        AuthLock::acquire_within(tmp.path(), SHORT).unwrap();
    }

    #[test]
    fn waiting_on_a_held_lock_times_out_with_the_path_and_the_likely_cause() {
        let tmp = tempfile::tempdir().unwrap();
        let _held = AuthLock::acquire(tmp.path()).unwrap();

        let started = Instant::now();
        let message = unavailable(AuthLock::acquire_within(tmp.path(), SHORT));

        assert!(started.elapsed() >= SHORT);
        assert!(message.contains("Timed out"), "{message}");
        assert!(message.contains("another lt process"), "{message}");
        assert!(
            message.contains(&tmp.path().join("auth.lock").display().to_string()),
            "{message}"
        );
    }

    #[test]
    fn a_symlink_at_the_lock_path_is_not_followed_and_its_target_is_not_created() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("victim");
        symlink(&target, tmp.path().join("auth.lock")).unwrap();

        unavailable(AuthLock::acquire_within(tmp.path(), SHORT));
        assert!(!target.exists());
    }

    #[test]
    fn a_fifo_at_the_lock_path_is_refused_without_blocking() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("auth.lock");
        let c_path = CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);

        // No reader: opening for write fails at once instead of waiting for one.
        unavailable(AuthLock::acquire_within(tmp.path(), SHORT));

        // With a reader the open succeeds, so the file-type check must refuse it.
        let _reader = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)
            .unwrap();
        let message = unavailable(AuthLock::acquire_within(tmp.path(), SHORT));
        assert!(message.contains("not a regular file"), "{message}");
    }

    #[test]
    fn a_lock_file_accessible_to_others_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("auth.lock");
        fs::write(&path, b"").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o660)).unwrap();

        let message = unavailable(AuthLock::acquire_within(tmp.path(), SHORT));
        assert!(message.contains("accessible to others"), "{message}");
    }

    #[test]
    fn a_group_writable_config_directory_is_still_usable() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("conf");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o775)).unwrap();

        AuthLock::acquire_within(&dir, SHORT).unwrap();
    }
}
