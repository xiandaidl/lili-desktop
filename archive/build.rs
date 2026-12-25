fn main() {
    // Use the OS SQLite DLL through its SDK import library on MSVC.
    // libsqlite3-sys requests sqlite3.lib. The DLL name is encoded in the library.
    if std::env::var("TARGET").unwrap().ends_with("windows-msvc") {
        println!("cargo:rerun-if-env-changed=LIB");
        let paths = std::env::var_os("LIB").expect("MSVC/Windows SDK LIB");
        let lib = std::env::split_paths(&paths)
            .map(|p| p.join("winsqlite3.lib"))
            .find(|p| p.is_file())
            .expect("Windows SDK winsqlite3.lib");
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        std::fs::copy(lib, out.join("sqlite3.lib")).unwrap();
        println!("cargo:rustc-link-search=native={}", out.display());
    }
}
