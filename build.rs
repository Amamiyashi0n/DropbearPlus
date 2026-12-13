use std::env;
use std::fs;
use std::path::PathBuf;

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn build_version() {
    println!("cargo:rerun-if-env-changed=DROPBEAR_GIT_REVISION");
    let revision = env::var("DROPBEAR_GIT_REVISION").unwrap_or_else(|_| {
        // Direct Cargo builds also follow detached HEADs and linked worktrees.
        for name in ["HEAD", "index", "packed-refs"] {
            if let Some(path) = git(&["rev-parse", "--git-path", name]) {
                if std::path::Path::new(&path).exists() {
                    println!("cargo:rerun-if-changed={path}");
                }
            }
        }
        if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
            if let Some(path) = git(&["rev-parse", "--git-path", &branch]) {
                println!("cargo:rerun-if-changed={path}");
            }
        }
        for path in ["src", "skills", "Cargo.toml", "Cargo.lock"] {
            println!("cargo:rerun-if-changed={path}");
        }
        let Some(mut sha) = git(&["rev-parse", "--verify", "HEAD"]) else {
            return "unknown".into();
        };
        if git(&["status", "--porcelain"]).is_some_and(|s| !s.is_empty()) {
            sha.push_str(".dirty");
        }
        sha
    });
    if env::var("PROFILE").as_deref() == Ok("release") {
        assert!(revision != "unknown" && !revision.ends_with(".dirty"),
            "Commit your changes before building a release with scripts/build-cross.sh");
    }
    let sha = revision.strip_suffix(".dirty").unwrap_or(&revision);
    let metadata = if sha == "unknown" {
        "unknown".to_owned()
    } else {
        assert!(matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit()),
                "DROPBEAR_GIT_REVISION must contain a full Git commit hash");
        format!("{}{}", &sha[..8], if revision == sha { "" } else { ".dirty" })
    };
    println!("cargo:rustc-env=DROPBEAR_GIT_COMMIT={sha}");
    println!("cargo:rustc-env=DROPBEAR_BUILD_META={metadata}");
}

fn main() {
    build_version();
    println!("cargo:rustc-check-cfg=cfg(has_embedded_wsl_bridge)");
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let out_bin = out_dir.join("wsl-bridge-embedded.bin");

    let m_str = manifest_dir.to_string_lossy();
    if m_str.starts_with("/mnt/") && out_dir.starts_with(&manifest_dir) {
        println!(
            "cargo:warning=Detected NTFS repo-local ./target build under WSL; use './scripts/build-cross.sh --test-only' or export CARGO_TARGET_DIR=~/.cache/dropbear-win/target to keep a single build cache."
        );
    }

    println!("cargo:rerun-if-env-changed=DROPBEAR_WSL_BRIDGE");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        if let Some(path) = env::var_os("DROPBEAR_WSL_BRIDGE") {
            let bridge = PathBuf::from(path);
            println!("cargo:rerun-if-changed={}", bridge.display());
            fs::copy(&bridge, &out_bin).expect("failed to embed DROPBEAR_WSL_BRIDGE");
            println!("cargo:rustc-cfg=has_embedded_wsl_bridge");
            return;
        }
    }
    fs::write(&out_bin, &[]).expect("failed to write empty wsl-bridge placeholder");
}
