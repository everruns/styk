//! Embed the built Worker and the D1 migrations in the `styk` binary.
//!
//! The Worker comes from `worker-build --release` (`just build`), or from the
//! directory in `STYK_WORKER_BUILD`. A binary built before the Worker still
//! compiles, so `cargo clippy --workspace` works on a fresh clone, but
//! `styk cloudflare up` then refuses to deploy.

use std::{env, fs, path::PathBuf};

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let server = manifest.join("../styk-server");
    let build = env::var("STYK_WORKER_BUILD")
        .map(PathBuf::from)
        .unwrap_or_else(|_| server.join("build"));
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    println!("cargo::rerun-if-env-changed=STYK_WORKER_BUILD");
    println!("cargo::rustc-check-cfg=cfg(styk_worker)");

    let js = build.join("index.js");
    let wasm = build.join("index_bg.wasm");
    println!("cargo::rerun-if-changed={}", js.display());
    println!("cargo::rerun-if-changed={}", wasm.display());
    if js.is_file() && wasm.is_file() {
        fs::copy(&js, out.join("index.js")).unwrap();
        fs::copy(&wasm, out.join("index_bg.wasm")).unwrap();
        println!("cargo::rustc-cfg=styk_worker");
    } else {
        fs::write(out.join("index.js"), b"").unwrap();
        fs::write(out.join("index_bg.wasm"), b"").unwrap();
    }

    let dir = server.join("migrations");
    println!("cargo::rerun-if-changed={}", dir.display());
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".sql"))
        .collect();
    names.sort();
    let mut code = String::from("pub const MIGRATIONS: &[(&str, &str)] = &[\n");
    for n in &names {
        let path = dir.join(n);
        code.push_str(&format!(
            "    ({n:?}, include_str!({:?})),\n",
            path.display().to_string()
        ));
    }
    code.push_str("];\n");
    fs::write(out.join("migrations.rs"), code).unwrap();
}
