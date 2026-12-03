fn main() {
    use slint_build::{CompilerConfiguration, EmbedResourcesKind};

    println!("cargo:rerun-if-env-changed=NJORUN_BRAND_RAW");
    if std::env::var_os("CARGO_FEATURE_EMBEDDED_RESOURCES").is_some() {
        for path in [
            "tests/fixtures/brand_probe.slint",
            "tests/fixtures/font_probe.slint",
        ] {
            let config = CompilerConfiguration::new()
                .embed_resources(EmbedResourcesKind::EmbedForSoftwareRenderer);
            slint_build::compile_with_config(path, config)
                .unwrap_or_else(|error| panic!("compile {path}: {error}"));
        }
    }
    slint_build::compile("ui/main.slint").expect("compile simulator Slint UI");
    println!("cargo:rerun-if-changed=ui/main.slint");
    println!("cargo:rerun-if-changed=ui/virtual_keyboard.slint");
    println!("cargo:rerun-if-changed=ui/notifications.slint");
}
