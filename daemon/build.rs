fn main() {
    println!("cargo:rerun-if-changed=csrc/pw_bridge.c");
    println!("cargo:rerun-if-changed=csrc/pw_bridge.h");

    let pw = pkg_config::Config::new()
        .atleast_version("0.3")
        .probe("libpipewire-0.3")
        .expect("libpipewire-0.3 development files are required to build spatialpods-daemon");

    let mut build = cc::Build::new();
    build.file("csrc/pw_bridge.c");
    build.flag_if_supported("-Wno-unused-parameter");
    for inc in &pw.include_paths {
        build.include(inc);
    }
    build.compile("sp_pw_bridge");

    for lib in &pw.libs {
        println!("cargo:rustc-link-lib={lib}");
    }
    for path in &pw.link_paths {
        println!("cargo:rustc-link-search=native={}", path.display());
    }
}
