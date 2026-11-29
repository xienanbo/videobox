fn main() {
    println!("cargo:rerun-if-changed=assets/VideoBox.ico");
    let _ = embed_resource::compile("videobox.rc", embed_resource::NONE);
}
