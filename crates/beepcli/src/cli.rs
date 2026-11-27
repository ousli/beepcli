use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "beepcli", version, about = "Terminal client for Beeper Desktop")]
pub struct Cli {
    /// Beeper Desktop API URL [default: http://localhost:23373]
    #[arg(long, global = true, env = "BEEPCLI_BASE_URL", value_name = "URL")]
    pub base_url: Option<String>,

    /// Print machine-readable JSON
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Manage the Beeper Desktop API access token
    #[command(subcommand)]
    Auth(AuthCommand),

    /// Check that Beeper Desktop, the token and the accounts are ready
    Doctor,
}

#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// Store an access token in the system keychain
    ///
    /// Create the token in Beeper Desktop: Settings → Developers → Approved connections → "+".
    Set {
        /// Read the token from standard input instead of prompting
        #[arg(long)]
        stdin: bool,

        /// Store the token without checking it against Beeper Desktop
        #[arg(long)]
        no_verify: bool,
    },

    /// Show where the token comes from and whether Beeper Desktop accepts it
    Status,

    /// Remove the stored token from the system keychain
    Clear,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
