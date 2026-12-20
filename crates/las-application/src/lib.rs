//! Application queries shared by the desktop shell and the headless entry point.
//! No network listener or project execution is provided by this crate.

pub mod rooms;

use serde::Serialize;

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ImplementationState {
    NotChecked,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInfo {
    pub product_name: &'static str,
    pub version: &'static str,
    pub operating_system: &'static str,
    pub architecture: &'static str,
    pub process_id: u32,
    pub host_service: ImplementationState,
    pub persistence: ImplementationState,
}

/// Reports actual process information, not a simulated room or connection.
pub fn runtime_info() -> RuntimeInfo {
    RuntimeInfo {
        product_name: "Local AI Studio",
        version: env!("CARGO_PKG_VERSION"),
        operating_system: std::env::consts::OS,
        architecture: std::env::consts::ARCH,
        process_id: std::process::id(),
        host_service: ImplementationState::NotChecked,
        persistence: ImplementationState::NotChecked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_current_process_and_platform() {
        let info = runtime_info();
        assert_eq!(info.process_id, std::process::id());
        assert_eq!(info.operating_system, std::env::consts::OS);
        assert_eq!(info.architecture, std::env::consts::ARCH);
        assert_eq!(info.product_name, "Local AI Studio");
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn unimplemented_services_are_never_advertised_as_online() {
        let info = runtime_info();
        assert_eq!(info.host_service, ImplementationState::NotChecked);
        assert_eq!(info.persistence, ImplementationState::NotChecked);
    }

    #[test]
    fn ipc_serialization_has_explicit_states_and_camel_case_keys() {
        let value = serde_json::to_value(runtime_info()).expect("runtime info must serialize");
        assert_eq!(value["productName"], "Local AI Studio");
        assert_eq!(value["hostService"], "not_checked");
        assert_eq!(value["persistence"], "not_checked");
        assert!(value["processId"].as_u64().is_some());
        assert!(value.get("process_id").is_none());
    }
}
