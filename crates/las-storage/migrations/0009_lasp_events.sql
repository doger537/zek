CREATE TABLE lasp_streams (
    room_id TEXT NOT NULL,
    device_id TEXT NOT NULL,
    member_id TEXT NOT NULL,
    sequence INTEGER NOT NULL DEFAULT 0 CHECK(sequence >= 0),
    snapshot TEXT NOT NULL DEFAULT '{"tasks":{},"attempts":{}}' CHECK(json_valid(snapshot)),
    PRIMARY KEY(room_id, device_id),
    FOREIGN KEY(room_id, member_id) REFERENCES members(room_id, id)
) STRICT;

CREATE TABLE lasp_sessions (
    id TEXT PRIMARY KEY NOT NULL,
    room_id TEXT NOT NULL,
    device_id TEXT NOT NULL,
    member_id TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    FOREIGN KEY(room_id, device_id) REFERENCES lasp_streams(room_id, device_id)
) STRICT;

CREATE TABLE lasp_events (
    room_id TEXT NOT NULL,
    device_id TEXT NOT NULL,
    sequence INTEGER NOT NULL,
    id TEXT NOT NULL,
    operation TEXT NOT NULL,
    payload TEXT NOT NULL CHECK(json_valid(payload)),
    PRIMARY KEY(room_id, device_id, sequence),
    FOREIGN KEY(room_id, device_id) REFERENCES lasp_streams(room_id, device_id)
) STRICT;

CREATE TABLE lasp_review_queue (
    room_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    change_id TEXT NOT NULL,
    id TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'queued' CHECK(state IN ('queued','stale')),
    PRIMARY KEY(room_id, attempt_id)
) STRICT;

CREATE TABLE lasp_diagnostics (
    room_id TEXT NOT NULL,
    device_id TEXT NOT NULL,
    message_id TEXT NOT NULL,
    code TEXT NOT NULL,
    task_id TEXT,
    attempt_id TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY(room_id, device_id, message_id)
) STRICT;
