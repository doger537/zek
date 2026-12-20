CREATE TABLE workspace_items (
    room_id TEXT NOT NULL REFERENCES rooms(id),
    id TEXT NOT NULL,
    data TEXT NOT NULL CHECK(json_valid(data)),
    version INTEGER NOT NULL CHECK(version > 0),
    deleted INTEGER NOT NULL CHECK(deleted IN (0,1)),
    last_actor TEXT NOT NULL,
    last_action TEXT NOT NULL,
    PRIMARY KEY(room_id, id),
    FOREIGN KEY(room_id, last_actor) REFERENCES members(room_id, id)
) STRICT;

CREATE TABLE block_revisions (
    room_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    previous_data TEXT NOT NULL CHECK(json_valid(previous_data)),
    previous_deleted INTEGER NOT NULL CHECK(previous_deleted IN (0,1)),
    PRIMARY KEY(room_id, item_id, version),
    FOREIGN KEY(room_id, item_id) REFERENCES workspace_items(room_id, id)
) STRICT;

CREATE TABLE workspace_comments (
    room_id TEXT NOT NULL,
    id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    author_id TEXT NOT NULL,
    text TEXT NOT NULL CHECK(length(CAST(text AS BLOB)) BETWEEN 1 AND 2000),
    sequence INTEGER NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY(room_id, id),
    FOREIGN KEY(room_id, item_id) REFERENCES workspace_items(room_id, id),
    FOREIGN KEY(room_id, author_id) REFERENCES members(room_id, id),
    FOREIGN KEY(room_id, sequence) REFERENCES room_events(room_id, sequence) DEFERRABLE INITIALLY DEFERRED
) STRICT;
CREATE INDEX workspace_comment_order ON workspace_comments(room_id, sequence);
