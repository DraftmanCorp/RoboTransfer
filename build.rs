//! Incorpora nell'eseguibile Windows l'icona, le proprietà di versione e il
//! manifest (DPI PerMonitorV2 e compatibilità Windows 10/11).

fn main() {
    println!("cargo:rerun-if-changed=assets/robotransfer.ico");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let mut parts: Vec<String> = version.split('.').map(|s| s.to_string()).collect();
    while parts.len() < 4 {
        parts.push("0".into());
    }
    let version4 = parts[..4].join(".");

    let manifest = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="RoboTransfer" version="{version4}" processorArchitecture="*"/>
  <description>RoboTransfer</description>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <!-- Windows 10 e Windows 11 -->
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#
    );

    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/robotransfer.ico");
    res.set_manifest(&manifest);
    res.set("FileDescription", "RoboTransfer - copia e spostamento file con Robocopy");
    res.set("ProductName", "RoboTransfer");
    res.set("InternalName", "RoboTransfer");
    res.set("OriginalFilename", "RoboTransfer.exe");
    res.set("FileVersion", &version4);
    res.set("ProductVersion", &version4);
    res.set("LegalCopyright", "MIT License");
    if let Err(e) = res.compile() {
        // Non bloccare la build (es. ambiente senza rc.exe): l'icona della
        // finestra resta comunque generata a runtime.
        println!("cargo:warning=risorse Windows non incorporate: {e}");
    }
}
