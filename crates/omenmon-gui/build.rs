fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=../../Resources/Icon.ico");
    println!("cargo:rerun-if-changed=../../Resources/IconTray.ico");
    println!("cargo:rerun-if-changed=../../Resources/IconTrayOutline.ico");
    println!("cargo:rerun-if-changed=../../Resources/Logo128.png");
    println!("cargo:rerun-if-changed=../../Resources/IoMon.ttf");
    println!("cargo:rerun-if-changed=../../OmenMon.manifest");

    slint_build::compile("ui/main.slint").expect("Failed to compile Slint UI");

    if std::env::var("TARGET")
        .unwrap_or_default()
        .contains("windows")
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../Resources/Icon.ico");
        res.set("CompanyName", "OmenMon Contributors");
        res.set("InternalName", "omenmon-gui");
        res.set(
            "FileDescription",
            "OmenMon Reborn GUI: HP Omen & Victus Monitoring & Control",
        );
        res.set("ProductName", "OmenMon Reborn GUI");
        res.set("OriginalFilename", "omenmon-gui.exe");
        res.set(
            "LegalCopyright",
            "Copyright (c) 2023-2024 Piotr Szczepański; OmenMon-Reborn (c) 2026 OmenMon Contributors (GPL-3.0-only)",
        );
        let is_release = std::env::var("PROFILE").unwrap_or_default() == "release";
        if is_release {
            res.set_manifest_file("../../OmenMon.manifest");
        }
        if let Err(e) = res.compile() {
            if is_release {
                panic!("Failed to compile Windows resources in release profile: {e}");
            }
            println!("cargo:warning=Failed to compile Windows resources: {e}");
        }
    }
}
