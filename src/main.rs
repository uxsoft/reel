use std::process::ExitCode;

fn main() -> ExitCode {
    match reel::cli::run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("reel: error: {error:#}");
            ExitCode::FAILURE
        }
    }
}
