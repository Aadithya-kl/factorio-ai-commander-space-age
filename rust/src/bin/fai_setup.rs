//! `fai-setup`：等价于 `fai setup ...`。
fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(fai::core::cli::setup_main(&argv));
}
