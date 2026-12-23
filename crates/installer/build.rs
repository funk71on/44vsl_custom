use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let release_dir = manifest_dir.join("..\\..\\target\\release");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());

    for name in ["44vsl_daemon.exe", "44vsl_ui.exe", "44vsl_asio.dll"] {
        let src = release_dir.join(name);
        println!("cargo:rerun-if-changed={}", src.display());
        let dst = out_dir.join(name);
        if src.exists() {
            std::fs::copy(&src, &dst).expect("copy release artifact for embedding");
        } else {
            std::fs::write(&dst, b"").expect("write placeholder artifact");
        }
    }
}
