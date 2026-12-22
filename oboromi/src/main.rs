mod ui;

use std::fs::File;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use oboromi::cpu::cpu_manager::BackendError;
use oboromi::cpu::{exefs, nro, nup::Package};
use qtbridge::QApp;
use tracing_subscriber::EnvFilter;

use ui::library::LibraryBackend;
use ui::session::SessionBackend;
use ui::texture_demo::TextureDemoBackend;
use ui::tools::ToolsBackend;

#[derive(Parser)]
#[command(name = "oboromi", version, about = "Experimental Switch 2 emulator")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run a guest image in a standalone process (used by the GUI session runner).
    Guest {
        /// Title format (nro, nup, or exefs).
        #[arg(long, value_enum)]
        format: GuestFormat,
        /// Path to the NRO/NUP file or extracted ExeFS directory (omit for bundled NRO demo).
        #[arg(long)]
        path: Option<PathBuf>,
        /// Optional RomFS image path (for ExeFS runs).
        #[arg(long)]
        romfs: Option<PathBuf>,
        /// Execution timeout in seconds.
        #[arg(long, default_value_t = 60)]
        timeout: u32,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum GuestFormat {
    #[value(alias = "NRO")]
    Nro,
    #[value(alias = "NUP")]
    Nup,
    #[value(alias = "ExeFS")]
    Exefs,
}

fn init_tracing() {
    let default_filter = if cfg!(feature = "trace") {
        "oboromi=debug"
    } else {
        "oboromi=info"
    };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_filter));
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(filter)
        .try_init();
}

fn run_guest(
    format: GuestFormat,
    path: Option<PathBuf>,
    romfs: Option<PathBuf>,
    timeout_secs: u32,
) -> Result<(), BackendError> {
    let timeout = Duration::from_secs(u64::from(timeout_secs.max(1)));
    let print_line = |line: &str| {
        println!("{line}");
    };

    match format {
        GuestFormat::Nro => match path {
            None => nro::run_demo(Duration::from_secs(10), print_line),
            Some(path) => nro::run(File::open(path)?, Duration::from_secs(10), print_line),
        },
        GuestFormat::Nup => {
            let path = path.ok_or("missing --path for NUP guest")?;
            let package = Package::open(File::open(path)?)?;
            package.run(timeout, print_line)
        }
        GuestFormat::Exefs => {
            let dir = path.ok_or("missing --path for ExeFS guest")?;
            let romfs_file = match romfs {
                Some(p) => Some(File::open(p)?),
                None => None,
            };
            exefs::run_with_romfs(&dir, romfs_file, timeout, print_line)
        }
    }
}

fn main() -> ExitCode {
    init_tracing();

    let cli = Cli::parse();
    if let Some(Command::Guest {
        format,
        path,
        romfs,
        timeout,
    }) = cli.command {
        return match run_guest(format, path, romfs, timeout) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("Stopped: {err}");
                ExitCode::FAILURE
            }
        };
    }

    QApp::new()
        .register::<LibraryBackend>()
        .register::<SessionBackend>()
        .register::<ToolsBackend>()
        .register::<TextureDemoBackend>()
        .load_qml(include_bytes!("ui/Main.qml"))
        .run();

    ExitCode::SUCCESS
}
