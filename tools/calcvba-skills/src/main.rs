fn main() {
    let code = calcvba_skills::cli::main(std::env::args().skip(1).collect());
    std::process::exit(code);
}
