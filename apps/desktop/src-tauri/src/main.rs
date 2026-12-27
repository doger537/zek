#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ai;
mod bridge;
mod development;
mod execution;
mod integration;
mod mcp;
mod network;
mod planning;
mod rooms;
use tauri::Manager;

#[tauri::command]
fn get_runtime_info() -> las_application::RuntimeInfo {
    las_application::runtime_info()
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() == Some(std::ffi::OsStr::new("--lasp-mcp")) {
        if mcp::serve(args).is_err() {
            std::process::exit(1);
        }
        return;
    }
    tauri::Builder::default()
        .manage(ai::gateway())
        .manage(development::Development::default())
        .manage(std::sync::Arc::new(execution::Execution::default()))
        .manage(integration::Integration::default())
        .manage(bridge::Bridges::default())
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
            bridge::bridge_task,
            bridge::bridge_mcp_config,
            bridge::bridge_control,
            bridge::bridge_preview,
            bridge::bridge_publish,
            bridge::bridge_submissions,
            integration::integration_prepare,
            integration::integration_runs,
            integration::integration_approve,
            integration::conflicts::integration_conflicts,
            integration::conflicts::integration_resolve,
            integration::batch::integration_batch_options,
            integration::batch::integration_batch_prepare,
            integration::batch::integration_batch_runs,
            integration::batch::integration_batch_approve,
            integration::batch::conflicts::integration_batch_conflicts,
            integration::batch::conflicts::integration_batch_resolve,
            execution::execution_environment,
            execution::execution_status,
            execution::execution_probe,
            execution::execution_cancel,
            execution::execution_cleanup,
            execution::plans::execution_plan_prepare,
            execution::plans::execution_plans,
            execution::runner::execution_run_start,
            execution::runner::execution_run_status,
            execution::runner::execution_run_cancel,
            execution::runner::execution_run_recover,
            execution::review::integration_review_result,
            execution::review::integration_review_preview,
            execution::review::integration_review_submit,
            execution::publish::integration_publish_preview,
            execution::publish::integration_publish_apply,
            execution::publish::integration_publish_history,
            execution::publish::integration_publish_recover,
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
            development::development_unbind,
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
