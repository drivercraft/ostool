CREATE TABLE risk_windows (
    scope TEXT NOT NULL,
    identity_hash TEXT NOT NULL,
    count INTEGER NOT NULL CHECK (count > 0),
    expires_at BIGINT NOT NULL,
    PRIMARY KEY(scope,identity_hash)
);
CREATE INDEX risk_windows_expiry ON risk_windows(expires_at);
