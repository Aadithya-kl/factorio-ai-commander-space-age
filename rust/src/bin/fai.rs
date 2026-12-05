//! `fai`：setup / doctor / pack-mod / agent。
fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(fai::core::cli::main_with(&argv));
}
