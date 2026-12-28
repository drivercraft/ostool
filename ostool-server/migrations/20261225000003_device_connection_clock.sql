-- Keep the version allocator independent of deletions and board renames.
CREATE TABLE device_connection_clock (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    revision BIGINT NOT NULL
);
INSERT INTO device_connection_clock (singleton, revision)
SELECT 1, COALESCE(MAX(revision), 0) FROM device_connections;
