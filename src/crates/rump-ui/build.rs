use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let target = env::var("TARGET").expect("TARGET is set by cargo");
    let windres = env::var("WINDRES").unwrap_or_else(|_| {
        if target.contains("pc-windows-gnu") {
            let arch = target.split('-').next().unwrap_or("x86_64");
            format!("{arch}-w64-mingw32-windres")
        } else {
            format!("{target}-windres")
        }
    });
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo"));
    let version = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION is set by cargo");
    let version_parts: Vec<&str> = version.split(['.', '-']).collect();
    let mut numeric = [0u16; 4];
    for (slot, part) in numeric.iter_mut().zip(version_parts.iter().take(4)) {
        *slot = part.parse::<u16>().unwrap_or(0);
    }
    let version_comma = format!(
        "{},{},{},{}",
        numeric[0], numeric[1], numeric[2], numeric[3]
    );

    let rc_path = out_dir.join("rump-resources.rc");
    let rc = format!(
        r#"IDI_ICON1 ICON DISCARDABLE "icon.ico"
1 VERSIONINFO
FILEVERSION {version_comma}
PRODUCTVERSION {version_comma}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "Rump audio player"
      VALUE "FileVersion", "{version}"
      VALUE "OriginalFilename", "rump-ui.exe"
      VALUE "ProductName", "Rump"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
"#
    );
    std::fs::write(&rc_path, rc).expect("failed to write resource script");

    let obj = out_dir.join("rump-resources.o");
    let status = Command::new(&windres)
        .arg("--input")
        .arg(&rc_path)
        .arg("--output")
        .arg(&obj)
        .arg("--include-dir")
        .arg(manifest_dir.join("assets"))
        .status()
        .unwrap_or_else(|err| panic!("failed to run {windres}: {err}"));
    assert!(status.success(), "{windres} failed with status {status}");
    println!("cargo:rustc-link-arg-bins={}", obj.display());
}
