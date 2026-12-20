CREATE TABLE invitations (
    verifier TEXT PRIMARY KEY NOT NULL,
    room_id TEXT NOT NULL REFERENCES rooms(id),
    role TEXT NOT NULL CHECK(role IN ('team_lead','developer','reviewer','observer')),
    expires_at INTEGER NOT NULL,
    used INTEGER NOT NULL DEFAULT 0 CHECK(used IN (0,1)),
    revoked INTEGER NOT NULL DEFAULT 0 CHECK(revoked IN (0,1))
) STRICT;

CREATE TABLE devices (
    id TEXT PRIMARY KEY NOT NULL,
    room_id TEXT NOT NULL,
    member_id TEXT NOT NULL,
    FOREIGN KEY(room_id, member_id) REFERENCES members(room_id, id),
    UNIQUE(room_id, member_id, id)
) STRICT;

CREATE TABLE sessions (
    id TEXT PRIMARY KEY NOT NULL,
    room_id TEXT NOT NULL,
    member_id TEXT NOT NULL,
    device_id TEXT NOT NULL,
    verifier TEXT UNIQUE NOT NULL,
    expires_at INTEGER NOT NULL,
    revoked INTEGER NOT NULL DEFAULT 0 CHECK(revoked IN (0,1)),
    FOREIGN KEY(room_id, member_id, device_id) REFERENCES devices(room_id, member_id, id)
) STRICT;
CREATE INDEX sessions_member ON sessions(room_id, member_id);

CREATE TABLE used_session_credentials (
    verifier TEXT PRIMARY KEY NOT NULL,
    session_id TEXT NOT NULL REFERENCES sessions(id)
) STRICT;

CREATE TABLE security_audit (
    id TEXT PRIMARY KEY NOT NULL,
    room_id TEXT,
    member_id TEXT,
    action TEXT NOT NULL,
    timestamp TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
) STRICT;

CREATE TRIGGER revoke_member_sessions AFTER UPDATE OF revoked ON members
WHEN NEW.revoked = 1
BEGIN UPDATE sessions SET revoked = 1 WHERE room_id = NEW.room_id AND member_id = NEW.id; END;
