//! Embeds jake's icon in the Windows executable, as icon resource 1. GPUI
//! loads that resource as the window icon, so without it the title bar,
//! taskbar and Alt+Tab show Windows' blank default.

fn main() {
    // Without this, Cargo reruns the script whenever any file in the package
    // changes, which rebuilds jake for nothing on macOS and Linux.
    println!("cargo:rerun-if-changed=build.rs");

    // `cfg!(windows)` describes the machine running this script, not the
    // one jake is built for, so the target comes from Cargo instead.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let icon_dir = std::path::Path::new("assets/icon");
    println!("cargo:rerun-if-changed=assets/icon/jake.rc");
    println!("cargo:rerun-if-changed=assets/icon/jake.ico");
    // The include directory lets the resource compiler find `jake.ico`, which
    // the `.rc` names without a path.
    if let Err(err) = embed_resource::compile(
        icon_dir.join("jake.rc"),
        embed_resource::ParamsIncludeDirs([icon_dir]),
    )
    .manifest_optional()
    {
        panic!("could not embed jake's icon: {err}");
    }
}
