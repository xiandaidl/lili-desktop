// Numeric Win32 resources, so the minimal MSVC toolchain needs no rc.exe.
fn resource(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    let ordinal = |n: u16| 0xffff | (u32::from(n) << 16);
    for field in [
        data.len() as u32, 32, ordinal(kind), ordinal(id), 0, 0, 0, 0,
    ] {
        out.extend_from_slice(&field.to_le_bytes());
    }
    out.extend_from_slice(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    if std::env::var("TARGET").unwrap().ends_with("windows-msvc") {
        let path =
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("manifest.res");
        let mut bytes = Vec::new();
        resource(&mut bytes, 0, 0, &[]);
        resource(&mut bytes, 24, 1, include_bytes!("app.manifest"));

        // RT_GROUP_ICON points to PNG-backed RT_ICONs. A zero dimension means 256.
        let sizes = [32u16, 48, 256];
        let mut group = vec![0, 0, 1, 0, sizes.len() as u8, 0];
        for (index, size) in sizes.into_iter().enumerate() {
            let file = format!("美术资源/小狸/灵动岛-v02/交付/PNG-{size}/idle.png");
            println!("cargo:rerun-if-changed={file}");
            let png = std::fs::read(&file).unwrap();
            let dim = u32::from(size).to_be_bytes();
            assert_eq!(&png[16..20], &dim, "{file}");
            assert_eq!(&png[20..24], &dim, "{file}");
            assert_eq!(&png[24..26], &[8, 6], "expected 8-bit RGBA in {file}");
            let id = index as u16 + 1;
            resource(&mut bytes, 3, id, &png);
            group.extend_from_slice(&[size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
            group.extend_from_slice(&(png.len() as u32).to_le_bytes());
            group.extend_from_slice(&id.to_le_bytes());
        }
        resource(&mut bytes, 14, 1, &group);
        std::fs::write(&path, bytes).unwrap();
        println!("cargo:rustc-link-arg=/MANIFEST:NO");
        println!("cargo:rustc-link-arg={}", path.display());
    }
}
