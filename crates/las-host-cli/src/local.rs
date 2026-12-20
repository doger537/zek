use clap::{Parser, Subcommand};
use las_application::rooms::{RoomError, RoomRepository};
use las_domain::{CreateRoom, RoomCommand};
use las_storage::SqliteRoomRepository;
use std::{
    io::{self, Read},
    path::PathBuf,
    process::ExitCode,
};
use uuid::Uuid;

#[derive(Parser)]
#[command(
    name = "las-host",
    about = "Local SQLite administration and backup/restore. This CLI does not start a network listener."
)]
struct Args {
    /// Existing parent directory; database is created if absent. Not a network URL.
    #[arg(long)]
    database: PathBuf,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Create a real local room and owner; reuse command ID to retry safely.
    #[command(name = "room-create")]
    Create {
        #[arg(long)]
        command_id: Uuid,
        #[arg(long)]
        name: String,
        #[arg(long)]
        owner: String,
    },
    /// List rooms bootstrapped by this local database owner.
    #[command(name = "room-list")]
    List,
    /// Read members and the latest 100 messages at a consistent watermark.
    #[command(name = "room-snapshot")]
    Snapshot {
        #[arg(long)]
        room_id: Uuid,
    },
    /// Read one typed RoomCommand JSON from stdin (up to 64 KiB), as local owner.
    #[command(name = "room-command")]
    Command {
        #[arg(long)]
        room_id: Uuid,
        #[arg(long)]
        command_id: Uuid,
    },
    /// Consistent online SQLite backup; destination must not exist.
    Backup {
        #[arg(long)]
        destination: PathBuf,
    },
    /// Restore a consistent backup to a NEW database; never overwrite files.
    Restore {
        #[arg(long)]
        source: PathBuf,
    },
}

async fn execute(
    store: &SqliteRoomRepository,
    action: Action,
) -> Result<serde_json::Value, RoomError> {
    let encode = |_| RoomError::Storage;
    match action {
        Action::Create {
            command_id,
            name,
            owner,
        } => serde_json::to_value(
            store
                .create_local_room(
                    command_id,
                    CreateRoom {
                        name,
                        owner_name: owner,
                    },
                )
                .await?,
        )
        .map_err(encode),
        Action::List => serde_json::to_value(store.list_local_rooms().await?).map_err(encode),
        Action::Snapshot { room_id } => {
            let principal = store.local_principal(room_id).await?;
            serde_json::to_value(store.snapshot(principal).await?).map_err(encode)
        }
        Action::Command {
            room_id,
            command_id,
        } => {
            // Administration tool reads bounded JSON, never shell commands or actor IDs.
            let mut input = String::new();
            io::stdin()
                .take(65537)
                .read_to_string(&mut input)
                .map_err(|_| las_domain::DomainError::InvalidInput("UTF-8 stdin"))?;
            if input.len() > 65536 {
                return Err(las_domain::DomainError::InvalidInput("stdin limit (64 KiB)").into());
            }
            let command: RoomCommand = serde_json::from_str(&input)
                .map_err(|_| las_domain::DomainError::InvalidInput("RoomCommand JSON"))?;
            let principal = store.local_principal(room_id).await?;
            serde_json::to_value(store.execute(principal, command_id, command).await?)
                .map_err(encode)
        }
        Action::Backup { destination } => {
            store.backup(&destination).await?;
            Ok(serde_json::json!({"status":"backup_created"}))
        }
        Action::Restore { .. } => Err(RoomError::Storage), // handled before opening destination
    }
}

pub async fn run() -> ExitCode {
    let args = match Args::try_parse() {
        Ok(args) => args,
        Err(error) => {
            let code = error.exit_code();
            let _ = error.print();
            return ExitCode::from(code as u8);
        }
    };
    if let Action::Restore { source } = &args.command {
        return match SqliteRoomRepository::restore_backup(source, &args.database).await {
            Ok(()) => {
                println!("{{\"status\":\"restored\"}}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    let store = match SqliteRoomRepository::open(args.database).await {
        Ok(store) => store,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let result = execute(&store, args.command).await;
    store.close().await;
    match result {
        Ok(value) => match serde_json::to_string_pretty(&value) {
            Ok(output) => {
                println!("{output}");
                ExitCode::SUCCESS
            }
            Err(_) => {
                eprintln!("Cannot serialize local result.");
                ExitCode::FAILURE
            }
        },
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
