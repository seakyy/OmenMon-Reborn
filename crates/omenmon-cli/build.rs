fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../Resources/Icon.ico");
    println!("cargo:rerun-if-changed=../../OmenMon.manifest");

    if std::env::var("TARGET")
        .unwrap_or_default()
        .contains("windows")
    {
        let is_release = std::env::var("PROFILE").unwrap_or_default() == "release";
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../Resources/Icon.ico");
        res.set("CompanyName", "OmenMon Contributors");
        res.set(
            "FileDescription",
            "OmenMon Reborn: HP Omen & Victus Monitoring & Control",
        );
        res.set("InternalName", "omenmon");
        res.set("ProductName", "OmenMon Reborn");
        res.set("OriginalFilename", "omenmon.exe");
        res.set(
            "LegalCopyright",
            "Copyright (c) 2023-2024 Piotr Szczepański; (c) 2026 OmenMon Contributors (GPL-3.0-or-later)",
        );
        // Only embed requireAdministrator manifest in release builds to allow cargo test to run in dev
        if is_release {
            res.set_manifest_file("../../OmenMon.manifest");
        }
        if let Err(e) = res.compile() {
            if is_release {
                panic!(
                    "Failed to compile Windows resources for release build: {}",
                    e
                );
            } else {
                println!("cargo:warning=Failed to compile Windows resources: {}", e);
            }
        }
    }
}
