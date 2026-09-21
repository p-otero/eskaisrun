fn main() {
    println!("cargo:rerun-if-changed=assets/brand/eskaisrun.rc");
    println!("cargo:rerun-if-changed=assets/brand/eskais-app-icon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let _ = embed_resource::compile("assets/brand/eskaisrun.rc", embed_resource::NONE);
}
