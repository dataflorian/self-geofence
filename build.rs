use std::path::PathBuf;

fn main() {
    // the downloadable exe runs without a console (tray at sign-in, setup window); main() stays the entry point
    println!("cargo:rustc-link-arg-bin=self-geofence-setup=/SUBSYSTEM:WINDOWS");
    println!("cargo:rustc-link-arg-bin=self-geofence-setup=/ENTRY:mainCRTStartup");
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    // icon + version info: rc.exe from the newest Windows 10/11 SDK (present on GitHub's windows runners too)
    let kits = PathBuf::from(std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into())).join(r"Windows Kits\10\bin");
    let mut rcs: Vec<PathBuf> = std::fs::read_dir(&kits).into_iter().flatten().flatten().map(|e| e.path().join(r"x64\rc.exe")).filter(|p| p.exists()).collect();
    rcs.sort();
    let rc = rcs.pop().expect("rc.exe not found: install the Windows SDK");
    let res = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("app.res");
    let ok = std::process::Command::new(rc).args(["/nologo", "/fo"]).arg(&res).arg("assets/app.rc").status().is_ok_and(|s| s.success());
    assert!(ok, "rc.exe failed on assets/app.rc");
    println!("cargo:rustc-link-arg-bins={}", res.display());
}
