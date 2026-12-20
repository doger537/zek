CREATE TABLE room_events (
    room_id TEXT NOT NULL REFERENCES rooms(id),
    sequence INTEGER NOT NULL CHECK(sequence > 0),
    event_id TEXT UNIQUE NOT NULL,
    type TEXT NOT NULL,
    schema_version INTEGER NOT NULL CHECK(schema_version = 1),
    aggregate_id TEXT NOT NULL,
    aggregate_version INTEGER NOT NULL CHECK(aggregate_version > 0),
    actor_id TEXT NOT NULL,
    command_id TEXT NOT NULL,
    payload TEXT NOT NULL CHECK(json_valid(payload)),
    occurred_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY(room_id, sequence),
    FOREIGN KEY(room_id, actor_id) REFERENCES members(room_id, id)
) STRICT;

CREATE TABLE chat_messages (
    room_id TEXT NOT NULL REFERENCES rooms(id),
    id TEXT NOT NULL,
    author_member_id TEXT NOT NULL,
    text TEXT NOT NULL CHECK(length(CAST(text AS BLOB)) BETWEEN 1 AND 16384),
    version INTEGER NOT NULL CHECK(version > 0),
    sequence INTEGER NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    edited_at TEXT,
    PRIMARY KEY(room_id, id),
    FOREIGN KEY(room_id, author_member_id) REFERENCES members(room_id, id),
    FOREIGN KEY(room_id, sequence) REFERENCES room_events(room_id, sequence) DEFERRABLE INITIALLY DEFERRED
) STRICT;
CREATE INDEX chat_order ON chat_messages(room_id, sequence);

CREATE TABLE command_results (
    room_id TEXT NOT NULL,
    principal_id TEXT NOT NULL,
    command_id TEXT NOT NULL,
    canonical_request TEXT NOT NULL CHECK(json_valid(canonical_request)),
    result TEXT NOT NULL CHECK(json_valid(result)),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY(room_id, principal_id, command_id),
    FOREIGN KEY(room_id, principal_id) REFERENCES members(room_id, id)
) STRICT;

CREATE TABLE bootstrap_commands (
    command_id TEXT PRIMARY KEY NOT NULL,
    canonical_request TEXT NOT NULL CHECK(json_valid(canonical_request)),
    result TEXT NOT NULL CHECK(json_valid(result)),
    room_id TEXT NOT NULL REFERENCES rooms(id)
) STRICT;

CREATE TABLE audit_entries (
    id TEXT PRIMARY KEY NOT NULL,
    room_id TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    action TEXT NOT NULL,
    resource_id TEXT NOT NULL,
    command_id TEXT NOT NULL,
    outcome TEXT NOT NULL CHECK(outcome = 'committed'),
    timestamp TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    FOREIGN KEY(room_id, actor_id) REFERENCES members(room_id, id)
) STRICT;
CREATE INDEX audit_room ON audit_entries(room_id, timestamp);

CREATE TRIGGER audit_no_update BEFORE UPDATE ON audit_entries
BEGIN SELECT RAISE(ABORT, 'audit entries are append only'); END;
CREATE TRIGGER audit_no_delete BEFORE DELETE ON audit_entries
BEGIN SELECT RAISE(ABORT, 'audit entries are append only'); END;
CREATE TRIGGER events_no_update BEFORE UPDATE ON room_events
BEGIN SELECT RAISE(ABORT, 'events are append only'); END;
CREATE TRIGGER events_no_delete BEFORE DELETE ON room_events
BEGIN SELECT RAISE(ABORT, 'events are append only'); END;
