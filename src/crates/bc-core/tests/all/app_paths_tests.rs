//! The state root and the one-time move off it.
//!
//! The move matters more than it looks: `%LOCALAPPDATA%\BertCut` is now the Velopack install
//! directory, and the installer empties it. Anything the migration leaves behind is deleted by
//! the update that follows.
//!
//! The C# class set `BERTCUT_STATE_DIR` in-process, serialised by an xUnit collection. Here tests
//! share one process on parallel threads, so none of them touches the variable: the rules it
//! drives take its value as an argument (`root_for`, `migrate_unless_overridden`).

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use bc_core::session::app_paths;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn the_override_relocates_every_path() {
    let scratch = Path::new(r"X:\scratch\state");
    let root = app_paths::root_for(
        Some(OsStr::new(r"X:\scratch\state")),
        Path::new(r"C:\Users\someone"),
    );

    assert_eq!(scratch, root);
    assert_eq!("BERTCUT_STATE_DIR", app_paths::OVERRIDE_VARIABLE);

    // Every other path is the root as it is read at that moment, so whatever relocates the
    // root relocates all of them.
    let live = app_paths::root();
    assert_eq!(live.join("sessions"), app_paths::sessions());
    assert_eq!(live.join("controls.json"), app_paths::controls());
    assert_eq!(live.join("cache"), app_paths::cache());
}

/// Read on every access rather than cached, so a harness that sets the variable in-process
/// before its first store call is still obeyed.
#[test]
fn the_override_is_read_every_time() {
    let profile = Path::new(r"C:\Users\someone");

    // Nothing is remembered between calls: the answer follows the value it is given.
    assert_eq!(
        Path::new(r"X:\one"),
        app_paths::root_for(Some(OsStr::new(r"X:\one")), profile)
    );
    assert_eq!(
        Path::new(r"X:\two"),
        app_paths::root_for(Some(OsStr::new(r"X:\two")), profile)
    );
    assert_eq!(profile.join(".bertcut"), app_paths::root_for(None, profile));
    assert_eq!(
        profile.join(".bertcut"),
        app_paths::root_for(Some(OsStr::new("")), profile)
    );

    // And the live one reads the environment as it is now.
    let now = env::var_os(app_paths::OVERRIDE_VARIABLE);
    let profile = PathBuf::from(env::var_os("USERPROFILE").unwrap_or_default());
    assert_eq!(
        app_paths::root_for(now.as_deref(), &profile),
        app_paths::root()
    );
}
#[test]
fn without_an_override_state_lives_in_the_profile() {
    let profile = Path::new(r"C:\Users\someone");

    assert_eq!(profile.join(".bertcut"), app_paths::root_for(None, profile));
}

/// The install directory is emptied by every update, so nothing may resolve into it.
#[test]
fn the_default_root_is_not_the_install_directory() {
    let profile = PathBuf::from(env::var_os("USERPROFILE").unwrap_or_default());
    let install = PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default()).join("BertCut");
    let root = app_paths::root_for(None, &profile);

    assert!(
        !root
            .to_string_lossy()
            .to_lowercase()
            .starts_with(&install.to_string_lossy().to_lowercase()),
        "{} is inside the Velopack install directory {}.",
        root.display(),
        install.display()
    );
}
#[test]
fn sessions_the_key_map_and_the_cache_all_move() {
    let temp = tempfile::tempdir().unwrap();
    let legacy = temp.path().join("legacy");
    let root = temp.path().join("root");

    write(&legacy.join("sessions").join("a.json"), "session");
    write(&legacy.join("cache").join("peaks").join("b.bin"), "peaks");
    write(&legacy.join("controls.json"), "keys");

    app_paths::migrate(&legacy, &root);

    assert_eq!(
        "session",
        fs::read_to_string(root.join("sessions").join("a.json")).unwrap()
    );
    assert_eq!(
        "peaks",
        fs::read_to_string(root.join("cache").join("peaks").join("b.bin")).unwrap()
    );
    assert_eq!(
        "keys",
        fs::read_to_string(root.join("controls.json")).unwrap()
    );

    assert!(!legacy.join("sessions").exists());
}

/// A destination that already exists is a copy that has already migrated — or one whose user
/// has since edited a key binding. Overwriting either would be the migration undoing work.
#[test]
fn an_existing_root_is_left_alone() {
    let temp = tempfile::tempdir().unwrap();
    let legacy = temp.path().join("legacy");
    let root = temp.path().join("root");

    write(&legacy.join("controls.json"), "old");
    write(&root.join("controls.json"), "current");

    app_paths::migrate(&legacy, &root);

    assert_eq!(
        "current",
        fs::read_to_string(root.join("controls.json")).unwrap()
    );
}

/// A fresh install has nothing to move, and must not create an empty root for it.
#[test]
fn nothing_to_migrate_creates_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");

    app_paths::migrate(&temp.path().join("absent"), &root);

    assert!(!root.exists());
}

/// The harness sets the override, and a scripted run must not reach into the real profile in
/// either direction — reading a session out of it or moving one into it.
#[test]
fn an_overridden_root_is_never_migrated_into() {
    let temp = tempfile::tempdir().unwrap();
    let legacy = temp.path().join("legacy");
    let default = temp.path().join("default");
    let scratch = temp.path().join("scratch");

    write(&legacy.join("sessions").join("a.json"), "session");

    app_paths::migrate_unless_overridden(Some(scratch.as_os_str()), &legacy, &default);

    assert!(!default.exists());
    assert!(!scratch.exists());
    assert!(legacy.join("sessions").join("a.json").exists());

    // Without the override the same call does move it, so the refusal above is the override's.
    app_paths::migrate_unless_overridden(None, &legacy, &default);
    assert!(default.join("sessions").join("a.json").exists());
}
