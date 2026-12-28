//! The toolchain of the project being analyzed: which `rustc` is used, that it
//! is the pinned one, and where the driver and its shared libraries live.

use crate::outcome::refuse;
use anyhow::{bail, Context, Result};
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

// Shared with `build.rs` so the pin can't drift between the build-time
// check (the toolchain compiling this binary) and the run-time check below
// (the toolchain of the project being analyzed).
include!("toolchain_spec.rs");

/// The `cargo` line a user repeats under the pinned toolchain after a
/// mismatch; `...` stands for whatever arguments they ran with.
const RERUN_CHECKER: &str = "no-alloc ...";

pub(crate) fn host_triple(rustc: &str) -> Result<String> {
    Ok(rustc_stdout(
        rustc,
        &["--print", "host-tuple"],
        "host-tuple output is not UTF-8",
    )?
    .trim()
    .to_owned())
}

/// Variables that make Cargo compile with a program other than the
/// toolchain's own `rustc`. The driver links its own rustc and ignores the
/// binary Cargo hands it, so a script behind one of these (adding `--cfg`
/// flags, say) shapes the shipped build but never the checked one.
pub(crate) const RUSTC_OVERRIDE_VARS: &[&str] = &["RUSTC", "CARGO_BUILD_RUSTC"];

/// The override variables `is_set` reports, in declaration order. Taking the
/// predicate keeps this testable without touching process-wide state.
pub(crate) fn rustc_overrides_set(is_set: impl Fn(&str) -> bool) -> Vec<&'static str> {
    RUSTC_OVERRIDE_VARS
        .iter()
        .copied()
        .filter(|name| is_set(name))
        .collect()
}

pub(crate) fn reject_rustc_override(report_path: &Path) -> Result<()> {
    let set = rustc_overrides_set(|name| env::var_os(name).is_some());
    if set.is_empty() {
        return Ok(());
    }
    Err(refuse(
        report_path,
        format!(
            "{} is set, but the checker compiles with the toolchain's own rustc and cannot honour a \
             substitute: a custom rustc would shape the shipped build and not the checked one. \
             Unset it; the checker owns its compiler",
            set.join("/")
        ),
    ))
}

/// The `rustc` Cargo would find on `PATH`, as an absolute path. Not
/// canonicalized: under rustup this is a symlink to the `rustup` proxy, which
/// only dispatches on the name it was invoked by.
///
/// The probes and the build both use this one path (the build is handed it as
/// `RUSTC`), so what was validated is what runs.
pub(crate) fn resolve_rustc() -> Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = env::var_os("PATH").context("PATH is not set, so `rustc` cannot be found")?;
    for directory in env::split_paths(&path) {
        let candidate = directory.join("rustc");
        let executable = fs::metadata(&candidate)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0);
        if executable {
            return std::path::absolute(&candidate)
                .with_context(|| format!("failed to absolutize {}", candidate.display()));
        }
    }
    bail!("no executable `rustc` found on PATH")
}

/// A `rustc` that has been through, in this order: the override refusal,
/// resolution from `PATH`, and the pinned-toolchain check. [`validate_toolchain`]
/// is the only way to get one, so holding it is the proof that every probe and
/// the build itself use the compiler that was validated. It replaces a
/// `String` and a `PathBuf` that had to be kept in step by hand.
#[derive(Debug)]
pub(crate) struct ValidatedRustc {
    path: PathBuf,
    text: String,
}

impl ValidatedRustc {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.text
    }

    /// Skips validation so tests of what is *done with* a validated compiler
    /// need no real toolchain.
    #[cfg(test)]
    pub(crate) fn for_test(path: PathBuf) -> Self {
        let text = path.to_string_lossy().into_owned();
        Self { path, text }
    }

    /// The last step: `path` must be UTF-8 (it is passed to probes as text)
    /// and the pinned toolchain.
    fn verify(path: PathBuf) -> Result<Self> {
        let text = path
            .to_str()
            .context("the path of `rustc` is not valid UTF-8")?
            .to_owned();
        verify_pinned_toolchain(&text, RERUN_CHECKER)?;
        Ok(Self { path, text })
    }
}

/// Checked before anything else touches Cargo: a project pinned to the wrong
/// toolchain otherwise fails much further down, in `sysroot_lib_dir`, as a raw
/// dynamic-linker error instead of an actionable message.
///
/// The override check comes first so that no probe ever runs a substitute
/// compiler, and the probes after it use the same resolved path the build is
/// handed.
pub(crate) fn validate_toolchain(report_path: &Path) -> Result<ValidatedRustc> {
    reject_rustc_override(report_path)?;
    ValidatedRustc::verify(resolve_rustc()?)
}

/// The environment variables that occupy the slot the driver runs in.
const WRAPPER_VARS: &[&str] = &["RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"];

/// The wrapper variables `value` finds set, in declaration order. Taking the
/// lookup keeps this testable without touching process-wide state.
fn wrapper_vars_set(value: impl Fn(&str) -> Option<OsString>) -> Vec<&'static str> {
    WRAPPER_VARS
        .iter()
        .copied()
        // Empty is how Cargo spells "no wrapper", and the build overwrites both.
        .filter(|name| value(name).is_some_and(|value| !value.is_empty()))
        .collect()
}

fn wrapper_env_refusal(set: &[&str]) -> String {
    let unset: String = set.iter().map(|name| format!("-u {name} ")).collect();
    format!(
        "{} is set, but cargo-no-alloc runs its analysis driver as the rustc wrapper and cannot \
         run yours as well. Unset it for this run: `env {unset}cargo no-alloc ...`",
        set.join("/")
    )
}

/// `RUSTC_WRAPPER`/`RUSTC_WORKSPACE_WRAPPER` in the environment: the driver
/// needs that slot, and unlike a configured wrapper (which is blanked) an
/// environment one is the caller saying "run my program here", so it is refused.
pub(crate) fn reject_wrapper_env(report_path: &Path) -> Result<()> {
    let set = wrapper_vars_set(|name| env::var_os(name));
    if set.is_empty() {
        return Ok(());
    }
    Err(refuse(report_path, wrapper_env_refusal(&set)))
}

pub(crate) fn sysroot_lib_dir(rustc: &str) -> Result<PathBuf> {
    Ok(PathBuf::from(rustc_sysroot(rustc)?).join("lib"))
}

// `no-alloc-driver` dynamically links `librustc_driver-*.so`/`libLLVM.so`,
// which live in the sysroot rather than next to the binary. A binary built
// on one machine (e.g. CI) and run on another can't rely on a path baked in
// at build time, so this is resolved fresh from whatever `rustc` is active
// for the invoking project and threaded through as `LD_LIBRARY_PATH`.
pub(crate) fn combined_ld_library_path(
    sysroot_lib: &Path,
    existing: Option<&std::ffi::OsStr>,
) -> OsString {
    match existing {
        Some(existing) if !existing.is_empty() => {
            let mut combined = sysroot_lib.as_os_str().to_owned();
            combined.push(":");
            combined.push(existing);
            combined
        }
        _ => sysroot_lib.as_os_str().to_owned(),
    }
}

pub(crate) fn find_driver() -> Result<PathBuf> {
    let exe = env::current_exe().context("failed to resolve current executable")?;
    let sibling = exe
        .parent()
        .context("current executable has no parent")?
        .join("no-alloc-driver");
    Ok(if sibling.is_file() {
        sibling
    } else {
        PathBuf::from("no-alloc-driver")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::FAKE_RUSTC;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn ld_library_path_without_existing_value() {
        assert_eq!(
            combined_ld_library_path(Path::new("/fake/sysroot/lib"), None),
            OsString::from("/fake/sysroot/lib")
        );
    }

    #[test]
    fn ld_library_path_prepended_to_existing_value() {
        assert_eq!(
            combined_ld_library_path(
                Path::new("/fake/sysroot/lib"),
                Some(std::ffi::OsStr::new("/other/lib"))
            ),
            OsString::from("/fake/sysroot/lib:/other/lib")
        );
    }

    #[test]
    fn ld_library_path_treats_empty_existing_value_as_absent() {
        assert_eq!(
            combined_ld_library_path(
                Path::new("/fake/sysroot/lib"),
                Some(std::ffi::OsStr::new(""))
            ),
            OsString::from("/fake/sysroot/lib")
        );
    }

    #[test]
    fn verify_pinned_toolchain_accepts_the_pinned_version() -> Result<()> {
        let _guard = FAKE_RUSTC
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let directory = std::env::temp_dir().join(format!(
            "cargo_no_alloc_toolchain_ok_{}_{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&directory)?;
        let fake_rustc = directory.join("rustc");
        std::fs::write(
            &fake_rustc,
            "#!/bin/sh\nprintf 'release: 1.103.0-nightly\\ncommit-hash: 1e69bab43\\nhost: x86_64-unknown-linux-gnu\\n'\n",
        )?;
        let mut permissions = std::fs::metadata(&fake_rustc)?.permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&fake_rustc, permissions)?;

        let result = verify_pinned_toolchain(&fake_rustc.to_string_lossy(), RERUN_CHECKER);
        std::fs::remove_dir_all(directory)?;
        result
    }

    /// What a `ValidatedRustc` carries is exactly the path that was probed, in
    /// both spellings, so nothing downstream can use a different compiler.
    #[test]
    fn a_validated_rustc_is_the_path_that_passed_the_probe() -> Result<()> {
        let _guard = FAKE_RUSTC
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let directory =
            std::env::temp_dir().join(format!("cargo_no_alloc_validated_{}", std::process::id()));
        std::fs::create_dir_all(&directory)?;
        let fake_rustc = directory.join("rustc");
        std::fs::write(
            &fake_rustc,
            "#!/bin/sh\nprintf 'release: 1.103.0-nightly\\ncommit-hash: 1e69bab43\\nhost: x86_64-unknown-linux-gnu\\n'\n",
        )?;
        let mut permissions = std::fs::metadata(&fake_rustc)?.permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&fake_rustc, permissions)?;

        let validated = ValidatedRustc::verify(fake_rustc.clone());
        std::fs::remove_dir_all(directory)?;
        let validated = validated?;
        assert_eq!(validated.path(), fake_rustc);
        assert_eq!(Path::new(validated.as_str()), fake_rustc);
        // A compiler that fails the probe never becomes one.
        assert!(ValidatedRustc::verify(PathBuf::from("/nonexistent/rustc")).is_err());
        Ok(())
    }

    #[test]
    fn verify_pinned_toolchain_rejects_a_mismatched_version() -> Result<()> {
        let _guard = FAKE_RUSTC
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let directory = std::env::temp_dir().join(format!(
            "cargo_no_alloc_toolchain_bad_{}_{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&directory)?;
        let fake_rustc = directory.join("rustc");
        std::fs::write(
            &fake_rustc,
            "#!/bin/sh\nprintf 'release: 1.98.0-stable\\ncommit-hash: deadbeef00\\nhost: x86_64-unknown-linux-gnu\\n'\n",
        )?;
        let mut permissions = std::fs::metadata(&fake_rustc)?.permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&fake_rustc, permissions)?;

        let error = verify_pinned_toolchain(&fake_rustc.to_string_lossy(), RERUN_CHECKER)
            .expect_err("mismatched toolchain must be rejected");
        assert!(error.to_string().contains("nightly-2026-12-20"));
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    /// A first run on the wrong toolchain is the most common setup failure,
    /// so the error has to carry the commands that fix it.
    #[test]
    fn a_toolchain_mismatch_prints_the_fix() {
        let message = toolchain_mismatch_message(
            "rustc 1.100.0 (0ef1bc386 2026-11-09)",
            "x86_64-unknown-linux-gnu",
            RERUN_CHECKER,
        );
        assert!(message.contains("rustc 1.100.0"), "{message}");
        assert!(
            message.contains(
                "rustup toolchain install nightly-2026-12-20 --component rustc-dev,rust-src\n"
            ),
            "{message}"
        );
        assert!(
            message.contains("cargo +nightly-2026-12-20 no-alloc ..."),
            "{message}"
        );
        assert!(message.contains("rust-toolchain.toml"), "{message}");
        // Only contributors need it (`cargo llvm-cov`); the driver does not.
        assert!(!message.contains("llvm-tools"), "{message}");
    }

    /// No toolchain makes a non-Linux host work, so offering one would mislead.
    #[test]
    fn a_non_linux_host_is_not_offered_a_toolchain_install() {
        let message = toolchain_mismatch_message(
            "rustc 1.101.0-nightly",
            "aarch64-apple-darwin",
            RERUN_CHECKER,
        );
        assert!(message.contains("Linux"), "{message}");
        assert!(!message.contains("rustup toolchain install"), "{message}");
    }

    #[test]
    fn a_missing_component_names_the_rustup_command() {
        assert_eq!(
            missing_component_message("rustc-dev"),
            "nightly-2026-12-20 is missing the rustc-dev component; add it with:\n    \
             rustup component add rustc-dev --toolchain nightly-2026-12-20"
        );
    }

    /// `PINNED_TOOLCHAIN` is the name every message prints, and
    /// `rust-toolchain.toml` is what contributors and CI install; a bump must
    /// move both.
    #[test]
    fn the_pinned_toolchain_name_matches_rust_toolchain_toml() -> Result<()> {
        let manifest = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../rust-toolchain.toml"),
        )?;
        let channel = format!("channel = \"{PINNED_TOOLCHAIN}\"");
        assert!(manifest.contains(&channel), "{manifest}");
        Ok(())
    }

    #[test]
    fn a_wrapper_refusal_keeps_the_reason_and_says_how_to_proceed() {
        assert!(wrapper_vars_set(|_| None).is_empty());
        // Cargo runs no wrapper for an empty value; it is how one is disabled.
        assert!(wrapper_vars_set(|_| Some("".into())).is_empty());
        let set = wrapper_vars_set(|name| (name == "RUSTC_WRAPPER").then(|| "sccache".into()));
        assert_eq!(set, ["RUSTC_WRAPPER"]);
        let message = wrapper_env_refusal(&set);
        assert!(message.starts_with("RUSTC_WRAPPER is set"), "{message}");
        assert!(message.contains("driver"), "{message}");
        assert!(
            message.contains("env -u RUSTC_WRAPPER cargo no-alloc ..."),
            "{message}"
        );
        let both = wrapper_env_refusal(&wrapper_vars_set(|_| Some("sccache".into())));
        assert!(
            both.contains("env -u RUSTC_WRAPPER -u RUSTC_WORKSPACE_WRAPPER cargo no-alloc ..."),
            "{both}"
        );
    }

    #[test]
    fn rustc_override_vars_are_named_in_the_refusal() {
        assert!(rustc_overrides_set(|_| false).is_empty());
        assert_eq!(rustc_overrides_set(|name| name == "RUSTC"), ["RUSTC"]);
        assert_eq!(
            rustc_overrides_set(|name| name == "CARGO_BUILD_RUSTC"),
            ["CARGO_BUILD_RUSTC"]
        );
    }
}
