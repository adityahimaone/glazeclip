use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=Info.plist");
    println!("cargo:rerun-if-changed=assets/app.ico");

    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => {
            println!("cargo:rustc-link-lib=framework=Security");
            println!("cargo:rustc-link-lib=framework=LocalAuthentication");
            println!("cargo:rustc-link-lib=framework=QuickLookUI");
            println!("cargo:rustc-link-lib=framework=Carbon");
        }
        Ok("windows") => {
            embed_windows_resources();
        }
        _ => {}
    }
}

/// Embeds `assets/app.ico` (resource ID 1) and Windows PE VersionInfo metadata into
/// `glazeclip.exe` on native Windows MSVC builds with zero external crate dependencies.
fn embed_windows_resources() {
    // Only invoke the Windows SDK resource compiler on native Windows MSVC builds so
    // macOS `cargo wcheck` cross-checks (`x86_64-pc-windows-gnu`) continue to work cleanly.
    if !cfg!(windows) || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }

    let Some(rc_exe) = find_windows_rc_exe() else {
        println!(
            "cargo:warning=Windows SDK rc.exe not found; skipping app.ico & VersionInfo embedding"
        );
        return;
    };

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap_or_default());
    let icon_path = manifest_dir.join("assets").join("app.ico");
    if !icon_path.exists() {
        println!("cargo:warning=assets/app.ico not found; skipping Windows icon embedding");
        return;
    }

    let pkg_version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let (v1, v2, v3, v4) = parse_windows_version_quad(&pkg_version);
    let icon_escaped = icon_path.to_string_lossy().replace('\\', "\\\\");

    let rc_content = format!(
        r#"#pragma code_page(65001)

1 ICON "{icon_escaped}"

1 VERSIONINFO
FILEVERSION {v1},{v2},{v3},{v4}
PRODUCTVERSION {v1},{v2},{v3},{v4}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "CompanyName", "GlazeClip"
            VALUE "FileDescription", "GlazeClip - Native Liquid Glass Clipboard Manager"
            VALUE "FileVersion", "{v1}.{v2}.{v3}.{v4}"
            VALUE "InternalName", "glazeclip.exe"
            VALUE "LegalCopyright", "Copyright (c) GlazeClip Contributors (MIT License)"
            VALUE "OriginalFilename", "glazeclip.exe"
            VALUE "ProductName", "GlazeClip"
            VALUE "ProductVersion", "{pkg_version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );

    let rc_path = out_dir.join("glazeclip.rc");
    let res_path = out_dir.join("glazeclip.res");
    if let Err(err) = fs::write(&rc_path, rc_content) {
        println!("cargo:warning=Failed to write glazeclip.rc: {err}");
        return;
    }

    let status = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status();

    match status {
        Ok(s) if s.success() && res_path.exists() => {
            let res_display = res_path.display();
            println!("cargo:rustc-link-arg-bin=glazeclip={res_display}");
        }
        Ok(s) => {
            println!("cargo:warning=rc.exe exited with status {s}; skipping resource embedding");
        }
        Err(err) => {
            let rc_display = rc_exe.display();
            println!("cargo:warning=Failed to run rc.exe ({rc_display}): {err}");
        }
    }
}

fn parse_windows_version_quad(version: &str) -> (u16, u16, u16, u16) {
    let core = version.split(['-', '+']).next().unwrap_or("0.0.0");
    let mut parts = core.split('.').map(|s| s.parse::<u16>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

fn find_windows_rc_exe() -> Option<PathBuf> {
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let arch_dir = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => "x64",
    };

    let sdk_dir = env::var("WindowsSdkDir");
    let sdk_ver = env::var("WindowsSDKVersion");
    if let (Ok(sdk_dir), Ok(sdk_ver)) = (sdk_dir, sdk_ver) {
        let candidate = Path::new(&sdk_dir)
            .join("bin")
            .join(sdk_ver.trim_end_matches(['\\', '/']))
            .join(arch_dir)
            .join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    let default_pf86 = r"C:\Program Files (x86)";
    let pf86 = env::var("ProgramFiles(x86)").unwrap_or_else(|_| default_pf86.to_string());
    let kits_bin = Path::new(&pf86).join("Windows Kits").join("10").join("bin");
    let entries = fs::read_dir(&kits_bin).ok()?;
    let mut versions: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    versions.reverse();

    for ver_dir in versions {
        let candidate = ver_dir.join(arch_dir).join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}
