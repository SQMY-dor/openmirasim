//! OpenMirasim CLI / scriptable `ctl` control plane / Ratatui `tui` client.

mod acp_bridge;
mod ctl;
mod tui;

use clap::{Parser, Subcommand};
use serde_json::json;
use std::process::ExitCode;

#[derive(Debug, Parser)]
#[command(
    name = "om-cli",
    version = om_core::crate_version(),
    about = "OpenMirasim control plane, terminal dashboard, and shared assistant ACP bridge"
)]
struct Cli {
    #[command(subcommand)]
    command: TopCommand,
}

#[derive(Debug, Subcommand)]
enum TopCommand {
    /// Scriptable pure-JSON control plane for `om-server`.
    Ctl(Box<ctl::CtlArgs>),
    /// Use a shared OpenMirasim assistant over ACP v1 stdio (OM_AGENT_SHARE_TOKEN).
    Acp(acp_bridge::AcpArgs),
    /// Interactive Ratatui multi-session dashboard with direct `/ws/pty` terminal attach.
    Tui(tui::TuiArgs),
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        TopCommand::Acp(args) => match acp_bridge::run(args).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("om-cli acp: {err}");
                ExitCode::FAILURE
            }
        },
        TopCommand::Ctl(args) => {
            let pretty = args.pretty;
            match ctl::run(*args).await {
                Ok(val) => {
                    let rendered = if pretty {
                        serde_json::to_string_pretty(&val)
                    } else {
                        serde_json::to_string(&val)
                    };
                    match rendered {
                        Ok(s) => {
                            println!("{s}");
                            ExitCode::SUCCESS
                        }
                        Err(e) => {
                            eprintln!("{}", json!({ "error": e.to_string() }));
                            ExitCode::FAILURE
                        }
                    }
                }
                Err(err) => {
                    let out = json!({
                        "error": err.message,
                        "status": err.status,
                        "detail": err.body,
                    });
                    eprintln!("{out}");
                    ExitCode::FAILURE
                }
            }
        }
        TopCommand::Tui(args) => match tui::run(args).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("om-cli tui error: {err}");
                ExitCode::FAILURE
            }
        },
    }
}
