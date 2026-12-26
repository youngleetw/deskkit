//! 官方小工具共用的建置腳本：把 WASM 堆疊由連結器預設的 1 MiB 改成 256 KiB。
//!
//! Windows 上每張卡片的線性記憶體都是實際配置的，堆疊用不到的部分是純粹的浪費。堆疊放在記憶體最前面，
//! 不夠用時沙盒會中斷並隔離這張卡片，不會蓋掉資料。

fn main() {
    println!("cargo:rerun-if-changed=../stack_size.rs");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        println!("cargo:rustc-link-arg-cdylib=-zstack-size=262144");
    }
}
