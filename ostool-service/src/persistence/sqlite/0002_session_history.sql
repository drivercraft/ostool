CREATE TABLE session_history (
    session_id TEXT PRIMARY KEY NOT NULL,
    board_id TEXT NOT NULL,
    board_type TEXT NOT NULL,
    user_id BLOB,
    username TEXT,
    rental_id BLOB,
    client_name TEXT,
    created_at TEXT NOT NULL,
    last_heartbeat_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    stop_requested_at TEXT,
    ended_at TEXT,
    stop_reason TEXT,
    end_reason TEXT,
    release_failures INTEGER NOT NULL DEFAULT 0 CHECK (release_failures >= 0),
    last_release_error TEXT,
    CHECK (ended_at IS NULL OR julianday(ended_at) >= julianday(created_at)),
    CHECK ((ended_at IS NULL) = (end_reason IS NULL))
);
CREATE INDEX session_history_created ON session_history(created_at DESC,session_id DESC);
CREATE INDEX session_history_board ON session_history(board_id,created_at DESC);
CREATE INDEX session_history_open ON session_history(session_id) WHERE ended_at IS NULL;
