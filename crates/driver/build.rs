fn main() {
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        println!("cargo:rerun-if-changed=src/openvr.cpp");
        println!("cargo:rerun-if-changed=sdk/openvr_driver.h");
        cc::Build::new()
            .cpp(true)
            .std("c++17")
            .include("sdk")
            .flag_if_supported("/EHsc")
            .flag_if_supported("/utf-8")
            .file("src/openvr.cpp")
            .compile("orbit_openvr");
    }
}
