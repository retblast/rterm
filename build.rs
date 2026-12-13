fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=src/core/vt.c");
    let vt = pkg_config::Config::new()
        .cargo_metadata(false)
        .probe("libghostty-vt")?;
    cc::Build::new()
        .includes(vt.include_paths)
        .opt_level(1)
        .file("src/core/vt.c")
        .try_compile("rterm_vt")?;
    // Place the shared library after the adapter archive for --as-needed.
    for path in vt.link_paths {
        println!("cargo:rustc-link-search=native={}", path.display());
    }
    for library in vt.libs {
        println!("cargo:rustc-link-lib={library}");
    }
    Ok(())
}
