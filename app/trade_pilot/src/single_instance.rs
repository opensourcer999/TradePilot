//! Only one `TradePilot` runs on a computer at a time: two would both talk to TWS, place exit orders for the same trades and write
//! the same database. The first one holds an exclusive lock on a file in the data folder.
//!
//! The lock is `File::try_lock` of the standard library. Its documentation: the lock is released when the file is closed, and on
//! Windows it is taken with `LockFileEx`, which the system releases when the process ends - so a crash leaves no lock behind.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

/// The lock of the running instance. It is held as long as this value lives, which is the whole run of the app.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

/// What came of trying to become the running instance.
#[derive(Debug)]
pub enum Claim {
    /// This is the only instance: keep the lock until the app ends.
    Acquired(InstanceLock),
    /// Another instance holds the lock.
    Taken,
    /// The lock file could not be opened or locked, with the reason. The app starts anyway and says so in its log: refusing to start
    /// at all would leave open trades without anyone watching them.
    Unavailable(String),
}

/// Tries to take the lock file at `path`.
#[must_use]
pub fn claim(path: &Path) -> Claim {
    let file = match OpenOptions::new().create(true).write(true).truncate(false).open(path) {
        Ok(file) => file,
        Err(error) => return Claim::Unavailable(format!("the lock file {} cannot be opened: {error}", path.display())),
    };
    match file.try_lock() {
        Ok(()) => Claim::Acquired(InstanceLock { _file: file }),
        Err(TryLockError::WouldBlock) => Claim::Taken,
        Err(TryLockError::Error(error)) => Claim::Unavailable(format!("the lock file {} cannot be locked: {error}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::{claim, Claim};

    #[test]
    fn a_second_instance_is_refused_until_the_first_one_ends() {
        let path = std::env::temp_dir().join(format!("tradepilot-instance-test-{}.lock", std::process::id()));
        let first = claim(&path);
        assert!(matches!(first, Claim::Acquired(_)));
        assert!(matches!(claim(&path), Claim::Taken), "a second one while the first runs");
        drop(first);
        assert!(matches!(claim(&path), Claim::Acquired(_)), "free again once the first one has ended");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_lock_file_that_cannot_be_created_lets_the_app_start_and_says_why() {
        let path = std::env::temp_dir().join(format!("tradepilot-no-such-folder-{}", std::process::id())).join("tradepilot.lock");
        match claim(&path) {
            Claim::Unavailable(reason) => assert!(reason.contains("cannot be opened"), "{reason}"),
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }
}
