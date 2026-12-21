CREATE TABLE lasp_attempts (
    room_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL UNIQUE,
    member_id TEXT NOT NULL,
    device_id TEXT NOT NULL,
    task_version INTEGER NOT NULL,
    contract_id TEXT,
    contract_version INTEGER,
    expires_at INTEGER NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('active','cancelled','completed')),
    progress REAL,
    message TEXT,
    PRIMARY KEY(room_id, task_id),
    FOREIGN KEY(room_id, task_id) REFERENCES workspace_items(room_id, id),
    FOREIGN KEY(room_id, member_id) REFERENCES members(room_id, id)
) STRICT;

CREATE TABLE lasp_receipts (
    room_id TEXT NOT NULL,
    device_id TEXT NOT NULL,
    message_id TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    response TEXT NOT NULL CHECK(json_valid(response)),
    PRIMARY KEY(room_id, device_id, message_id)
) STRICT;

CREATE TABLE lasp_artifacts (
    room_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    id TEXT NOT NULL,
    patch TEXT NOT NULL,
    PRIMARY KEY(room_id, id),
    UNIQUE(room_id, attempt_id)
) STRICT;

CREATE TABLE lasp_results (
    room_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    member_id TEXT NOT NULL,
    summary_id TEXT,
    summary TEXT,
    change_id TEXT,
    change_set TEXT CHECK(json_valid(change_set)),
    completed INTEGER NOT NULL DEFAULT 0 CHECK(completed IN (0,1)),
    PRIMARY KEY(room_id, attempt_id),
    FOREIGN KEY(room_id, task_id) REFERENCES workspace_items(room_id, id),
    FOREIGN KEY(room_id, member_id) REFERENCES members(room_id, id)
) STRICT;

CREATE INDEX lasp_results_by_task ON lasp_results(room_id, task_id);
