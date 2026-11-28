//! `pob2` — Path of Building 2 engine CLI, server and UI launcher (CAP-11). See `pob2 --help`.

// @spec CAP-11#6
fn main() {
    let started = std::time::Instant::now();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(pob2_cli::cli::run(&argv, started));
}
