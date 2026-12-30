// Embeds the app icon (assets/ytmusic.ico, made by assets/make_icon.py) in ytmusic.exe.
fn main() {
    println!("cargo:rerun-if-changed=assets/ytmusic.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/ytmusic.ico");
        res.compile_for("ytmusic").expect("compile Windows resources (needs rc.exe from the Windows SDK)");
    }
}
