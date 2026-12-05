fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(fai::interface::agent::main_with(&argv));
}
