#[path = "src/brand.rs"]
mod brand;

fn icon_file() -> Vec<u8> {
    let sizes = [16usize, 24, 32, 48, 64, 96, 128, 256];
    let mut ico = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut frames = Vec::new();
    for size in sizes {
        let start = frames.len();
        let image = brand::rgba(size);
        let stride = size * 4;
        // BITMAPINFOHEADER. The height includes both the BGRA and AND planes.
        for n in [40, size, 2 * size, 0x00200001, 0, stride * size, 0, 0, 0, 0] {
            frames.extend((n as u32).to_le_bytes());
        }
        for row in image.chunks_exact(stride).rev() {
            for &[r, g, b, a] in row.as_chunks::<4>().0 {
                frames.extend([b, g, r, a]);
            }
        }
        frames.resize(frames.len() + size.div_ceil(32) * 4 * size, 0);
        ico.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        ico.extend(((frames.len() - start) as u32).to_le_bytes());
        ico.extend(((6 + 16 * sizes.len() + start) as u32).to_le_bytes());
    }
    ico.extend(frames);
    ico
}

fn windows_metadata() {
    use std::{env, fs, path::PathBuf, process::Command};
    println!("cargo:rerun-if-changed=src/brand.rs");
    let dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let sdk = cc::windows_registry::find_tool(&env::var("TARGET").unwrap(), "cl.exe");
    let rc = sdk.as_ref().and_then(|tool| {
        let (_, paths) = tool
            .get_envs()
            .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))?;
        env::split_paths(paths)
            .filter(|p| p.is_absolute())
            .map(|p| p.join("rc.exe"))
            .find(|p| p.is_file())
    });
    let Some(rc) = rc else {
        println!("cargo:warning=rc.exe not found in the SDK. No Explorer icon.");
        return;
    };
    fs::write(dir.join("orbit.ico"), icon_file()).unwrap();
    let version = env!("CARGO_PKG_VERSION");
    let tuple = version.replace('.', ",");
    let text = format!(
        r#"1 ICON "orbit.ico"
1 VERSIONINFO
FILEVERSION {tuple},0
PRODUCTVERSION {tuple},0
FILEOS 0x40004
FILETYPE 1
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "040904b0"
  BEGIN
   VALUE "FileDescription", "OrbitDesk - Desktop, SteamVR and Quest Cast\0"
   VALUE "FileVersion", "{version}\0"
   VALUE "InternalName", "OrbitDesk\0"
   VALUE "OriginalFilename", "OrbitDesk.exe\0"
   VALUE "ProductName", "OrbitDesk\0"
   VALUE "ProductVersion", "{version}\0"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x409, 1200
 END
END
"#
    );
    fs::write(dir.join("orbit.rc"), text).unwrap();
    let compiled = Command::new(rc)
        .current_dir(&dir)
        .args(["/nologo", "/fo", "orbit.res", "orbit.rc"])
        .status()
        .expect("Windows SDK resource compiler");
    assert!(compiled.success(), "OrbitDesk Windows resources");
    println!(
        "cargo:rustc-link-arg-bins={}",
        dir.join("orbit.res").display()
    );
}

fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        windows_metadata();
    }
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        println!("cargo:rerun-if-changed=src/pcvr/d3d11.cpp");
        println!("cargo:rerun-if-changed=sdk/nvEncodeAPI.h");
        cc::Build::new()
            .cpp(true)
            .std("c++17")
            .include("sdk")
            .flag_if_supported("/EHsc")
            .flag_if_supported("/utf-8")
            .file("src/pcvr/d3d11.cpp")
            .compile("orbit_dxgi");
        println!("cargo:rustc-link-lib=d3d11");
        println!("cargo:rustc-link-lib=dxgi");
    }
}
