//! The computer-use MCP server on its own, on stdio. The app serves the same thing as
//! `workmate computer`; this exists so the server can be tested without building the app.

fn main() -> std::process::ExitCode {
    match workmate_computer::serve(std::io::BufReader::new(std::io::stdin()), std::io::stdout().lock()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("workmate-computer: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}
