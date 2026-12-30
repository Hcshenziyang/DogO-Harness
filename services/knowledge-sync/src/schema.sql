PRAGMA foreign_keys=ON;
PRAGMA secure_delete=ON;
BEGIN IMMEDIATE;

CREATE TABLE IF NOT EXISTS pairing(
    digest BLOB PRIMARY KEY CHECK(length(digest)=32),
    vault TEXT NOT NULL,
    label TEXT NOT NULL,
    expires_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS devices(
    id TEXT PRIMARY KEY,
    vault TEXT NOT NULL,
    label TEXT NOT NULL,
    digest BLOB UNIQUE CHECK(digest IS NULL OR length(digest)=32),
    added_at INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;
CREATE INDEX IF NOT EXISTS vault_devices ON devices(vault);

-- seq 在库内单调递增。同一条经验只保留最新状态，删除后留下无正文的版本标记。
-- 覆盖时写入全新的 seq，落后的设备只需读取当前快照。
CREATE TABLE IF NOT EXISTS records(
    vault TEXT NOT NULL,
    device TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(version > 0),
    seq INTEGER NOT NULL,
    body TEXT,
    expires_at INTEGER,
    PRIMARY KEY(device,key),
    UNIQUE(vault,seq)
) STRICT;
CREATE INDEX IF NOT EXISTS expiring ON records(vault,expires_at) WHERE expires_at IS NOT NULL;

COMMIT;
