mod local;

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "--database") {
        return local::run().await;
    }
    match args.as_slice() {
        [argument] if argument == "--check" => {
            match serde_json::to_string_pretty(&las_application::runtime_info()) {
                Ok(report) => {
                    println!("{report}");
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("Cannot serialize runtime information: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        [argument] if argument == "--version" => {
            println!("Local AI Studio {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        [argument] if argument == "--help" => {
            println!("Usage: las-host --check | --version | --help\n       las-host --database <PATH> <COMMAND>\n\nLocal SQLite commands: room-create, room-list, room-snapshot, room-command, backup, restore.\nUse --database <PATH> --help for details. This CLI does not start a network listener; use the desktop Host controls.");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("Usage: las-host --check | --version | --help\nThe bare start command is not implemented in this CLI; use desktop Host controls.");
            ExitCode::from(2)
        }
    }
}
