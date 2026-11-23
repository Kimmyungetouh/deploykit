mod cli;
mod compose;
mod config;
mod deploy;
mod detect;
mod init;
mod process;
mod state;
#[cfg(test)]
mod tests;

fn main() -> std::process::ExitCode {
    match cli::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("deploykit : {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}
