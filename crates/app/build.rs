use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/brand.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }

    let version = env!("CARGO_PKG_VERSION");
    let [major, minor, patch] = [
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH"),
    ]
    .map(|part| {
        part.parse::<u16>()
            .expect("Windows version part exceeds 65535")
    });
    let resource = format!(
        r#"1 ICON "brand.ico"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004
FILETYPE 1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "FileDescription", "Sync2Steam"
            VALUE "FileVersion", "{version}"
            VALUE "OriginalFilename", "sync2steam.exe"
            VALUE "ProductName", "Sync2Steam"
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
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::copy("assets/brand.ico", out_dir.join("brand.ico")).expect("copy Windows app icon");
    fs::write(out_dir.join("version.rc"), resource).expect("write Windows version resource");
    let compiler =
        resource_compiler().expect("install Windows SDK x64 tools or add rc.exe to PATH");
    let status = Command::new(compiler)
        .current_dir(&out_dir)
        .args(["/nologo", "/fo", "version.res", "version.rc"])
        .status()
        .expect("run Windows SDK resource compiler");
    assert!(status.success(), "rc.exe failed with {status}");
    println!(
        "cargo:rustc-link-arg-bin=sync2steam={}",
        out_dir.join("version.res").display()
    );
}

fn resource_compiler() -> Option<PathBuf> {
    for name in ["PATH", "WindowsSdkDir", "ProgramFiles(x86)"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    if let Some(path) = env::var_os("PATH").and_then(|path| {
        env::split_paths(&path)
            .map(|dir| dir.join("rc.exe"))
            .find(|p| p.is_file())
    }) {
        return Some(path);
    }
    // A normal PowerShell session does not have the developer prompt's SDK tools on PATH.
    let sdk = env::var_os("WindowsSdkDir")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("ProgramFiles(x86)").map(|dir| Path::new(&dir).join("Windows Kits/10"))
        })?;
    fs::read_dir(sdk.join("bin"))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let version: Vec<u32> = name
                .to_str()?
                .split('.')
                .map(str::parse)
                .collect::<Result<_, _>>()
                .ok()?;
            let compiler = entry.path().join("x64/rc.exe");
            compiler.is_file().then_some((version, compiler))
        })
        .max()
        .map(|(_, compiler)| compiler)
}
