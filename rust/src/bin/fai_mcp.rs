fn main() -> std::io::Result<()> {
    fai::interface::mcp::serve(std::io::stdin().lock(), std::io::stdout().lock())
}
