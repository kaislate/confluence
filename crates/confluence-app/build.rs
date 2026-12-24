//! The icon and the version details Explorer shows for the program.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/confluence.ico");
    // `cfg` would name the machine that builds, not the one it builds for.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let made = winresource::WindowsResource::new()
        .set_icon("assets/confluence.ico")
        .set("ProductName", "Confluence")
        .set("FileDescription", "Confluence")
        .set("OriginalFilename", "confluence.exe")
        .set("LegalCopyright", "Confluence contributors, GPL-3.0-or-later")
        .compile();
    if let Err(e) = made {
        // The program works without them: say so and go on.
        println!("cargo:warning=no icon or version details in confluence.exe: {e}");
    }
}
