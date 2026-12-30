// Icon, version info and an "asInvoker" manifest. Without the manifest, Windows' installer
// detection sees "setup" in the name and asks for admin rights, which this per-user installer
// doesn't need.
fn main() {
    println!("cargo:rerun-if-changed=../assets/ytmusic.ico");
    println!("cargo:rerun-if-env-changed=YTMUSIC_EXE");
    println!("cargo:rerun-if-env-changed=YTMUSIC_VERSION");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../assets/ytmusic.ico");
        res.set("FileDescription", "ytmusic setup");
        res.set("ProductName", "ytmusic");
        res.set_manifest(
            r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false" />
      </requestedPrivileges>
    </security>
  </trustInfo>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>"#,
        );
        res.compile().expect("compile Windows resources (needs rc.exe from the Windows SDK)");
    }
}
