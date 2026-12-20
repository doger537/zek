CREATE TABLE ai_grants (
    id TEXT PRIMARY KEY NOT NULL,
    room_id TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    offer TEXT NOT NULL CHECK(json_valid(offer)),
    revoked INTEGER NOT NULL DEFAULT 0 CHECK(revoked IN (0,1)),
    FOREIGN KEY(room_id, owner_id) REFERENCES members(room_id, id)
) STRICT;
CREATE UNIQUE INDEX ai_grants_one_active ON ai_grants(room_id, owner_id) WHERE revoked = 0;

CREATE TABLE ai_usage (
    id TEXT NOT NULL,
    bucket TEXT NOT NULL,
    bucket_id TEXT NOT NULL,
    amount INTEGER NOT NULL CHECK(amount >= 0),
    settled INTEGER NOT NULL DEFAULT 0 CHECK(settled IN (0,1)),
    prompt_tokens INTEGER NOT NULL DEFAULT 0,
    completion_tokens INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(bucket,id)
) STRICT;
CREATE INDEX ai_usage_by_bucket ON ai_usage(bucket, bucket_id);

CREATE TRIGGER ai_grants_revoke_on_membership_change
AFTER UPDATE OF revoked,role ON members
WHEN NEW.revoked = 1 OR NEW.role = 'observer'
BEGIN
    UPDATE ai_grants SET revoked=1 WHERE room_id=NEW.room_id AND owner_id=NEW.id;
END;
