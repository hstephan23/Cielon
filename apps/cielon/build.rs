fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let plist = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../dist/macos/Info-unbundled.plist");
        println!("cargo:rerun-if-changed={}", plist.display());
        println!(
            "cargo:rustc-link-arg-bin=cielon=-Wl,-sectcreate,__TEXT,__info_plist,{}",
            plist.display()
        );
    }
    println!("cargo:rerun-if-changed=../../Cargo.toml");
    println!("cargo:rerun-if-env-changed=CIELON_ENGINE_VERSION");
    println!("cargo:rerun-if-env-changed=ZERON_ENGINE_VERSION");
    println!("cargo:rerun-if-changed=../../dist/windows/cielon.rc");
    println!("cargo:rerun-if-changed=../../dist/windows/cielon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        let text = std::fs::read_to_string(&manifest).unwrap_or_default();
        let version = std::env::var("CIELON_ENGINE_VERSION")
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .or_else(|| {
                std::env::var("ZERON_ENGINE_VERSION")
                    .ok()
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
            })
            .or_else(|| workspace_version(&text))
            .unwrap_or_default();
        let (major, minor, patch) = parse_version_triple(&version);
        let core = format!("{major}.{minor}.{patch}");
        let macros = [
            format!("CIELON_VER_MAJOR={major}"),
            format!("CIELON_VER_MINOR={minor}"),
            format!("CIELON_VER_PATCH={patch}"),
            format!("CIELON_VER_STR_RAW={core}"),
        ];
        embed_resource::compile_for("../../dist/windows/cielon.rc", &["cielon"], &macros)
            .manifest_required()
            .expect("Windows app icon resource compilation failed");
    }
}

fn workspace_version(toml: &str) -> Option<String> {
    let mut inside = false;
    for line in toml.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            inside = line == "[workspace.package]";
        } else if inside && let Some(rest) = line.strip_prefix("version") {
            let value = rest.trim_start().strip_prefix('=')?.trim();
            return Some(value.trim_matches('"').to_string());
        }
    }
    None
}

fn parse_version_triple(version: &str) -> (u32, u32, u32) {
    let core = version.split('-').next().unwrap_or(version);
    let mut parts = core.split('.').filter_map(|p| p.parse::<u32>().ok());
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}
