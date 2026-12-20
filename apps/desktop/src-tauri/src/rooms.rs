use las_application::rooms::{RoomError, RoomRepository};
use las_domain::{CreateRoom, DomainError, LocalRoom, Receipt, RoomCommand, Snapshot};
use las_storage::SqliteRoomRepository;
use serde::Serialize;
use std::path::PathBuf;
use tokio::sync::OnceCell;
use uuid::Uuid;

pub struct LocalStore {
    pub(crate) path: PathBuf,
    repository: OnceCell<SqliteRoomRepository>,
}
impl LocalStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            repository: OnceCell::new(),
        }
    }
    pub(crate) async fn get(&self) -> Result<&SqliteRoomRepository, LocalError> {
        self.repository
            .get_or_try_init(|| SqliteRoomRepository::open(&self.path))
            .await
            .map_err(LocalError::from)
    }
}

#[derive(Serialize)]
pub struct LocalError {
    code: &'static str,
    message: &'static str,
}
impl From<RoomError> for LocalError {
    fn from(error: RoomError) -> Self {
        let (code, message) = match error {
            RoomError::Domain(DomainError::InvalidInput(_)) => (
                "INVALID_INPUT",
                "Проверьте поля: имена до 200 байт, сообщение до 16 КиБ; пустой текст запрещён.",
            ),
            RoomError::Domain(DomainError::Forbidden) => {
                ("FORBIDDEN", "Недостаточно прав для этой операции.")
            }
            RoomError::Domain(DomainError::NotFound) => {
                ("NOT_FOUND", "Запись не найдена в этой комнате.")
            }
            RoomError::Domain(DomainError::VersionConflict) => (
                "VERSION_CONFLICT",
                "Данные изменились. Обновите комнату перед новой командой.",
            ),
            RoomError::Domain(DomainError::IdempotencyConflict) => (
                "IDEMPOTENCY_CONFLICT",
                "ID команды уже использован с другим содержимым.",
            ),
            RoomError::Storage => (
                "STORAGE",
                "Хранилище недоступно или несовместимо. Успех операции не подтверждён.",
            ),
        };
        Self { code, message }
    }
}

#[tauri::command]
pub async fn list_local_rooms(
    store: tauri::State<'_, LocalStore>,
) -> Result<Vec<LocalRoom>, LocalError> {
    store
        .get()
        .await?
        .list_local_rooms()
        .await
        .map_err(Into::into)
}
#[tauri::command]
pub async fn create_local_room(
    store: tauri::State<'_, LocalStore>,
    command_id: Uuid,
    input: CreateRoom,
) -> Result<LocalRoom, LocalError> {
    store
        .get()
        .await?
        .create_local_room(command_id, input)
        .await
        .map_err(Into::into)
}
#[tauri::command]
pub async fn local_room_snapshot(
    store: tauri::State<'_, LocalStore>,
    room_id: Uuid,
) -> Result<Snapshot, LocalError> {
    let repository = store.get().await?;
    let principal = repository.local_principal(room_id).await?;
    repository.snapshot(principal).await.map_err(Into::into)
}

#[tauri::command]
pub async fn local_workspace(
    store: tauri::State<'_, LocalStore>,
    room_id: Uuid,
) -> Result<las_domain::workspace::Workspace, LocalError> {
    let repository = store.get().await?;
    let principal = repository.local_principal(room_id).await?;
    repository
        .local_workspace(principal)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn local_attachment(
    store: tauri::State<'_, LocalStore>,
    room_id: Uuid,
    item_id: Uuid,
) -> Result<las_domain::workspace::AttachmentContent, LocalError> {
    let repository = store.get().await?;
    let principal = repository.local_principal(room_id).await?;
    repository
        .local_attachment(principal, item_id)
        .await
        .map_err(Into::into)
}
#[tauri::command]
pub async fn execute_local_room_command(
    store: tauri::State<'_, LocalStore>,
    room_id: Uuid,
    command_id: Uuid,
    command: RoomCommand,
) -> Result<Receipt, LocalError> {
    let repository = store.get().await?;
    // Principal is resolved natively. Renderer cannot impersonate another member.
    let principal = repository.local_principal(room_id).await?;
    repository
        .execute(principal, command_id, command)
        .await
        .map_err(Into::into)
}
