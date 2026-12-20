CREATE TABLE workspace_plans (
    room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(version > 0),
    document TEXT NOT NULL CHECK(json_valid(document)),
    PRIMARY KEY(room_id, id)
) STRICT;

CREATE TABLE workspace_capacity (
    room_id TEXT NOT NULL,
    member_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(version > 0),
    document TEXT NOT NULL CHECK(json_valid(document)),
    PRIMARY KEY(room_id, member_id),
    FOREIGN KEY(room_id, member_id) REFERENCES members(room_id, id) ON DELETE CASCADE
) STRICT;
