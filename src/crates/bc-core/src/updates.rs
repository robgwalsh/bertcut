//! Which release channel a build came off, read from the build's own version string.
//!
//! An unstable build is packed by CI with `--channel unstable` and versioned
//! `1.2.3-unstable.42`, so the version already carries the answer — there is no second
//! source to drift from it, and unlike asking Velopack it answers for a build that was
//! never installed.
//!
//! The distinction is load-bearing rather than cosmetic: unstable ships as a GitHub
//! *pre-release* and stable does not, so it decides the `prerelease` flag the update source
//! is built with. Get it wrong in one direction and an unstable copy never finds its own
//! feed; get it wrong in the other and a stable copy is handed a pre-release that carries
//! no feed for its channel.
//!
//! It matches the *first identifier of the SemVer pre-release tag*, not a substring, so
//! build metadata (`1.2.3+unstable`) and unrelated tags (`1.2.3-beta.1`) are both stable.

/// The channel name CI passes to `vpk pack --channel` for builds off `main`.
pub const UNSTABLE: &str = "unstable";

/// The channel `install.ps1 -Local` packs a checkout's own build into. A copy installed
/// from it never takes an update: the newest published release is not newer than what the
/// developer is working on, and updates are mandatory.
pub const LOCAL: &str = "local";

/// Whether `version` names a build from the unstable channel.
pub fn is_unstable(version: Option<&str>) -> bool {
    channel_of(version).eq_ignore_ascii_case(UNSTABLE)
}

/// Whether `version` names a checkout's build installed locally.
pub fn is_local(version: Option<&str>) -> bool {
    channel_of(version).eq_ignore_ascii_case(LOCAL)
}

/// The first identifier of the pre-release tag, or empty when there is none.
fn channel_of(version: Option<&str>) -> &str {
    let value = version.unwrap_or("").trim();

    // Build metadata sits after '+' and is not part of the pre-release tag. Stripping it
    // first is what keeps "1.2.3+unstable-notes" a stable version.
    let value = value.split('+').next().unwrap_or("");

    let Some((_, prerelease)) = value.split_once('-') else {
        return "";
    };

    // The tag is dot-separated identifiers and the channel is the first of them, so
    // "unstable.42" matches while "beta.1" does not.
    prerelease.split('.').next().unwrap_or("")
}
