//! Persistence port. Implementations must atomically enforce authorization, dedup,
//! expected versions, state writes, events and audit before returning success.
use las_domain::{CreateRoom, DomainError, LocalRoom, Principal, Receipt, RoomCommand, Snapshot};
use std::future::Future;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum RoomError {
    #[error(transparent)]
    Domain(#[from] DomainError),
    #[error("local database unavailable or incompatible; no success was confirmed")]
    Storage,
}

pub trait RoomRepository: Send + Sync {
    fn create_local_room(
        &self,
        command_id: Uuid,
        input: CreateRoom,
    ) -> impl Future<Output = Result<LocalRoom, RoomError>> + Send;
    fn list_local_rooms(&self) -> impl Future<Output = Result<Vec<LocalRoom>, RoomError>> + Send;
    fn local_principal(
        &self,
        room_id: Uuid,
    ) -> impl Future<Output = Result<Principal, RoomError>> + Send;
    fn execute(
        &self,
        principal: Principal,
        command_id: Uuid,
        command: RoomCommand,
    ) -> impl Future<Output = Result<Receipt, RoomError>> + Send;
    fn snapshot(
        &self,
        principal: Principal,
    ) -> impl Future<Output = Result<Snapshot, RoomError>> + Send;
}
