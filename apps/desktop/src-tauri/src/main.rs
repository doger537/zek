#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ai;
mod development;
mod network;
mod planning;
mod rooms;
use tauri::Manager;

#[tauri::command]
fn get_runtime_info() -> las_application::RuntimeInfo {
    las_application::runtime_info()
}

fn main() {
    tauri::Builder::default()
        .manage(ai::gateway())
        .manage(development::Development::default())
        .setup(|app| {
            let directory = app.path().app_local_data_dir()?;
            #[cfg(debug_assertions)]
            let directory = std::env::var_os("LAS_TEST_DATA_DIR")
                .map(std::path::PathBuf::from)
                .unwrap_or(directory);
            std::fs::create_dir_all(&directory)?;
            app.manage(rooms::LocalStore::new(directory.join("workspace.sqlite")));
            app.manage(network::NetworkService::new(directory));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            planning::planning_generate,
            planning::planning_suggest,
            get_runtime_info,
            rooms::list_local_rooms,
            rooms::create_local_room,
            rooms::local_room_snapshot,
            rooms::local_workspace,
            rooms::local_attachment,
            rooms::execute_local_room_command,
            network::network_state,
            network::remote_workspace,
            network::remote_import_file,
            network::remote_attachment,
            network::start_host,
            network::stop_host,
            network::create_invitation,
            network::revoke_invitations,
            network::join_remote,
            network::remote_command,
            network::leave_remote,
            network::refresh_remote_session,
            network::forget_remote,
            ai::ai_profile,
            ai::save_ai_profile,
            ai::forget_ai_profile,
            ai::ask_ai,
            ai::ai_settings,
            ai::ai_pool,
            development::development_engine,
            development::development_checkout,
            development::development_bind,
            development::development_files,
            development::development_read,
            development::development_diff,
            development::development_run,
            development::development_stop,
            development::preview::development_preview_open,
            development::preview::development_preview_layout,
            development::preview::development_preview_close
        ])
        .run(tauri::generate_context!())
        .expect("failed to start Local AI Studio desktop");
}
