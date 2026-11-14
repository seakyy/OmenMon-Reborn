fn main() {
    slint_build::compile("ui/main.slint").expect("Failed to compile Slint UI");

    if std::env::var("TARGET").unwrap_or_default().contains("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../resources/Icon.ico");
        res.set("FileDescription", "OmenMon Reborn GUI: HP Omen & Victus Monitoring & Control");
        res.set("ProductName", "OmenMon Reborn GUI");
        res.set("OriginalFilename", "omenmon-gui.exe");
        res.set("LegalCopyright", "Copyright (c) 2026 OmenMon Contributors");
        if std::env::var("PROFILE").unwrap_or_default() == "release" {
            res.set_manifest_file("../../resources/OmenMon.manifest");
        }
        if let Err(e) = res.compile() {
            println!("cargo:warning=Failed to compile Windows resources: {}", e);
        }
    }
}
