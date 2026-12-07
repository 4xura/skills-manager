fn main() {
    println!("cargo:rerun-if-changed=assets/skills-manager.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/skills-manager.ico")
        .set("ProductName", "Skills Manager")
        .set("FileDescription", "Skills Manager")
        .set(
            "LegalCopyright",
            "Copyright (c) 2026 Skills Manager contributors",
        )
        .compile()
        .expect("Windows application icon");
}
