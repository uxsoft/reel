use std::process::ExitCode;

use anyhow::Result;
use clap::{Parser, Subcommand};

use crate::{
    doctor, list,
    mise::Mise,
    paths::Paths,
    platform,
    registry::{Registry, Source},
    setup,
    state::Store,
    sync,
};

#[derive(Parser)]
#[command(
    name = "reel",
    version,
    about = "Desktop integration for apps that mise installs from reel-registry"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Manage launchers, icons and app bundles
    Desktop {
        #[command(subcommand)]
        command: DesktopCommand,
    },
    /// Add reel-registry and the hooks to the global mise config
    Setup,
    /// Check that the setup is healthy
    Doctor,
    /// List what reel manages, and which tool each entry belongs to
    List,
}

#[derive(Subcommand)]
enum DesktopCommand {
    /// Bring the desktop integration in line with what mise has installed
    Sync,
}

pub fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    let paths = Paths::from_env()?;
    let store = Store::new(paths.state.clone());
    let ok = match cli.command {
        Command::Desktop {
            command: DesktopCommand::Sync,
        } => {
            let mise = Mise::find(&paths.home)?;
            let registry = Registry::new(Source::from_env(&paths.home)?, &paths.cache);
            let platform = platform::current(&paths);
            let report = sync::sync(&store, &registry, platform.as_ref(), || {
                mise.installed_for_sync()
            })?;
            report.print();
            report.errors.is_empty()
        }
        Command::Setup => {
            setup::run(&paths)?.print();
            true
        }
        Command::Doctor => {
            let registry = Registry::new(Source::from_env(&paths.home)?, &paths.cache);
            let platform = platform::current(&paths);
            doctor::run(&paths, &store, &registry, platform.as_ref())
        }
        Command::List => {
            print!("{}", list::render(&store.load()?));
            true
        }
    };
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
