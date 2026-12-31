// No file carries a version: the tag is the release. CI hands this build the same string it
// hands `vpk pack --packVersion`, so what the title bar says and what the installed release is
// called cannot drift apart. A build nobody stamped says so.
fn main() {
    let version = std::env::var("BERTCUT_VERSION").unwrap_or_default();
    let version = if version.trim().is_empty() {
        "0.0.0-dev".to_owned()
    } else {
        version.trim().to_owned()
    };

    println!("cargo:rustc-env=BERTCUT_VERSION={version}");
    println!("cargo:rerun-if-env-changed=BERTCUT_VERSION");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=app.ico");

    // The icon and the manifest, for the executable only: a test binary has no use for either.
    embed_resource::compile_for("app.rc", ["BertCut"], embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
