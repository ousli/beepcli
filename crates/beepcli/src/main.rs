mod cli;
mod commands;
mod config;
mod context;
mod token;

use clap::Parser;

use crate::cli::{AuthCommand, Cli, Command};

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    match run(cli).await {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            eprintln!("error: {err:#}");
            std::process::exit(1);
        }
    }
}

/// Runs the command and returns the process exit code.
async fn run(cli: Cli) -> anyhow::Result<i32> {
    let ctx = context::Context::load(cli.base_url.as_deref(), cli.json)?;
    match cli.command {
        Command::Auth(AuthCommand::Set { stdin, no_verify }) => commands::auth::set(&ctx, stdin, no_verify).await,
        Command::Auth(AuthCommand::Status) => commands::auth::status(&ctx).await,
        Command::Auth(AuthCommand::Clear) => commands::auth::clear(&ctx),
        Command::Doctor => commands::doctor::run(&ctx).await,
    }
}
