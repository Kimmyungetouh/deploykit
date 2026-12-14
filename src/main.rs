mod ai;
mod cli;
mod compose;
mod config;
mod deploy;
mod detect;
mod diagnose;
mod init;
mod lang;
mod process;
mod state;
#[cfg(test)]
mod tests;
mod update;

fn main() -> std::process::ExitCode {
    match cli::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{}", lang::msg!("depkit: {e:#}", "depkit : {e:#}"));
            std::process::ExitCode::FAILURE
        }
    }
}
