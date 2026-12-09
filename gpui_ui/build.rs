fn main() {
    println!("cargo:rerun-if-changed=assets/app-icon/app.ico");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_resource::compile("assets/app-icon/app.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}
