mod bundle;
mod bus;
mod cli;
mod doctor;

use std::process::ExitCode;

use clap::Parser;

#[tokio::main]
async fn main() -> ExitCode {
    match cli::Cli::parse().run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            ride_kernel::host::StderrRedirect::restore_global();
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
