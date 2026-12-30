CREATE TABLE server_records (
    name TEXT PRIMARY KEY NOT NULL,
    payload TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))
);
CREATE TABLE ota_images (
    sha256 TEXT PRIMARY KEY NOT NULL,
    metadata TEXT NOT NULL,
    content BLOB NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))
);

CREATE TABLE session_files (
    id BLOB PRIMARY KEY NOT NULL,
    session_id TEXT NOT NULL,
    path TEXT NOT NULL,
    size INTEGER NOT NULL CHECK (size >= 0),
    sha256 TEXT NOT NULL,
    uploaded_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    UNIQUE (session_id, path)
);
CREATE INDEX session_files_session ON session_files (session_id);
CREATE TABLE session_file_chunks (
    file_id BLOB NOT NULL REFERENCES session_files(id) ON DELETE CASCADE,
    chunk_index INTEGER NOT NULL CHECK (chunk_index >= 0),
    content BLOB NOT NULL CHECK (length(content) <= 262144),
    PRIMARY KEY (file_id, chunk_index)
);

CREATE TABLE device_documents (
    board_id TEXT PRIMARY KEY REFERENCES board_records(id) ON UPDATE CASCADE ON DELETE CASCADE,
    revision INTEGER NOT NULL CHECK (revision > 0),
    document TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))
);

CREATE TABLE device_connections (
    board_id TEXT PRIMARY KEY REFERENCES board_records(id) ON DELETE CASCADE,
    endpoint TEXT NOT NULL,
    ca_pem TEXT,
    token_ciphertext TEXT,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))
);
CREATE TABLE device_file_grants (
    token_hash TEXT PRIMARY KEY NOT NULL,
    file_id BLOB NOT NULL REFERENCES session_files(id) ON DELETE CASCADE,
    expires_at TEXT NOT NULL
);
CREATE INDEX device_file_grants_expiry ON device_file_grants(expires_at);
