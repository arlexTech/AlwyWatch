// SPDX-License-Identifier: AGPL-3.0-or-later
fn main() {
    windows_resources();
    // The shared catalogs (/i18n/<lang>.po) in the layout Slint bundles from:
    // <dir>/<lang>/LC_MESSAGES/<crate>.po. No translation context: one entry per English text,
    // shared with the other apps.
    let i18n = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../i18n");
    println!("cargo::rerun-if-changed={}", i18n.display());
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("translations");
    let _ = std::fs::remove_dir_all(&out);
    for entry in std::fs::read_dir(&i18n).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "po") {
            let lang = path.file_stem().unwrap().to_string_lossy().into_owned();
            let dir = out.join(&lang).join("LC_MESSAGES");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::copy(&path, dir.join(format!("{}.po", env!("CARGO_PKG_NAME")))).unwrap();
        }
    }
    let mut config = slint_build::CompilerConfiguration::new()
        .with_style("fluent-dark".into())
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    if out.exists() {
        config = config.with_bundled_translations(&out);
    }
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI compilation failed");
}

/// Windows: the app icon (Explorer, taskbar pinning, Start menu shortcut, "Apps" list) and the
/// version details are resources inside the .exe. Compiled here with a resource compiler and
/// handed to the linker as a .res file (link.exe and lld-link both take one), so no build
/// dependency is needed: `RC` if set, else llvm-rc (cross builds from Linux: CI's `llvm`
/// package), else rc.exe (a Windows host with the Windows SDK in PATH). A Windows build without
/// any of them fails instead of shipping an exe without its icon.
fn windows_resources() {
    println!("cargo::rerun-if-env-changed=RC");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let ico =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../packaging/windows/alwywatch.ico");
    println!("cargo::rerun-if-changed={}", ico.display());
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let version = env!("CARGO_PKG_VERSION");
    // "1.2.3-beta" -> "1,2,3"
    let numeric = version
        .split(['.', '-', '+'])
        .take(3)
        .map(|part| part.parse::<u16>().unwrap_or(0).to_string())
        .collect::<Vec<_>>()
        .join(",");
    // Icon 1: the first group, the one Explorer and shortcuts show. 040904b0: US English,
    // Unicode (the block every tool reads).
    let rc = format!(
        r#"1 ICON "{ico}"
1 VERSIONINFO
FILEVERSION {numeric},0
PRODUCTVERSION {numeric},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "Alwy"
      VALUE "FileDescription", "AlwyWatch"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "alwywatch"
      VALUE "LegalCopyright", "AGPL-3.0-or-later"
      VALUE "OriginalFilename", "alwywatch.exe"
      VALUE "ProductName", "AlwyWatch"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 0x04b0
  END
END
"#,
        // rc strings take backslashes as escapes; forward slashes work on every host.
        ico = ico.display().to_string().replace('\\', "/"),
    );
    let rc_path = out.join("alwywatch.rc");
    let res_path = out.join("alwywatch.res");
    std::fs::write(&rc_path, rc).unwrap();
    let compilers: Vec<String> = match std::env::var("RC") {
        Ok(rc) => vec![rc],
        Err(_) => vec!["llvm-rc".into(), "rc.exe".into()],
    };
    let compiled = compilers.iter().any(|compiler| {
        // MSVC rc flags, which llvm-rc takes too (it ignores /nologo). Relative names: on Linux an
        // absolute path (/home/...) would read as a flag.
        std::process::Command::new(compiler)
            .current_dir(&out)
            .args(["/nologo", "/fo", "alwywatch.res", "alwywatch.rc"])
            .status()
            .is_ok_and(|status| status.success())
    });
    assert!(
        compiled,
        "no resource compiler for the Windows icon: install llvm (llvm-rc) or set RC (tried {compilers:?})"
    );
    println!("cargo::rustc-link-arg-bins={}", res_path.display());
}
