// Installer icon. (droidbox.exe itself is appended to the built installer by
// build-installer.ps1, not compiled in.)
fn main() {
    println!("cargo:rerun-if-changed=../assets/droidbox.ico");
    embed_resource::compile("setup.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("embed installer icon");
}
