//! `wgt` — DeskKit 官方小工具開發者 CLI 工具（init / dev / pack / verify）。

#![forbid(unsafe_code)]

fn main() {
    println!("DeskKit Widget CLI (wgt) v{}", env!("CARGO_PKG_VERSION"));
    println!("Commands (planned): init | dev | pack | verify");
}
