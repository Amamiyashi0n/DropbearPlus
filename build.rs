use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn build_version() {
    println!("cargo:rerun-if-env-changed=DROPBEAR_PLUS_GIT_REVISION");
    println!("cargo:rerun-if-env-changed=DROPBEAR_GIT_REVISION");
    println!("cargo:rerun-if-env-changed=DROPBEAR_ALLOW_DIRTY");
    let revision = env::var("DROPBEAR_PLUS_GIT_REVISION")
        .or_else(|_| env::var("DROPBEAR_GIT_REVISION"))
        .unwrap_or_else(|_| {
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
    let allow_dirty = env::var("DROPBEAR_ALLOW_DIRTY")
        .map(|v| matches!(v.as_str(), "1" | "true" | "TRUE" | "yes"))
        .unwrap_or(false);
    if env::var("PROFILE").as_deref() == Ok("release") && !allow_dirty {
        assert!(
            revision != "unknown" && !revision.ends_with(".dirty"),
            "Commit your changes before building a release (or pass --allow-dirty / DROPBEAR_ALLOW_DIRTY=1 for local dev builds)"
        );
    }
    let sha = revision.strip_suffix(".dirty").unwrap_or(&revision);
    let metadata = if sha == "unknown" {
        "unknown".to_owned()
    } else {
        assert!(
            matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "DROPBEAR_PLUS_GIT_REVISION must contain a full Git commit hash"
        );
        format!("{}{}", &sha[..8], if revision == sha { "" } else { ".dirty" })
    };
    println!("cargo:rustc-env=DROPBEAR_GIT_COMMIT={sha}");
    println!("cargo:rustc-env=DROPBEAR_BUILD_META={metadata}");
}

fn embed_copyparty_web(manifest_dir: &PathBuf, out_dir: &PathBuf) {
    use flate2::read::GzDecoder;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::{Read, Write};

    let web_dir = manifest_dir.join("src").join("copyparty").join("web");
    let dst_dir = out_dir.join("copyparty_web");
    let _ = fs::remove_dir_all(&dst_dir);
    fs::create_dir_all(&dst_dir).expect("failed to create copyparty_web out dir");
    println!("cargo:rerun-if-changed={}", web_dir.display());

    // Text/static assets served via /.cpr/w/... (stored gzipped in the binary).
    let static_assets: &[(&str, &str, &str)] = &[
        ("ui.css", "ui.css", "text/css; charset=utf-8"),
        ("browser.css", "browser.css", "text/css; charset=utf-8"),
        ("browser.js", "browser.js", "application/javascript; charset=utf-8"),
        ("baguettebox.js", "baguettebox.js", "application/javascript; charset=utf-8"),
        ("up2k.js", "up2k.js", "application/javascript; charset=utf-8"),
        ("util.js", "util.js", "application/javascript; charset=utf-8"),
        ("w.hash.js", "w.hash.js", "application/javascript; charset=utf-8"),
        ("splash.css", "splash.css", "text/css; charset=utf-8"),
        ("splash.js", "splash.js", "application/javascript; charset=utf-8"),
        ("shares.css", "shares.css", "text/css; charset=utf-8"),
        ("shares.js", "shares.js", "application/javascript; charset=utf-8"),
        ("rups.css", "rups.css", "text/css; charset=utf-8"),
        ("rups.js", "rups.js", "application/javascript; charset=utf-8"),
        ("svcs.js", "svcs.js", "application/javascript; charset=utf-8"),
        ("md.css", "md.css", "text/css; charset=utf-8"),
        ("md.js", "md.js", "application/javascript; charset=utf-8"),
        ("md2.css", "md2.css", "text/css; charset=utf-8"),
        ("md2.js", "md2.js", "application/javascript; charset=utf-8"),
        ("deps/marked.js", "deps/marked.js", "application/javascript; charset=utf-8"),
        ("tl/chi.js", "tl/chi.js", "application/javascript; charset=utf-8"),
        ("a/webdav-cfg.txt", "a/webdav-cfg.txt", "text/plain; charset=utf-8"),
    ];

    // Pre-compressed or binary assets served as-is.
    let precompressed_assets: &[(&str, &str, &str, bool)] = &[
        ("deps/busy.mp3", "deps/busy.mp3.gz", "audio/mpeg", true),
        ("deps/sha512.ac.js", "deps/sha512.ac.js.gz", "application/javascript; charset=utf-8", true),
        ("copyparty.gif", "copyparty.gif", "image/gif", false),
        ("iiam.gif", "iiam.gif", "image/gif", false),
    ];

    let mut manifest = String::from("// Auto-generated by build.rs; do not edit.\n");
    manifest.push_str("pub struct EmbeddedAsset {\n");
    manifest.push_str("    pub route: &'static str,\n");
    manifest.push_str("    pub mime: &'static str,\n");
    manifest.push_str("    pub gzipped: bool,\n");
    manifest.push_str("    pub bytes: &'static [u8],\n");
    manifest.push_str("}\n\npub static EMBEDDED_ASSETS: &[EmbeddedAsset] = &[\n");

    let mut idx = 0usize;
    for &(route, rel, mime) in static_assets {
        let src = web_dir.join(rel);
        println!("cargo:rerun-if-changed={}", src.display());
        let raw = fs::read(&src).unwrap_or_else(|e| panic!("failed to read {}: {}", src.display(), e));
        let mut enc = GzEncoder::new(Vec::new(), Compression::best());
        enc.write_all(&raw).expect("gzip compress failed");
        let gz = enc.finish().expect("gzip finish failed");
        let out_name = format!("asset_{idx}.bin");
        idx += 1;
        fs::write(dst_dir.join(&out_name), &gz).expect("failed to write gzip asset");
        manifest.push_str(&format!(
            "    EmbeddedAsset {{ route: {route:?}, mime: {mime:?}, gzipped: true, bytes: include_bytes!(concat!(env!(\"OUT_DIR\"), \"/copyparty_web/{out_name}\")) }},\n"
        ));
    }

    // Build combined sha512.hw.js worker (crypto.subtle + asmCrypto SHA-512 fallback over plain HTTP).
    let ac_gz = fs::read(web_dir.join("deps/sha512.ac.js.gz")).expect("failed to read sha512.ac.js.gz");
    let mut ac_raw = String::new();
    GzDecoder::new(&ac_gz[..])
        .read_to_string(&mut ac_raw)
        .expect("failed to decode sha512.ac.js.gz");
    let worker_src = fs::read_to_string(web_dir.join("w.hash.js")).expect("failed to read w.hash.js");
    let combined = format!(
        "{ac_raw}\nvar hashwasm = {{ sha512: function(u8) {{ var b = asmCrypto.Sha512.bytes(u8); var h = ''; for (var i = 0; i < b.length; i++) h += ('0' + b[i].toString(16)).slice(-2); return Promise.resolve(h); }} }};\n{worker_src}\n"
    );
    let mut enc = GzEncoder::new(Vec::new(), Compression::best());
    enc.write_all(combined.as_bytes()).expect("gzip compress sha512.hw.js failed");
    let hw_gz = enc.finish().expect("gzip finish sha512.hw.js failed");
    let hw_name = format!("asset_{idx}.bin");
    idx += 1;
    fs::write(dst_dir.join(&hw_name), &hw_gz).expect("failed to write sha512.hw.js asset");
    manifest.push_str(&format!(
        "    EmbeddedAsset {{ route: \"deps/sha512.hw.js\", mime: \"application/javascript; charset=utf-8\", gzipped: true, bytes: include_bytes!(concat!(env!(\"OUT_DIR\"), \"/copyparty_web/{hw_name}\")) }},\n"
    ));

    for &(route, rel, mime, gzipped) in precompressed_assets {
        let src = web_dir.join(rel);
        println!("cargo:rerun-if-changed={}", src.display());
        let data = fs::read(&src).unwrap_or_else(|e| panic!("failed to read {}: {}", src.display(), e));
        let out_name = format!("asset_{idx}.bin");
        idx += 1;
        fs::write(dst_dir.join(&out_name), &data).expect("failed to write precompressed asset");
        manifest.push_str(&format!(
            "    EmbeddedAsset {{ route: {route:?}, mime: {mime:?}, gzipped: {gzipped}, bytes: include_bytes!(concat!(env!(\"OUT_DIR\"), \"/copyparty_web/{out_name}\")) }},\n"
        ));
    }

    manifest.push_str("];\n");
    fs::write(dst_dir.join("manifest.rs"), manifest).expect("failed to write copyparty_web manifest");
}

fn main() {
    build_version();
    println!("cargo:rustc-check-cfg=cfg(has_embedded_wsl_bridge)");
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let out_bin = out_dir.join("wsl-bridge-embedded.bin");

    embed_copyparty_web(&manifest_dir, &out_dir);

    let m_str = manifest_dir.to_string_lossy();
    if m_str.starts_with("/mnt/") && out_dir.starts_with(&manifest_dir) {
        println!(
            "cargo:warning=Detected NTFS repo-local ./target build under WSL; use './scripts/build.sh --test-only' or export CARGO_TARGET_DIR=~/.cache/dropbear-plus/target to keep a single build cache."
        );
    }

    println!("cargo:rerun-if-env-changed=DROPBEAR_PLUS_WSL_BRIDGE");
    println!("cargo:rerun-if-env-changed=DROPBEAR_WSL_BRIDGE");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let maybe_path = env::var_os("DROPBEAR_PLUS_WSL_BRIDGE")
            .filter(|v| !v.is_empty())
            .or_else(|| env::var_os("DROPBEAR_WSL_BRIDGE").filter(|v| !v.is_empty()));
        if let Some(path) = maybe_path {
            let bridge = PathBuf::from(path);
            assert!(
                bridge.is_file(),
                "DROPBEAR_PLUS_WSL_BRIDGE points to missing file: {}",
                bridge.display()
            );
            println!("cargo:rerun-if-changed={}", bridge.display());
            fs::copy(&bridge, &out_bin).expect("failed to embed wsl-bridge");
            println!("cargo:rustc-cfg=has_embedded_wsl_bridge");
            return;
        }
    }
    fs::write(&out_bin, &[]).expect("failed to write empty wsl-bridge placeholder");
}
