use bc_core::updates;

#[test]
fn recognises_a_build_off_the_unstable_channel() {
    for version in [
        "1.2.3-unstable.42",
        "1.2.3-unstable",
        "1.2.3-UNSTABLE.1",
        "  1.2.3-unstable.7  ",
    ] {
        assert!(updates::is_unstable(Some(version)), "{version:?}");
    }
}

#[test]
fn everything_else_is_a_release() {
    for version in [
        Some("1.2.3"),
        Some("1.2.3-beta.1"),
        Some(""),
        Some("   "),
        None,
    ] {
        assert!(!updates::is_unstable(version), "{version:?}");
    }
}

/// Build metadata is not part of the pre-release tag, and a version carrying the word in the
/// wrong half of it is a release. A substring match would get this backwards and hand a stable
/// copy the unstable feed.
#[test]
fn build_metadata_does_not_name_a_channel() {
    for version in ["1.2.3+unstable", "1.2.3+unstable-notes"] {
        assert!(!updates::is_unstable(Some(version)), "{version:?}");
    }
}

/// The channel is the first dot-separated identifier of the pre-release tag, so a tag that
/// merely contains it later does not match.
#[test]
fn only_the_first_identifier_names_the_channel() {
    assert!(!updates::is_unstable(Some("1.2.3-beta.unstable.1")));
}

/// The version CI stamps is the same string it hands `vpk pack --channel`, so the two
/// halves of the arrangement have to agree on the spelling.
#[test]
fn the_channel_name_is_what_ci_packs_with() {
    assert_eq!("unstable", updates::UNSTABLE);
}

/// A local build never takes an update, so this going wrong either way is a developer's build
/// replaced by the last release on exit, or a release that never updates again.
#[test]
fn recognises_a_local_build() {
    for version in [
        "0.1.2-local.20261111093000",
        "0.1.2-LOCAL",
        " 0.1.2-local.1+abc ",
    ] {
        assert!(updates::is_local(Some(version)), "{version:?}");
        assert!(!updates::is_unstable(Some(version)), "{version:?}");
    }
}

#[test]
fn everything_else_is_not_local() {
    for version in [
        Some("0.1.1"),
        Some("0.1.2-unstable.9"),
        Some("0.1.2+local"),
        Some("0.1.2-beta.local"),
        Some("0.1.2-localish.1"),
        Some(""),
        None,
    ] {
        assert!(!updates::is_local(version), "{version:?}");
    }
}

/// The spelling `install.ps1 -Local` packs with.
#[test]
fn the_local_channel_name_is_what_install_ps1_packs_with() {
    assert_eq!("local", updates::LOCAL);
}
