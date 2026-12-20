CREATE TABLE rooms (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL CHECK(length(CAST(name AS BLOB)) BETWEEN 1 AND 200),
    owner_member_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(version > 0),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    FOREIGN KEY (id, owner_member_id) REFERENCES members(room_id, id) DEFERRABLE INITIALLY DEFERRED
) STRICT;

CREATE TABLE roles (
    room_id TEXT NOT NULL REFERENCES rooms(id),
    name TEXT NOT NULL CHECK(name IN ('host','team_lead','developer','reviewer','observer')),
    PRIMARY KEY(room_id, name)
) STRICT;

CREATE TABLE members (
    room_id TEXT NOT NULL REFERENCES rooms(id),
    id TEXT NOT NULL,
    display_name TEXT NOT NULL CHECK(length(CAST(display_name AS BLOB)) BETWEEN 1 AND 200),
    role TEXT NOT NULL,
    revoked INTEGER NOT NULL DEFAULT 0 CHECK(revoked IN (0,1)),
    version INTEGER NOT NULL CHECK(version > 0),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY(room_id, id),
    FOREIGN KEY(room_id, role) REFERENCES roles(room_id, name)
) STRICT;

CREATE UNIQUE INDEX one_host_per_room ON members(room_id) WHERE role = 'host';

CREATE TRIGGER protect_owner_insert BEFORE INSERT ON members
WHEN EXISTS(SELECT 1 FROM rooms WHERE id = NEW.room_id AND owner_member_id = NEW.id)
AND (NEW.role != 'host' OR NEW.revoked != 0)
BEGIN SELECT RAISE(ABORT, 'owner must be an active host'); END;

CREATE TABLE local_room_owners (
    room_id TEXT PRIMARY KEY NOT NULL REFERENCES rooms(id),
    member_id TEXT NOT NULL,
    FOREIGN KEY(room_id, member_id) REFERENCES members(room_id, id)
) STRICT;

CREATE TRIGGER protect_owner_update BEFORE UPDATE OF role, revoked ON members
WHEN EXISTS(SELECT 1 FROM rooms WHERE id = OLD.room_id AND owner_member_id = OLD.id)
AND (NEW.role != 'host' OR NEW.revoked != 0)
BEGIN SELECT RAISE(ABORT, 'owner cannot be demoted or revoked'); END;

CREATE TRIGGER protect_owner_delete BEFORE DELETE ON members
WHEN EXISTS(SELECT 1 FROM rooms WHERE id = OLD.room_id AND owner_member_id = OLD.id)
BEGIN SELECT RAISE(ABORT, 'owner cannot be deleted'); END;

CREATE TRIGGER protect_owner_transfer BEFORE UPDATE OF owner_member_id ON rooms
WHEN NEW.owner_member_id != OLD.owner_member_id
BEGIN SELECT RAISE(ABORT, 'ownership transfer is not implemented'); END;
