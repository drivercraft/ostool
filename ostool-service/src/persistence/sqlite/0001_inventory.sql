CREATE TABLE dtb_records (
    name TEXT PRIMARY KEY NOT NULL,
    content BLOB NOT NULL,
    size INTEGER NOT NULL CHECK(size = length(content)),
    sha256 TEXT NOT NULL CHECK(length(sha256) = 64),
    disabled INTEGER NOT NULL DEFAULT 0 CHECK(disabled IN (0,1)),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

CREATE TABLE board_records (
    id TEXT PRIMARY KEY NOT NULL,
    payload TEXT NOT NULL CHECK(json_valid(payload) AND json_extract(payload,'$.id') IS id),
    board_type TEXT GENERATED ALWAYS AS (json_extract(payload,'$.board_type')) STORED NOT NULL,
    mac TEXT GENERATED ALWAYS AS (lower(json_extract(payload,'$.network_identity.mac_address'))) STORED UNIQUE,
    dtb_name TEXT GENERATED ALWAYS AS (CASE WHEN json_extract(payload,'$.boot.kind')='uboot'
        THEN json_extract(payload,'$.boot.dtb_name') END) STORED REFERENCES dtb_records(name) DEFERRABLE INITIALLY DEFERRED,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX board_records_type ON board_records(board_type,id);
CREATE INDEX board_records_dtb ON board_records(dtb_name);
