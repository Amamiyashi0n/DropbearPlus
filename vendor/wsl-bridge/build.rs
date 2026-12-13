fn main() {
    println!("cargo:rerun-if-env-changed=DROPBEAR_BROKER_BIN");
    let image = std::env::var("DROPBEAR_BROKER_BIN")
        .unwrap_or_else(|_| format!("{}/src/broker-linux.bin", env!("CARGO_MANIFEST_DIR")));
    println!("cargo:rerun-if-changed={image}");
    println!("cargo:rustc-env=BROKER_IMAGE={image}");
}
