fn main() {
    println!("cargo:rerun-if-changed=assets/brand/eskaisrun.rc");
    println!("cargo:rerun-if-changed=assets/brand/eskais-app-icon.ico");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_owned());
    let defines = [
        format!("ESKAISRUN_VERSION=\"{version}\""),
        format!("ESKAISRUN_VERSION_NUMERIC={}", numeric_version(&version)),
    ];

    let _ = embed_resource::compile("assets/brand/eskaisrun.rc", defines);
}

/// Windows version resources use four fixed-point numbers, so `0.2.0` becomes
/// `0,2,0,0` and any pre-release suffix is dropped.
fn numeric_version(version: &str) -> String {
    let mut parts = [0_u16; 4];
    for (index, part) in version.split('.').take(parts.len()).enumerate() {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        parts[index] = digits.parse().unwrap_or(0);
    }
    format!("{},{},{},{}", parts[0], parts[1], parts[2], parts[3])
}
