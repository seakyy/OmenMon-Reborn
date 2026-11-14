fn main() {
    if std::env::var("TARGET").unwrap_or_default().contains("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../resources/Icon.ico");
        res.set("FileDescription", "OmenMon Reborn: HP Omen & Victus Monitoring & Control");
        res.set("ProductName", "OmenMon Reborn");
        res.set("OriginalFilename", "omenmon.exe");
        res.set("LegalCopyright", "Copyright (c) 2026 OmenMon Contributors");
        // Only embed requireAdministrator manifest in release builds to allow cargo test to run in dev
        if std::env::var("PROFILE").unwrap_or_default() == "release" {
            res.set_manifest_file("../../resources/OmenMon.manifest");
        }
        if let Err(e) = res.compile() {
            println!("cargo:warning=Failed to compile Windows resources: {}", e);
        }
    }
}
