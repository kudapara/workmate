//! The computer-use MCP server on its own, on stdio. The app serves the same thing as
//! `workmate computer`; this exists so the server can be tested without building the app.

fn main() -> std::process::ExitCode {
    // `workmate-computer timings [file]`: where the time of each step went (see README).
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("timings") {
        return match workmate_computer::timings(args.get(1).map(std::path::Path::new)) {
            Ok(table) => {
                println!("{table}");
                std::process::ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("workmate-computer: {e}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    match workmate_computer::serve(
        std::io::BufReader::new(std::io::stdin()),
        std::io::stdout().lock(),
    ) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("workmate-computer: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}
