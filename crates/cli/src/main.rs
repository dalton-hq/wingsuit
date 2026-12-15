//! `wingsuit`: the core process and command line. Everything lives in the library so the
//! command tree can be tested; this only sets up logging and the async runtime.

use std::process::ExitCode;

use clap::Parser;
use tracing_subscriber::EnvFilter;
use wingsuit::Cli;

fn main() -> ExitCode {
    // `WINGSUIT_LOG` takes the usual filter syntax; logs go to stderr, never stdout.
    let filter = EnvFilter::try_from_env("WINGSUIT_LOG").unwrap_or_else(|_| EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("wingsuit: {e}");
            return ExitCode::FAILURE;
        }
    };
    match rt.block_on(wingsuit::run(cli)) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("wingsuit: {e:#}");
            // 3 when another core already serves the socket (the app stops launching), else 1.
            ExitCode::from(wingsuit::failure_status(&e))
        }
    }
}
