#[cfg(windows)]
#[path = "assets/mark.rs"]
mod mark;

fn main() -> std::io::Result<()> {
    let version = env!("CARGO_PKG_VERSION");
    let release = match version.strip_suffix("-pre-preview") {
        Some(base) => format!("v{base} · Pre-Preview"),
        None => format!("v{version}"),
    };
    println!("cargo:rustc-env=OXIGIN_RELEASE={release}");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/mark.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows_resources(&release)?;
    }
    Ok(())
}

#[cfg(windows)]
fn windows_resources(release: &str) -> std::io::Result<()> {
    use ico::{IconDir, IconDirEntry, IconImage, ResourceType};
    use std::{env, fs::File, path::PathBuf};
    use winresource::WindowsResource;

    let icon = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("oxigindb.ico");
    let mut dir = IconDir::new(ResourceType::Icon);
    for size in [16, 20, 24, 32, 40, 48, 64, 96, 128, 256] {
        let image = IconImage::from_rgba_data(size, size, mark::raster(size));
        dir.add_entry(IconDirEntry::encode(&image)?);
    }
    dir.write(File::create(&icon)?)?;

    let mut resources = WindowsResource::new();
    resources
        .set_language(0x0407)
        .set_icon(&icon.to_string_lossy())
        .set("ProductVersion", release)
        .set("FileVersion", env!("CARGO_PKG_VERSION"))
        .set("ProductName", "OxiginDB");
    for (binary, description) in [
        ("OxiginUpdate", "OxiginDB Security Updates"),
        ("oxigindb", "OxiginDB Console and Server"),
        ("OxiginStudio", "OxiginDB Studio"),
        ("OxiginWeb", "OxiginDB Web"),
        ("OxiginPG", "OxiginDB PostgreSQL Protocol Server"),
        ("OxiginReplica", "OxiginDB Replication"),
        ("OxiginMCP", "OxiginDB Agent Tools"),
        ("OxiginBridge", "OxiginDB MySQL Bridge"),
    ] {
        if binary == "OxiginUpdate" && env::var_os("CARGO_FEATURE_UPDATES").is_none() {
            continue;
        }
        if binary == "OxiginPG" && env::var_os("CARGO_FEATURE_PG").is_none() {
            continue;
        }
        if binary == "OxiginMCP" && env::var_os("CARGO_FEATURE_MCP").is_none() {
            continue;
        }
        if binary == "OxiginBridge" && env::var_os("CARGO_FEATURE_MYSQL").is_none() {
            continue;
        }
        if binary == "OxiginStudio" && env::var_os("CARGO_FEATURE_STUDIO").is_none() {
            continue;
        }
        if binary == "OxiginWeb" && env::var_os("CARGO_FEATURE_WEB").is_none() {
            continue;
        }
        resources
            .set("FileDescription", description)
            .set("InternalName", binary)
            .set("OriginalFilename", &format!("{binary}.exe"))
            .compile_for(binary)?;
    }
    Ok(())
}
