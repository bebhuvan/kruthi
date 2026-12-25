//! Gives the Windows program its icon and its name.

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/windows/kruthi.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("../../packaging/windows/kruthi.ico")
            .set("ProductName", "Kruthi")
            .set("FileDescription", "Kruthi")
            .compile()
            .expect("the icon could not be added");
    }
}
