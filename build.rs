use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/PlumeVR.ico");
    println!("cargo:rerun-if-changed=assets/plume.rc");
    println!("cargo:rerun-if-env-changed=PLUMEVR_MANIFEST_SHA256");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("plume.res");
    let rc = env::var_os("RC").unwrap_or_else(|| "rc.exe".into());
    let output = Command::new(rc)
        .args(["/nologo", "/fo"])
        .arg(&out)
        .arg("assets/plume.rc")
        .status();
    match output {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg-bin=PlumeVR={}", out.display());
            if env::var_os("CARGO_FEATURE_PREVIEW").is_some() {
                println!("cargo:rustc-link-arg-bin=plume={}", out.display());
            }
        }
        _ if env::var_os("PLUMEVR_MANIFEST_SHA256").is_some() => {
            panic!("A release package needs Windows SDK rc.exe on PATH")
        }
        _ => println!(
            "cargo:warning=Windows resource compiler unavailable. Using the default app icon."
        ),
    }
}
