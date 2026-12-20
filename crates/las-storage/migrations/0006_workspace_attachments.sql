CREATE TABLE workspace_attachments (
    room_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    name TEXT NOT NULL,
    data BLOB NOT NULL CHECK(length(data) BETWEEN 1 AND 2097152),
    PRIMARY KEY(room_id, item_id),
    FOREIGN KEY(room_id, item_id) REFERENCES workspace_items(room_id, id)
) STRICT;
