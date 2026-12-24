//! The icon and the version details Explorer shows for the program.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../confluence-app/assets/confluence.ico");
    // `cfg` would name the machine that builds, not the one it builds for.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let made = winresource::WindowsResource::new()
        .set_icon("../confluence-app/assets/confluence.ico")
        .set("ProductName", "Confluence")
        .set("FileDescription", "Confluence audio engine")
        .set("OriginalFilename", "confluence-engine.exe")
        .set("LegalCopyright", "Confluence contributors, GPL-3.0-or-later")
        .compile();
    if let Err(e) = made {
        // The program works without them: say so and go on.
        println!("cargo:warning=no icon or version details in confluence-engine.exe: {e}");
    }
}
