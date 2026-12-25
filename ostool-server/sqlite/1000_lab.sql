CREATE TABLE roles (
    id TEXT PRIMARY KEY NOT NULL,
    code TEXT NOT NULL,
    name TEXT NOT NULL UNIQUE,
    description TEXT NOT NULL DEFAULT '',
    administrator INTEGER NOT NULL DEFAULT false,
    builtin INTEGER NOT NULL DEFAULT false,
    enabled INTEGER NOT NULL DEFAULT true,
    revision INTEGER NOT NULL DEFAULT 1,
    permissions TEXT NOT NULL DEFAULT '["board.use","rental.request"]',
    allocation_policy TEXT NOT NULL DEFAULT '{"max_duration_minutes":480,"max_concurrent_sessions":2,"min_available_minutes":30,"board_types":[]}',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    CONSTRAINT roles_code_unique UNIQUE(code),
    CONSTRAINT roles_code_format CHECK(length(code) BETWEEN 3 AND 64 AND code GLOB '[a-z]*' AND code NOT GLOB '*[^a-z0-9_-]*'),
    CONSTRAINT roles_permissions_limit CHECK(json_array_length(permissions)<=64),
    CONSTRAINT builtin_roles_enabled CHECK(NOT builtin OR enabled)
);
INSERT INTO roles (id,code,name,description,administrator,builtin,permissions) VALUES
    ('admin','admin','管理员','管理用户、角色、板卡及系统配置',true,true,'["system.admin"]'),
    ('member','member','普通用户','通过 CLI 使用板卡会话，无管理后台权限',false,true,'["board.use","rental.request"]'),
    ('advanced','advanced','高级用户','拥有普通用户权限，并可免申请审批使用已开放免申请的设备，无管理后台权限',false,true,'["board.instant","board.use","rental.request"]');

CREATE TABLE users (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(hex(randomblob(6))||'4'||substr(hex(randomblob(2)),2)||'8'||substr(hex(randomblob(8)),2))),
    username TEXT NOT NULL CONSTRAINT users_username_format CHECK(length(username) BETWEEN 3 AND 40 AND username GLOB '[a-z0-9]*' AND username NOT GLOB '*[^a-z0-9_-]*'),
    email TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    display_name TEXT,
    is_admin INTEGER NOT NULL DEFAULT false,
    disabled INTEGER NOT NULL DEFAULT false,
    role_id TEXT NOT NULL DEFAULT 'member' REFERENCES roles(id),
    security_version INTEGER NOT NULL DEFAULT 0,
    email_verified_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    password_changed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    last_login_at TEXT,
    last_login_ip TEXT
);
CREATE INDEX users_role_status ON users(role_id,disabled,created_at);
CREATE UNIQUE INDEX users_username_unique ON users(lower(username));

CREATE TABLE oauth_sessions (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(hex(randomblob(6))||'4'||substr(hex(randomblob(2)),2)||'8'||substr(hex(randomblob(8)),2))),
    user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    client_id TEXT NOT NULL,
    scope TEXT NOT NULL DEFAULT '',
    access_token_hash TEXT NOT NULL UNIQUE,
    refresh_token_hash TEXT NOT NULL UNIQUE,
    access_expires_at TEXT NOT NULL,
    refresh_expires_at TEXT NOT NULL,
    family_id BLOB NOT NULL DEFAULT (unhex(hex(randomblob(6))||'4'||substr(hex(randomblob(2)),2)||'8'||substr(hex(randomblob(8)),2))),
    absolute_expires_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    ip TEXT,
    user_agent TEXT,
    step_up_until TEXT,
    security_version INTEGER NOT NULL DEFAULT 0,
    revoked_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    last_refreshed_at TEXT
);
CREATE INDEX oauth_sessions_refresh_idx ON oauth_sessions(refresh_token_hash);
CREATE INDEX oauth_sessions_access_idx ON oauth_sessions(access_token_hash);
CREATE INDEX oauth_sessions_family_idx ON oauth_sessions(family_id);
CREATE INDEX oauth_sessions_user_active ON oauth_sessions(user_id,client_id,absolute_expires_at) WHERE revoked_at IS NULL;

CREATE TABLE oauth_device_codes (
    device_code_hash TEXT PRIMARY KEY NOT NULL,
    user_code TEXT NOT NULL UNIQUE,
    client_id TEXT NOT NULL,
    scope TEXT NOT NULL DEFAULT '',
    user_id BLOB REFERENCES users(id) ON DELETE CASCADE,
    expires_at TEXT NOT NULL,
    interval_secs INTEGER NOT NULL DEFAULT 5,
    authorized_at TEXT,
    denied_at TEXT,
    consumed_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))
);

CREATE TABLE personal_access_tokens (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(hex(randomblob(6))||'4'||substr(hex(randomblob(2)),2)||'8'||substr(hex(randomblob(8)),2))),
    user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    last_used_at TEXT
);

CREATE TABLE board_rentals (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(hex(randomblob(6))||'4'||substr(hex(randomblob(2)),2)||'8'||substr(hex(randomblob(8)),2))),
    source TEXT NOT NULL DEFAULT 'scheduled' CHECK(source IN ('scheduled','instant')),
    released_at TEXT,
    board_id TEXT NOT NULL,
    user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    starts_at TEXT NOT NULL,
    ends_at TEXT NOT NULL,
    notes TEXT NOT NULL DEFAULT '',
    cancelled_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    CHECK (starts_at < ends_at)
);
CREATE INDEX board_rentals_schedule ON board_rentals(board_id,starts_at,ends_at) WHERE cancelled_at IS NULL;
CREATE INDEX board_rentals_user ON board_rentals(user_id);
CREATE TABLE session_owners (
    session_id TEXT PRIMARY KEY NOT NULL,
    user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    rental_id BLOB REFERENCES board_rentals(id),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))
);
CREATE TABLE rental_requests (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(hex(randomblob(6))||'4'||substr(hex(randomblob(2)),2)||'8'||substr(hex(randomblob(8)),2))),
    user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    board_id TEXT NOT NULL,
    starts_at TEXT NOT NULL,
    ends_at TEXT NOT NULL,
    notes TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','approved','auto_approved','rejected','cancelled')),
    decision_note TEXT NOT NULL DEFAULT '',
    reviewed_by BLOB REFERENCES users(id) ON DELETE SET NULL,
    reviewed_at TEXT,
    rental_id BLOB REFERENCES board_rentals(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    CHECK (starts_at < ends_at)
);
CREATE INDEX rental_requests_user ON rental_requests(user_id,created_at DESC,id DESC);
CREATE INDEX rental_requests_pending ON rental_requests(status,created_at) WHERE status='pending';

CREATE TABLE security_challenges (
    id BLOB PRIMARY KEY NOT NULL,
    purpose TEXT NOT NULL,
    subject TEXT NOT NULL,
    secret_hash TEXT NOT NULL DEFAULT '',
    user_id BLOB REFERENCES users(id) ON DELETE CASCADE,
    payload TEXT NOT NULL DEFAULT '{}',
    attempts INTEGER NOT NULL DEFAULT 0,
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))
);
CREATE INDEX security_challenges_expiry ON security_challenges(expires_at);
CREATE INDEX security_challenges_subject ON security_challenges(purpose,subject);
CREATE TABLE mfa_credentials (
    user_id BLOB PRIMARY KEY NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    secret_ciphertext TEXT NOT NULL,
    last_step INTEGER NOT NULL,
    recovery_hashes TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))
);
CREATE TABLE email_verification_tokens (
    id BLOB PRIMARY KEY NOT NULL,
    purpose TEXT NOT NULL CHECK(purpose IN ('email:register','email:verify')),
    user_id BLOB REFERENCES users(id) ON DELETE CASCADE,
    email_hash TEXT NOT NULL,
    code_hash TEXT NOT NULL,
    security_version INTEGER,
    request_ip_hash TEXT,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts BETWEEN 0 AND 5),
    expires_at TEXT NOT NULL,
    sent_at TEXT,
    consumed_at TEXT,
    invalidated_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))
);
CREATE INDEX email_proofs_recipient ON email_verification_tokens(email_hash,purpose,created_at DESC);
CREATE INDEX email_proofs_expiry ON email_verification_tokens(expires_at) WHERE consumed_at IS NULL;
CREATE TABLE password_reset_tokens (
    id BLOB PRIMARY KEY NOT NULL,
    purpose TEXT NOT NULL CONSTRAINT password_reset_purpose CHECK(purpose='email:reset'),
    user_id BLOB REFERENCES users(id) ON DELETE CASCADE,
    email_hash TEXT NOT NULL,
    code_hash TEXT NOT NULL,
    security_version INTEGER,
    request_ip_hash TEXT,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts BETWEEN 0 AND 5),
    expires_at TEXT NOT NULL,
    sent_at TEXT,
    consumed_at TEXT,
    invalidated_at TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))
);
CREATE INDEX password_reset_tokens_email_hash_purpose_created_at_idx ON password_reset_tokens(email_hash,purpose,created_at DESC);
CREATE INDEX password_reset_tokens_expires_at_idx ON password_reset_tokens(expires_at) WHERE consumed_at IS NULL;
CREATE TABLE password_change_events (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(hex(randomblob(6))||'4'||substr(hex(randomblob(2)),2)||'8'||substr(hex(randomblob(8)),2))),
    user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    security_version INTEGER NOT NULL,
    changed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))
);
CREATE INDEX password_changes_user_time ON password_change_events(user_id,changed_at DESC);
CREATE TABLE mail_deliveries (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(hex(randomblob(6))||'4'||substr(hex(randomblob(2)),2)||'8'||substr(hex(randomblob(8)),2))),
    challenge_id BLOB NOT NULL,
    user_id BLOB REFERENCES users(id) ON DELETE SET NULL,
    purpose TEXT NOT NULL,
    recipient_email TEXT NOT NULL,
    recipient_hash TEXT NOT NULL,
    transport TEXT NOT NULL DEFAULT 'smtp',
    status TEXT NOT NULL DEFAULT 'sending' CHECK(status IN ('sending','sent','failed')),
    error_code TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    completed_at TEXT
);
CREATE INDEX mail_delivery_status_time ON mail_deliveries(status,created_at DESC);
CREATE INDEX mail_delivery_time ON mail_deliveries(created_at DESC,id);

CREATE TABLE site_settings (
    id INTEGER PRIMARY KEY CHECK(id=1),
    revision INTEGER NOT NULL DEFAULT 1,
    content TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    updated_by BLOB REFERENCES users(id) ON DELETE SET NULL
);
CREATE TABLE legal_document_versions (
    kind TEXT NOT NULL CHECK(kind IN ('terms','privacy')),
    version INTEGER NOT NULL CHECK(version>0),
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    published_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    published_by BLOB REFERENCES users(id) ON DELETE SET NULL,
    PRIMARY KEY(kind,version)
);
CREATE TABLE user_legal_acceptances (
    user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    version INTEGER NOT NULL,
    accepted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    ip_hash TEXT NOT NULL,
    user_agent_hash TEXT NOT NULL,
    PRIMARY KEY(user_id,kind,version),
    FOREIGN KEY(kind,version) REFERENCES legal_document_versions(kind,version)
);

CREATE TABLE audit_events (
    id BLOB PRIMARY KEY NOT NULL,
    request_id BLOB NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),
    finished_at TEXT,
    actor_id BLOB,
    actor_name TEXT NOT NULL,
    actor_kind TEXT NOT NULL,
    source TEXT NOT NULL,
    action TEXT NOT NULL,
    summary TEXT NOT NULL,
    resource TEXT NOT NULL,
    target_id TEXT,
    method TEXT,
    route TEXT,
    ip TEXT,
    user_agent TEXT,
    result TEXT NOT NULL CHECK(result IN ('pending','success','accepted','denied','failed')),
    status_code INTEGER,
    duration_ms INTEGER,
    details TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX audit_events_created ON audit_events(created_at DESC,id DESC);
CREATE INDEX audit_events_action ON audit_events(action,created_at DESC);
CREATE INDEX audit_events_resource ON audit_events(resource,created_at DESC);
CREATE INDEX audit_events_actor ON audit_events(actor_id,created_at DESC);
CREATE INDEX audit_events_request ON audit_events(request_id);
CREATE INDEX audit_events_result ON audit_events(result,created_at DESC);

CREATE INDEX board_rentals_created ON board_rentals(created_at DESC,id DESC);
CREATE INDEX board_rentals_user_created ON board_rentals(user_id,created_at DESC,id DESC);
CREATE INDEX rental_requests_created ON rental_requests(created_at DESC,id DESC);
CREATE INDEX rental_requests_status_created ON rental_requests(status,created_at DESC,id DESC);

CREATE INDEX board_rentals_instant_active ON board_rentals(user_id,ends_at) WHERE source='instant' AND released_at IS NULL AND cancelled_at IS NULL;

CREATE TRIGGER users_metadata AFTER UPDATE OF password_hash,email,username,role_id,disabled,security_version,display_name,email_verified_at,last_login_at,last_login_ip ON users
BEGIN
    UPDATE users SET updated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=NEW.id;
END;

CREATE TRIGGER users_invalidate_credentials AFTER UPDATE ON users
WHEN NEW.password_hash IS NOT OLD.password_hash OR NEW.email IS NOT OLD.email OR NEW.username IS NOT OLD.username
    OR NEW.role_id IS NOT OLD.role_id OR NEW.disabled IS NOT OLD.disabled OR NEW.security_version IS NOT OLD.security_version
BEGIN
    UPDATE users SET security_version=OLD.security_version+1,
        email_verified_at=CASE WHEN NEW.email IS NOT OLD.email THEN NULL ELSE NEW.email_verified_at END,
        password_changed_at=CASE WHEN NEW.password_hash IS NOT OLD.password_hash THEN strftime('%Y-%m-%dT%H:%M:%f+00:00','now') ELSE OLD.password_changed_at END
        WHERE id=NEW.id;
    INSERT INTO password_change_events(user_id,security_version)
        SELECT NEW.id,OLD.security_version+1 WHERE NEW.password_hash IS NOT OLD.password_hash;
    UPDATE oauth_sessions SET revoked_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE user_id=NEW.id AND revoked_at IS NULL;
    DELETE FROM personal_access_tokens WHERE user_id=NEW.id;
    DELETE FROM oauth_device_codes WHERE user_id=NEW.id;
    DELETE FROM security_challenges WHERE user_id=NEW.id;
    UPDATE email_verification_tokens SET invalidated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE user_id=NEW.id AND invalidated_at IS NULL;
    UPDATE password_reset_tokens SET invalidated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE user_id=NEW.id AND invalidated_at IS NULL;
    UPDATE board_rentals SET cancelled_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE user_id=NEW.id AND source='instant'
        AND released_at IS NULL AND cancelled_at IS NULL AND ends_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now')
        AND (NEW.role_id IS NOT OLD.role_id OR NEW.disabled IS NOT OLD.disabled);
END;

CREATE TRIGGER roles_code_immutable BEFORE UPDATE OF code ON roles WHEN NEW.code<>OLD.code
BEGIN SELECT RAISE(ABORT,'role code is immutable'); END;
CREATE TRIGGER roles_metadata AFTER UPDATE OF name,description,permissions,allocation_policy,enabled ON roles
BEGIN UPDATE roles SET revision=OLD.revision+1,updated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=NEW.id; END;
CREATE TRIGGER roles_permission_changes AFTER UPDATE ON roles
WHEN NEW.permissions IS NOT OLD.permissions OR NEW.allocation_policy IS NOT OLD.allocation_policy OR NEW.enabled IS NOT OLD.enabled
BEGIN
    UPDATE roles SET administrator=EXISTS(SELECT 1 FROM json_each(NEW.permissions) WHERE value='system.admin') WHERE id=NEW.id;
    UPDATE users SET is_admin=(SELECT administrator FROM roles WHERE id=NEW.id),security_version=security_version+1 WHERE role_id=OLD.id;
    UPDATE board_rentals SET cancelled_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE source='instant' AND released_at IS NULL AND cancelled_at IS NULL
        AND ends_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND user_id IN (SELECT id FROM users WHERE role_id=OLD.id);
END;
CREATE TRIGGER oauth_sessions_metadata AFTER UPDATE ON oauth_sessions
BEGIN UPDATE oauth_sessions SET updated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=NEW.id; END;
CREATE TRIGGER legal_revision_immutable BEFORE UPDATE ON legal_document_versions
WHEN NEW.published_by IS NOT NULL OR NEW.kind IS NOT OLD.kind OR NEW.version IS NOT OLD.version
    OR NEW.title IS NOT OLD.title OR NEW.body IS NOT OLD.body OR NEW.content_hash IS NOT OLD.content_hash
    OR NEW.published_at IS NOT OLD.published_at
BEGIN SELECT RAISE(ABORT,'published legal revisions are immutable'); END;
CREATE TRIGGER legal_revision_no_delete BEFORE DELETE ON legal_document_versions
BEGIN SELECT RAISE(ABORT,'published legal revisions are immutable'); END;
