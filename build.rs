fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Compiles the Android Emulator's gRPC API (copied from emulator/lib) without needing protoc.
    println!("cargo:rerun-if-changed=proto/emulator_controller.proto");
    let fds = protox::compile(["emulator_controller.proto"], ["proto"])?;
    tonic_build::configure()
        .build_server(false)
        .compile_fds(fds)?;

    // App icon for the .exe (Explorer, taskbar, shortcuts).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/droidbox.ico");
        embed_resource::compile("assets/droidbox.rc", embed_resource::NONE)
            .manifest_optional()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
