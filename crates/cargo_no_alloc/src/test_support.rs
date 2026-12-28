//! Shared by every module's unit tests.

use anyhow::Result;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Serializes every test that spawns a process, that mutates the process
/// environment or current directory, or that asserts a file lock is released
/// (a sibling's child inherits the locked fd too, until it execs).
///
/// One static for the whole crate, on purpose: a lock per module would let
/// two modules' tests run each other's critical sections, which brings back
/// the intermittent failures this exists to prevent.
///
/// Writing an executable and running it is not thread-safe against a
/// *sibling* doing the same: the other test's `Command::spawn` inherits
/// the still-open write fd, and the exec then fails with `ETXTBSY`
/// ("Text file busy"). It reproduced about half the time here, as
/// whichever test lost the race failing with a spawn error instead of
/// the verdict it asserts on.
pub(crate) static FAKE_RUSTC: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

/// Ignores poisoning, so one failing test does not fail every other holder.
pub(crate) fn lock_fake_rustc() -> std::sync::MutexGuard<'static, ()> {
    FAKE_RUSTC
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `label` must be unique in the crate: tests share a process, so the process
/// ID only separates concurrent runs.
pub(crate) fn temp_dir(label: &str) -> Result<PathBuf> {
    let directory =
        std::env::temp_dir().join(format!("cargo_no_alloc_{label}_{}", std::process::id()));
    std::fs::create_dir_all(&directory)?;
    Ok(directory)
}

/// Callers that run the result must hold `FAKE_RUSTC`.
pub(crate) fn write_executable(path: &Path, script: &str) -> Result<()> {
    std::fs::write(path, script)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}
