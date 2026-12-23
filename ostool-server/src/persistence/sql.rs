//! Statements indexed by domain. SQLite acquires its write lock at BEGIN IMMEDIATE.
pub(crate) mod accounts {
    use ostool_service::persistence::query::Statement;
    pub(crate) const HAS_MFA: Statement<'static> =
        Statement::common("SELECT EXISTS(SELECT 1 FROM mfa_credentials WHERE user_id=$1)");
    pub(crate) const CANCEL_OWN_RENTAL: Statement<'static> = Statement::dialect(
        "UPDATE board_rentals SET cancelled_at=now(),released_at=now() WHERE id=$1 AND user_id=$2 AND cancelled_at IS NULL AND ends_at>now()",
        "UPDATE board_rentals SET cancelled_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now'),released_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=$1 AND user_id=$2 AND cancelled_at IS NULL AND ends_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now')",
    );
    pub(crate) const RENTAL_WINDOWS: Statement<'static> = Statement::dialect(
        "SELECT greatest(starts_at,$2),least(ends_at,$3) FROM board_rentals WHERE board_id=$1 AND cancelled_at IS NULL AND starts_at<$3 AND ends_at>$2 ORDER BY starts_at,ends_at LIMIT 10001",
        "SELECT max(starts_at,$2),min(ends_at,$3) FROM board_rentals WHERE board_id=$1 AND cancelled_at IS NULL AND starts_at<$3 AND ends_at>$2 ORDER BY starts_at,ends_at LIMIT 10001",
    );
    pub(crate) const TOKENS: Statement<'static> = Statement::common(
        "SELECT id,name,expires_at,created_at FROM personal_access_tokens WHERE user_id=$1 ORDER BY created_at DESC",
    );
    pub(crate) const ACCOUNT_TOTALS: Statement<'static> = Statement::dialect(
        "SELECT jsonb_build_object('active',(SELECT count(*) FROM board_rentals WHERE user_id=$1 AND cancelled_at IS NULL AND starts_at<=now() AND ends_at>now()),'scheduled',(SELECT count(*) FROM board_rentals WHERE user_id=$1 AND cancelled_at IS NULL AND starts_at>now()),'pending',(SELECT count(*) FROM rental_requests WHERE user_id=$1 AND status='pending'))",
        "SELECT json_object('active',(SELECT count(*) FROM board_rentals WHERE user_id=$1 AND cancelled_at IS NULL AND starts_at<=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND ends_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),'scheduled',(SELECT count(*) FROM board_rentals WHERE user_id=$1 AND cancelled_at IS NULL AND starts_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now')),'pending',(SELECT count(*) FROM rental_requests WHERE user_id=$1 AND status='pending'))",
    );
    pub(crate) const PROFILE: Statement<'static> = Statement::dialect(
        "SELECT email,password_hash,username,display_name FROM users WHERE id=$1 AND NOT disabled FOR UPDATE",
        "SELECT email,password_hash,username,display_name FROM users WHERE id=$1 AND NOT disabled",
    );
    pub(crate) const UPDATE_PROFILE: Statement<'static> =
        Statement::common("UPDATE users SET email=$2,display_name=$3 WHERE id=$1");
    pub(crate) const PASSWORD: Statement<'static> = Statement::dialect(
        "SELECT password_hash FROM users WHERE id=$1 AND NOT disabled FOR UPDATE",
        "SELECT password_hash FROM users WHERE id=$1 AND NOT disabled",
    );
    pub(crate) const CHANGE_PASSWORD: Statement<'static> =
        Statement::common("UPDATE users SET password_hash=$2 WHERE id=$1");
    pub(crate) const REVOKE_LOGINS: Statement<'static> = Statement::dialect(
        "UPDATE oauth_sessions SET revoked_at=now() WHERE user_id=$1 AND revoked_at IS NULL",
        "UPDATE oauth_sessions SET revoked_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE user_id=$1 AND revoked_at IS NULL",
    );
    pub(crate) const DELETE_TOKENS: Statement<'static> =
        Statement::common("DELETE FROM personal_access_tokens WHERE user_id=$1");
    pub(crate) const DELETE_CODES: Statement<'static> =
        Statement::common("DELETE FROM oauth_device_codes WHERE user_id=$1");
    pub(crate) const LOCK_ROLE: Statement<'static> = Statement::dialect(
        "SELECT enabled FROM roles WHERE id=$1 FOR SHARE",
        "SELECT enabled FROM roles WHERE id=$1",
    );
    pub(crate) const CHECK_APPLICANT: Statement<'static> = Statement::dialect(
        "SELECT NOT disabled AND security_version=$2 FROM users WHERE id=$1 FOR SHARE",
        "SELECT NOT disabled AND security_version=$2 FROM users WHERE id=$1",
    );
    pub(crate) const BOOKING_CONFLICT: Statement<'static> = Statement::common(
        "SELECT EXISTS(SELECT 1 FROM board_rentals WHERE board_id=$1 AND cancelled_at IS NULL AND starts_at<$3 AND ends_at>$2)",
    );
    pub(crate) const PENDING_REQUEST: Statement<'static> = Statement::common(
        "SELECT EXISTS(SELECT 1 FROM rental_requests WHERE user_id=$1 AND board_id=$2 AND status='pending' AND starts_at=$3 AND ends_at=$4)",
    );
    pub(crate) const AUTO_BOOK: Statement<'static> = Statement::common(
        "INSERT INTO board_rentals(board_id,user_id,starts_at,ends_at,notes) VALUES($1,$2,$3,$4,$5) RETURNING id",
    );
    pub(crate) const APPLY: Statement<'static> = Statement::dialect(
        "INSERT INTO rental_requests(user_id,board_id,starts_at,ends_at,notes,status,decision_note,reviewed_at,rental_id) VALUES($1,$2,$3,$4,$5,$6,$7,CASE WHEN $8 THEN now() ELSE NULL END,$9) RETURNING id",
        "INSERT INTO rental_requests(user_id,board_id,starts_at,ends_at,notes,status,decision_note,reviewed_at,rental_id) VALUES($1,$2,$3,$4,$5,$6,$7,CASE WHEN $8 THEN strftime('%Y-%m-%dT%H:%M:%f+00:00','now') ELSE NULL END,$9) RETURNING id",
    );
    pub(crate) const CANCEL_REQUEST: Statement<'static> = Statement::common(
        "UPDATE rental_requests SET status='cancelled' WHERE id=$1 AND user_id=$2 AND status='pending'",
    );
    pub(crate) const REQUEST_DETAIL: Statement<'static> = Statement::common(
        "SELECT r.*,u.email AS user_email FROM rental_requests r JOIN users u ON r.user_id=u.id WHERE r.id=$1",
    );
    pub(crate) const REJECT_REQUEST: Statement<'static> = Statement::dialect(
        "UPDATE rental_requests SET status='rejected',decision_note=$2,reviewed_by=$3,reviewed_at=now() WHERE id=$1 AND status='pending'",
        "UPDATE rental_requests SET status='rejected',decision_note=$2,reviewed_by=$3,reviewed_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=$1 AND status='pending'",
    );
    pub(crate) const SESSION_ACCESS: Statement<'static> = Statement::dialect(
        "SELECT EXISTS(SELECT 1 FROM session_owners s JOIN board_rentals r ON s.rental_id=r.id WHERE s.session_id=$1 AND s.user_id=$2 AND r.cancelled_at IS NULL AND r.starts_at<=now() AND r.ends_at>now())",
        "SELECT EXISTS(SELECT 1 FROM session_owners s JOIN board_rentals r ON s.rental_id=r.id WHERE s.session_id=$1 AND s.user_id=$2 AND r.cancelled_at IS NULL AND r.starts_at<=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND r.ends_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))",
    );
    pub(crate) const DEVICE_CODE: Statement<'static> = Statement::common(
        "SELECT authorized_at,expires_at FROM oauth_device_codes WHERE user_code=$1",
    );
    pub(crate) const PEAK_CONCURRENCY: Statement<'static> = Statement::dialect(
        "WITH windows AS (SELECT greatest(starts_at,$2) AS start,least(ends_at,$3) AS finish FROM board_rentals r JOIN board_records b ON b.id=r.board_id WHERE r.user_id=$1 AND b.board_type=$4 AND cancelled_at IS NULL AND starts_at<$3 AND ends_at>$2),events AS (SELECT start AS at,1 AS delta FROM windows UNION ALL SELECT finish,-1 FROM windows),levels AS (SELECT sum(sum(delta)) OVER (ORDER BY at) AS concurrent FROM events GROUP BY at) SELECT coalesce(max(concurrent),0)::bigint FROM levels",
        "WITH windows AS (SELECT max(starts_at,$2) AS start,min(ends_at,$3) AS finish FROM board_rentals r JOIN board_records b ON b.id=r.board_id WHERE r.user_id=$1 AND b.board_type=$4 AND cancelled_at IS NULL AND starts_at<$3 AND ends_at>$2),events AS (SELECT start AS at,1 AS delta FROM windows UNION ALL SELECT finish,-1 FROM windows),levels AS (SELECT sum(sum(delta)) OVER (ORDER BY at) AS concurrent FROM events GROUP BY at) SELECT coalesce(max(concurrent),0) FROM levels",
    );
    pub(crate) const OWNED_JOBS: Statement<'static> = Statement::dialect(
        "SELECT session_id FROM session_history WHERE user_id=$1 AND session_id=ANY($2)",
        "SELECT session_id FROM session_history WHERE user_id=$1 AND session_id IN (SELECT value FROM json_each($2))",
    );
}
pub(crate) mod rentals {
    use ostool_service::persistence::query::Statement;
    pub(crate) const USER_PICKER: Statement<'static> = Statement::dialect(
        "SELECT jsonb_build_object('id',id,'username',username,'email',email,'display_name',display_name,'disabled',disabled) FROM users WHERE (NOT disabled AND strpos(lower(concat_ws(' ',username,email,display_name)),lower($1))>0) OR id=$2 ORDER BY (id=$2) DESC NULLS LAST,username LIMIT 51",
        "SELECT json_object('id',CASE WHEN id IS NOT NULL THEN substr(lower(hex(id)),1,8)||'-'||substr(lower(hex(id)),9,4)||'-'||substr(lower(hex(id)),13,4)||'-'||substr(lower(hex(id)),17,4)||'-'||substr(lower(hex(id)),21) END,'username',username,'email',email,'display_name',display_name,'disabled',json(CASE WHEN disabled THEN 'true' ELSE 'false' END)) FROM users WHERE (NOT disabled AND instr(lower(concat_ws(' ',username,email,display_name)),lower($1))>0) OR id=$2 ORDER BY (id=$2) DESC NULLS LAST,username LIMIT 51",
    );
    pub(crate) const RENTAL_DETAIL: Statement<'static> = Statement::dialect(
        "SELECT to_jsonb(item) FROM (SELECT r.*,CASE WHEN cancelled_at IS NOT NULL THEN 'cancelled' WHEN ends_at<=now() THEN 'expired' WHEN starts_at>now() THEN 'scheduled' ELSE 'active' END AS status FROM board_rentals r WHERE id=$1) item",
        "SELECT json_object('id',CASE WHEN id IS NOT NULL THEN substr(lower(hex(id)),1,8)||'-'||substr(lower(hex(id)),9,4)||'-'||substr(lower(hex(id)),13,4)||'-'||substr(lower(hex(id)),17,4)||'-'||substr(lower(hex(id)),21) END,'board_id',board_id,'user_id',CASE WHEN user_id IS NOT NULL THEN substr(lower(hex(user_id)),1,8)||'-'||substr(lower(hex(user_id)),9,4)||'-'||substr(lower(hex(user_id)),13,4)||'-'||substr(lower(hex(user_id)),17,4)||'-'||substr(lower(hex(user_id)),21) END,'source',source,'starts_at',starts_at,'ends_at',ends_at,'notes',notes,'cancelled_at',cancelled_at,'created_at',created_at,'released_at',released_at,'status',status) FROM (SELECT r.*,CASE WHEN cancelled_at IS NOT NULL THEN 'cancelled' WHEN ends_at<=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') THEN 'expired' WHEN starts_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') THEN 'scheduled' ELSE 'active' END AS status FROM board_rentals r WHERE id=$1) item",
    );
    pub(crate) const BOOKINGS: Statement<'static> = Statement::dialect(
        "SELECT jsonb_build_object('id',r.id,'board_id',r.board_id,'starts_at',r.starts_at,'ends_at',r.ends_at,'label',concat_ws(' · ',u.username,nullif(u.display_name,'')),'status','reserved') FROM board_rentals r JOIN users u ON u.id=r.user_id WHERE r.board_id=$1 AND r.cancelled_at IS NULL AND r.starts_at<$3 AND r.ends_at>$2 ORDER BY r.starts_at LIMIT 10001",
        "SELECT json_object('id',CASE WHEN r.id IS NOT NULL THEN substr(lower(hex(r.id)),1,8)||'-'||substr(lower(hex(r.id)),9,4)||'-'||substr(lower(hex(r.id)),13,4)||'-'||substr(lower(hex(r.id)),17,4)||'-'||substr(lower(hex(r.id)),21) END,'board_id',r.board_id,'starts_at',r.starts_at,'ends_at',r.ends_at,'label',concat_ws(' · ',u.username,nullif(u.display_name,'')),'status','reserved') FROM board_rentals r JOIN users u ON u.id=r.user_id WHERE r.board_id=$1 AND r.cancelled_at IS NULL AND r.starts_at<$3 AND r.ends_at>$2 ORDER BY r.starts_at LIMIT 10001",
    );
    pub(crate) const PENDING_REVIEW: Statement<'static> = Statement::dialect(
        "SELECT EXISTS(SELECT 1 FROM (SELECT * FROM rental_requests WHERE id=$1 FOR UPDATE) r WHERE status='pending' AND user_id=$2 AND board_id=$3 AND starts_at=$4 AND ends_at=$5)",
        "SELECT EXISTS(SELECT 1 FROM (SELECT * FROM rental_requests WHERE id=$1) r WHERE status='pending' AND user_id=$2 AND board_id=$3 AND starts_at=$4 AND ends_at=$5)",
    );
    pub(crate) const RENTAL_FOR_UPDATE: Statement<'static> = Statement::dialect(
        "SELECT board_id,user_id,cancelled_at,ends_at,source FROM board_rentals WHERE id=$1 FOR UPDATE",
        "SELECT board_id,user_id,cancelled_at,ends_at,source FROM board_rentals WHERE id=$1",
    );
    pub(crate) const USER_ENABLED: Statement<'static> =
        Statement::common("SELECT EXISTS(SELECT 1 FROM users WHERE id=$1 AND NOT disabled)");
    pub(crate) const OVERLAP: Statement<'static> = Statement::dialect(
        "SELECT EXISTS(SELECT 1 FROM board_rentals WHERE board_id=$1 AND cancelled_at IS NULL AND starts_at<$3 AND ends_at>$2 AND ($4::uuid IS NULL OR id<>$4))",
        "SELECT EXISTS(SELECT 1 FROM board_rentals WHERE board_id=$1 AND cancelled_at IS NULL AND starts_at<$3 AND ends_at>$2 AND ($4 IS NULL OR id<>$4))",
    );
    pub(crate) const EDIT_RENTAL: Statement<'static> =
        Statement::common("UPDATE board_rentals SET starts_at=$1,ends_at=$2,notes=$3 WHERE id=$4");
    pub(crate) const BOOK: Statement<'static> = Statement::common(
        "INSERT INTO board_rentals(id,board_id,user_id,starts_at,ends_at,notes) VALUES($1,$2,$3,$4,$5,$6)",
    );
    pub(crate) const APPROVE: Statement<'static> = Statement::dialect(
        "UPDATE rental_requests SET status='approved',reviewed_by=$2,reviewed_at=now(),decision_note=$3,rental_id=$4 WHERE id=$1",
        "UPDATE rental_requests SET status='approved',reviewed_by=$2,reviewed_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now'),decision_note=$3,rental_id=$4 WHERE id=$1",
    );
    pub(crate) const CANCEL: Statement<'static> = Statement::dialect(
        "UPDATE board_rentals SET cancelled_at=COALESCE(cancelled_at,now()) WHERE id=$1",
        "UPDATE board_rentals SET cancelled_at=COALESCE(cancelled_at,strftime('%Y-%m-%dT%H:%M:%f+00:00','now')) WHERE id=$1",
    );
    pub(crate) const ACTIVE_RENTALS: Statement<'static> = Statement::dialect(
        "SELECT r.id,r.board_id,r.ends_at FROM board_rentals r JOIN users u ON r.user_id=u.id WHERE r.user_id=$1 AND NOT u.disabled AND r.cancelled_at IS NULL AND r.starts_at<=now() AND r.ends_at>now()",
        "SELECT r.id,r.board_id,r.ends_at FROM board_rentals r JOIN users u ON r.user_id=u.id WHERE r.user_id=$1 AND NOT u.disabled AND r.cancelled_at IS NULL AND r.starts_at<=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND r.ends_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now')",
    );
    pub(crate) const BLOCKED_SESSIONS: Statement<'static> = Statement::common(
        "SELECT s.session_id FROM session_owners s JOIN users u ON u.id=s.user_id JOIN roles r ON r.id=u.role_id WHERE u.disabled OR NOT r.enabled",
    );
    pub(crate) const AUTHORIZED_SESSIONS: Statement<'static> = Statement::dialect(
        "SELECT s.session_id,r.ends_at FROM session_owners s JOIN users u ON u.id=s.user_id JOIN roles role ON role.id=u.role_id JOIN board_rentals r ON r.id=s.rental_id WHERE (u.is_admin OR 'board.use'=ANY(role.permissions)) AND (r.source<>'instant' OR u.is_admin OR 'board.instant'=ANY(role.permissions)) AND NOT u.disabled AND role.enabled AND r.cancelled_at IS NULL AND r.starts_at<=now() AND r.ends_at>now()",
        "SELECT s.session_id,r.ends_at FROM session_owners s JOIN users u ON u.id=s.user_id JOIN roles role ON role.id=u.role_id JOIN board_rentals r ON r.id=s.rental_id WHERE (u.is_admin OR 'board.use' IN (SELECT value FROM json_each(role.permissions))) AND (r.source<>'instant' OR u.is_admin OR 'board.instant' IN (SELECT value FROM json_each(role.permissions))) AND NOT u.disabled AND role.enabled AND r.cancelled_at IS NULL AND r.starts_at<=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND r.ends_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now')",
    );
    pub(crate) const NEXT_BOUNDARY: Statement<'static> = Statement::dialect(
        "SELECT min(boundary) FROM (SELECT starts_at AS boundary FROM board_rentals WHERE cancelled_at IS NULL AND starts_at>now() UNION ALL SELECT ends_at FROM board_rentals WHERE cancelled_at IS NULL AND ends_at>now()) t",
        "SELECT min(boundary) FROM (SELECT starts_at AS boundary FROM board_rentals WHERE cancelled_at IS NULL AND starts_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') UNION ALL SELECT ends_at FROM board_rentals WHERE cancelled_at IS NULL AND ends_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now')) t",
    );
    pub(crate) const HAS_FUTURE: Statement<'static> = Statement::dialect(
        "SELECT EXISTS(SELECT 1 FROM board_rentals WHERE board_id=$1 AND cancelled_at IS NULL AND ends_at>now())",
        "SELECT EXISTS(SELECT 1 FROM board_rentals WHERE board_id=$1 AND cancelled_at IS NULL AND ends_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))",
    );
    pub(crate) const CANCEL_FUTURE: Statement<'static> = Statement::dialect(
        "UPDATE board_rentals SET cancelled_at=now() WHERE board_id=$1 AND cancelled_at IS NULL AND ends_at>now()",
        "UPDATE board_rentals SET cancelled_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE board_id=$1 AND cancelled_at IS NULL AND ends_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now')",
    );
    pub(crate) const OWNERS: Statement<'static> = Statement::dialect(
        "SELECT s.session_id,s.user_id,u.username,s.rental_id,r.starts_at,r.ends_at FROM session_owners s LEFT JOIN users u ON u.id=s.user_id LEFT JOIN board_rentals r ON r.id=s.rental_id WHERE s.session_id=ANY($1)",
        "SELECT s.session_id,s.user_id,u.username,s.rental_id,r.starts_at,r.ends_at FROM session_owners s LEFT JOIN users u ON u.id=s.user_id LEFT JOIN board_rentals r ON r.id=s.rental_id WHERE s.session_id IN (SELECT value FROM json_each($1))",
    );
    pub(crate) const VALID_RENTAL: Statement<'static> = Statement::dialect(
        "SELECT r.ends_at FROM board_rentals r JOIN users u ON u.id=r.user_id JOIN roles role ON role.id=u.role_id WHERE r.id=$1 AND r.user_id=$2 AND r.board_id=$3 AND (u.is_admin OR 'board.use'=ANY(role.permissions)) AND (r.source<>'instant' OR u.is_admin OR 'board.instant'=ANY(role.permissions)) AND NOT u.disabled AND role.enabled AND r.cancelled_at IS NULL AND r.starts_at<=clock_timestamp() AND r.ends_at>clock_timestamp() FOR SHARE OF u,role,r",
        "SELECT r.ends_at FROM board_rentals r JOIN users u ON u.id=r.user_id JOIN roles role ON role.id=u.role_id WHERE r.id=$1 AND r.user_id=$2 AND r.board_id=$3 AND (u.is_admin OR 'board.use' IN (SELECT value FROM json_each(role.permissions))) AND (r.source<>'instant' OR u.is_admin OR 'board.instant' IN (SELECT value FROM json_each(role.permissions))) AND NOT u.disabled AND role.enabled AND r.cancelled_at IS NULL AND r.starts_at<=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND r.ends_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now')",
    );
    pub(crate) const ATTACH_HISTORY: Statement<'static> = Statement::dialect(
        "UPDATE session_history SET user_id=$2,username=$3,rental_id=$4,expires_at=LEAST(expires_at,COALESCE($5,expires_at)) WHERE session_id=$1 AND ended_at IS NULL",
        "UPDATE session_history SET user_id=$2,username=$3,rental_id=$4,expires_at=min(expires_at,COALESCE($5,expires_at)) WHERE session_id=$1 AND ended_at IS NULL",
    );
    pub(crate) const ASSIGN_SESSION: Statement<'static> = Statement::common(
        "INSERT INTO session_owners(session_id,user_id,rental_id) VALUES($1,$2,$3)",
    );
}
pub(crate) mod site {
    use ostool_service::persistence::query::Statement;
    #[cfg(test)]
    pub(crate) const REGISTER_DEVICE: Statement<'static> = Statement::common(
        "INSERT INTO device_connections(board_id,endpoint,token_ciphertext) VALUES($1,$2,$3)",
    );
    pub(crate) const INITIALIZE_SITE: Statement<'static> = Statement::common(
        "INSERT INTO site_settings(id,content) VALUES(1,$1) ON CONFLICT DO NOTHING",
    );
    pub(crate) const INITIALIZE_LEGAL: Statement<'static> = Statement::common(
        "INSERT INTO legal_document_versions(kind,version,title,body,content_hash) VALUES($1,1,$2,$3,$4) ON CONFLICT DO NOTHING",
    );
    pub(crate) const SITE: Statement<'static> = Statement::common(
        "SELECT s.*, (SELECT max(version) FROM legal_document_versions WHERE kind='terms') AS terms_version, (SELECT max(version) FROM legal_document_versions WHERE kind='privacy') AS privacy_version, (SELECT max(published_at) FROM legal_document_versions WHERE kind='terms') AS terms_published_at, (SELECT max(published_at) FROM legal_document_versions WHERE kind='privacy') AS privacy_published_at FROM site_settings s WHERE id=1",
    );
    pub(crate) const SITE_FOR_UPDATE: Statement<'static> = Statement::dialect(
        "SELECT revision,content FROM site_settings WHERE id=1 FOR UPDATE",
        "SELECT revision,content FROM site_settings WHERE id=1",
    );
    pub(crate) const PUBLISH: Statement<'static> = Statement::common(
        "INSERT INTO legal_document_versions(kind,version,title,body,content_hash,published_by) SELECT $1,max(version)+1,$2,$3,$4,$5 FROM legal_document_versions WHERE kind=$1",
    );
    pub(crate) const UPDATE_SITE: Statement<'static> = Statement::dialect(
        "UPDATE site_settings SET revision=revision+1,content=$1,updated_at=now(),updated_by=$2 WHERE id=1",
        "UPDATE site_settings SET revision=revision+1,content=$1,updated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now'),updated_by=$2 WHERE id=1",
    );
    pub(crate) const LEGAL_TEXT: Statement<'static> = Statement::common(
        "SELECT kind,version,title,body,content_hash,published_at FROM legal_document_versions WHERE kind=$1 AND version=$2",
    );
    pub(crate) const LEGAL_HISTORY: Statement<'static> = Statement::common(
        "SELECT kind,version,title,content_hash,published_at FROM (SELECT *,row_number() OVER(PARTITION BY kind ORDER BY version DESC) AS position FROM legal_document_versions) versions WHERE position<=100 ORDER BY published_at DESC,kind",
    );
    pub(crate) const DELIVERIES: Statement<'static> = Statement::dialect(
        "SELECT d.id,d.purpose,d.recipient_email,d.transport,d.status,d.error_code,d.created_at,d.completed_at,t.id AS active_challenge,t.expires_at FROM mail_deliveries d LEFT JOIN email_verification_tokens t ON t.id=d.challenge_id AND d.purpose='email:register' AND d.transport='development' AND t.purpose='email:register' AND t.consumed_at IS NULL AND t.invalidated_at IS NULL AND t.expires_at>now() ORDER BY d.created_at DESC,d.id LIMIT 100",
        "SELECT d.id,d.purpose,d.recipient_email,d.transport,d.status,d.error_code,d.created_at,d.completed_at,t.id AS active_challenge,t.expires_at FROM mail_deliveries d LEFT JOIN email_verification_tokens t ON t.id=d.challenge_id AND d.purpose='email:register' AND d.transport='development' AND t.purpose='email:register' AND t.consumed_at IS NULL AND t.invalidated_at IS NULL AND t.expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') ORDER BY d.created_at DESC,d.id LIMIT 100",
    );
    pub(crate) const LOCK_SITE: Statement<'static> = Statement::dialect(
        "SELECT id FROM site_settings WHERE id=1 FOR SHARE",
        "SELECT id FROM site_settings WHERE id=1",
    );
    pub(crate) const LATEST_VERSION: Statement<'static> =
        Statement::common("SELECT max(version) FROM legal_document_versions WHERE kind=$1");
    pub(crate) const REGISTER_USER: Statement<'static> = Statement::dialect(
        "INSERT INTO users(email,password_hash,display_name,email_verified_at,username) VALUES($1,$2,$3,CASE WHEN $4 THEN now() ELSE NULL END,$5) RETURNING id",
        "INSERT INTO users(email,password_hash,display_name,email_verified_at,username) VALUES($1,$2,$3,CASE WHEN $4 THEN strftime('%Y-%m-%dT%H:%M:%f+00:00','now') ELSE NULL END,$5) RETURNING id",
    );
    pub(crate) const RECORD_CONSENT: Statement<'static> = Statement::common(
        "INSERT INTO user_legal_acceptances(user_id,kind,version,ip_hash,user_agent_hash) VALUES($1,$2,$3,$4,$5)",
    );
    pub(crate) const ACCOUNT_SETTINGS: Statement<'static> = Statement::dialect(
        "SELECT payload FROM server_records WHERE name='account-settings' FOR UPDATE",
        "SELECT payload FROM server_records WHERE name='account-settings'",
    );
    pub(crate) const SAVE_ACCOUNT_SETTINGS: Statement<'static> = Statement::dialect(
        "UPDATE server_records SET payload=$1,updated_at=now() WHERE name='account-settings'",
        "UPDATE server_records SET payload=$1,updated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE name='account-settings'",
    );
}
pub(crate) mod roles {
    use ostool_service::persistence::query::Statement;
    pub(crate) const LIST_ROLES: Statement<'static> = Statement::common(
        "SELECT r.*,(SELECT count(*) FROM users u WHERE u.role_id=r.id) AS user_count FROM roles r ORDER BY builtin DESC,id",
    );
    pub(crate) const ADD_USER: Statement<'static> = Statement::common(
        "INSERT INTO users(email,display_name,password_hash,role_id,is_admin,disabled,username) SELECT $1,$2,$3,id,administrator,$5,$6 FROM roles WHERE id=$4 AND enabled RETURNING users.id",
    );
    pub(crate) const USERNAME: Statement<'static> =
        Statement::common("SELECT username,display_name FROM users WHERE id=$1");
    pub(crate) const ROLE_ADMIN: Statement<'static> =
        Statement::common("SELECT administrator FROM roles WHERE id=$1 AND enabled");
    pub(crate) const EDIT_USER: Statement<'static> = Statement::common(
        "UPDATE users SET email=$1,display_name=$2,role_id=$3,is_admin=$4,disabled=$5,password_hash=COALESCE($6,password_hash),username=$8 WHERE id=$7",
    );
    pub(crate) const USER_ACCESS: Statement<'static> = Statement::common(
        "SELECT r.permissions,r.allocation_policy,u.is_admin FROM users u JOIN roles r ON r.id=u.role_id WHERE u.id=$1",
    );
    pub(crate) const DISABLE_USER: Statement<'static> =
        Statement::common("UPDATE users SET disabled=$2 WHERE id=$1");
    pub(crate) const DELETE_USER: Statement<'static> =
        Statement::common("DELETE FROM users WHERE id=$1");
    pub(crate) const ROLE_ENABLED: Statement<'static> =
        Statement::common("SELECT enabled FROM roles WHERE id=$1");
    pub(crate) const ROLE_ACCESS: Statement<'static> =
        Statement::common("SELECT permissions,allocation_policy FROM roles WHERE id=$1");
    pub(crate) const ADMIN_COUNT: Statement<'static> = Statement::common(
        "SELECT count(*) FROM users u JOIN roles r ON r.id=u.role_id WHERE u.is_admin AND NOT u.disabled AND r.enabled",
    );
    pub(crate) const ADD_ROLE: Statement<'static> = Statement::common(
        "INSERT INTO roles(id,name,description,administrator,permissions,allocation_policy,code,enabled) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
    );
    pub(crate) const ROLE_FOR_UPDATE: Statement<'static> = Statement::dialect(
        "SELECT code,enabled,builtin,permissions,allocation_policy,revision FROM roles WHERE id=$1 FOR UPDATE",
        "SELECT code,enabled,builtin,permissions,allocation_policy,revision FROM roles WHERE id=$1",
    );
    pub(crate) const HAS_ROLE: Statement<'static> =
        Statement::common("SELECT EXISTS(SELECT 1 FROM users WHERE id=$1 AND role_id=$2)");
    pub(crate) const EDIT_ROLE: Statement<'static> = Statement::common(
        "UPDATE roles SET name=$1,description=$2,permissions=$3,allocation_policy=$4,enabled=$6 WHERE id=$5",
    );
    pub(crate) const DELETE_ROLE: Statement<'static> =
        Statement::common("DELETE FROM roles WHERE id=$1 AND NOT builtin");
}
pub(crate) mod audit {
    use ostool_service::persistence::query::Statement;
    pub(crate) const ACTIONS: Statement<'static> = Statement::common(
        "SELECT action,max(summary) AS label FROM audit_events GROUP BY action ORDER BY action",
    );
    pub(crate) const RESOURCES: Statement<'static> =
        Statement::common("SELECT DISTINCT resource FROM audit_events ORDER BY resource");
    pub(crate) const AUDIT_DETAIL: Statement<'static> =
        Statement::common("SELECT * FROM audit_events WHERE id=$1");
    pub(crate) const CLEANUP: Statement<'static> =
        Statement::common("DELETE FROM audit_events WHERE created_at<$1 AND result<>'pending'");
    pub(crate) const START_EVENT: Statement<'static> = Statement::common(
        "INSERT INTO audit_events(id,request_id,actor_id,actor_name,actor_kind,source,action,summary,resource,target_id,method,route,ip,user_agent,result,details) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,'pending',$15)",
    );
    pub(crate) const FINISH_EVENT: Statement<'static> = Statement::dialect(
        "UPDATE audit_events SET finished_at=now(),actor_id=$2,actor_name=$3,actor_kind=$4,result=$5,status_code=$6,duration_ms=$7,details=COALESCE($8::jsonb,details),target_id=COALESCE($8::jsonb->>'created_id',target_id) WHERE id=$1",
        "UPDATE audit_events SET finished_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now'),actor_id=$2,actor_name=$3,actor_kind=$4,result=$5,status_code=$6,duration_ms=$7,details=COALESCE($8,details),target_id=COALESCE($8->>'created_id',target_id) WHERE id=$1",
    );
    pub(crate) const HEALTH: Statement<'static> = Statement::common("SELECT 1");
    pub(crate) const DASHBOARD: Statement<'static> = Statement::dialect(
        "SELECT (SELECT count(*) FROM dtb_records) AS dtbs, (SELECT count(*) FROM rental_requests WHERE $1 AND status='pending') AS pending_requests, audits.*, accounts.*, rentals.* FROM ( SELECT count(*) AS recent_audits, count(*) FILTER (WHERE result IN ('failed','denied')) AS recent_failures FROM audit_events WHERE created_at > now() - interval '24 hours' ) audits CROSS JOIN ( SELECT count(*) AS users, count(*) FILTER (WHERE NOT disabled) AS enabled_users FROM users WHERE $1 ) accounts CROSS JOIN ( SELECT count(*) FILTER (WHERE cancelled_at IS NULL AND starts_at <= now() AND ends_at > now()) AS active_rentals, count(*) FILTER (WHERE cancelled_at IS NULL AND starts_at > now()) AS scheduled_rentals, count(*) FILTER (WHERE cancelled_at IS NOT NULL) AS cancelled_rentals FROM board_rentals WHERE $1 ) rentals",
        "SELECT (SELECT count(*) FROM dtb_records) AS dtbs, (SELECT count(*) FROM rental_requests WHERE $1 AND status='pending') AS pending_requests, audits.*, accounts.*, rentals.* FROM ( SELECT count(*) AS recent_audits, count(*) FILTER (WHERE result IN ('failed','denied')) AS recent_failures FROM audit_events WHERE created_at > strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-24 hours') ) audits CROSS JOIN ( SELECT count(*) AS users, count(*) FILTER (WHERE NOT disabled) AS enabled_users FROM users WHERE $1 ) accounts CROSS JOIN ( SELECT count(*) FILTER (WHERE cancelled_at IS NULL AND starts_at <= strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND ends_at > strftime('%Y-%m-%dT%H:%M:%f+00:00','now')) AS active_rentals, count(*) FILTER (WHERE cancelled_at IS NULL AND starts_at > strftime('%Y-%m-%dT%H:%M:%f+00:00','now')) AS scheduled_rentals, count(*) FILTER (WHERE cancelled_at IS NOT NULL) AS cancelled_rentals FROM board_rentals WHERE $1 ) rentals",
    );
}
pub(crate) mod devices {
    use ostool_service::persistence::query::Statement;
    pub(crate) const CONNECTED_DEVICES: Statement<'static> = Statement::dialect(
        "SELECT d.board_id,d.updated_at FROM device_connections d JOIN board_records b ON b.id=d.board_id WHERE COALESCE((b.payload->>'disabled')::boolean,false)=false ORDER BY d.board_id LIMIT 4096",
        "SELECT d.board_id,d.updated_at FROM device_connections d JOIN board_records b ON b.id=d.board_id WHERE COALESCE((b.payload->>'disabled'),false)=false ORDER BY d.board_id LIMIT 4096",
    );
    pub(crate) const CONNECTION_INFO: Statement<'static> =
        Statement::common("SELECT endpoint,ca_pem FROM device_connections WHERE board_id=$1");
    pub(crate) const OTHER_CONNECTIONS: Statement<'static> =
        Statement::common("SELECT count(*) FROM device_connections WHERE board_id<>$1");
    pub(crate) const TOKEN: Statement<'static> =
        Statement::common("SELECT token_ciphertext FROM device_connections WHERE board_id=$1");
    pub(crate) const UPSERT_CONNECTION: Statement<'static> = Statement::dialect(
        "INSERT INTO device_connections(board_id,endpoint,ca_pem,token_ciphertext) VALUES($1,$2,$3,$4) ON CONFLICT(board_id) DO UPDATE SET endpoint=excluded.endpoint,ca_pem=excluded.ca_pem,token_ciphertext=excluded.token_ciphertext,updated_at=now()",
        "INSERT INTO device_connections(board_id,endpoint,ca_pem,token_ciphertext) VALUES($1,$2,$3,$4) ON CONFLICT(board_id) DO UPDATE SET endpoint=excluded.endpoint,ca_pem=excluded.ca_pem,token_ciphertext=excluded.token_ciphertext,updated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now')",
    );
    pub(crate) const DELETE_CONNECTION: Statement<'static> =
        Statement::common("DELETE FROM device_connections WHERE board_id=$1");
    pub(crate) const CONNECTION: Statement<'static> = Statement::common(
        "SELECT endpoint,ca_pem,token_ciphertext FROM device_connections WHERE board_id=$1",
    );
    pub(crate) const PRUNE_GRANTS: Statement<'static> = Statement::dialect(
        "DELETE FROM device_file_grants WHERE expires_at<=now()",
        "DELETE FROM device_file_grants WHERE expires_at<=strftime('%Y-%m-%dT%H:%M:%f+00:00','now')",
    );
    pub(crate) const GRANT_FILE: Statement<'static> = Statement::dialect(
        "INSERT INTO device_file_grants(token_hash,file_id,expires_at) VALUES($1,$2,now()+interval '60 seconds')",
        "INSERT INTO device_file_grants(token_hash,file_id,expires_at) VALUES($1,$2,strftime('%Y-%m-%dT%H:%M:%f+00:00','now','+60 seconds'))",
    );
    pub(crate) const VERIFY_FILE: Statement<'static> = Statement::dialect(
        "SELECT f.session_id FROM device_file_grants g JOIN session_files f ON f.id=g.file_id WHERE g.file_id=$1 AND g.token_hash=$2 AND g.expires_at>now() AND (NOT $3 OR EXISTS(SELECT 1 FROM session_owners o JOIN users u ON u.id=o.user_id JOIN roles r ON r.id=u.role_id LEFT JOIN board_rentals b ON b.id=o.rental_id WHERE o.session_id=f.session_id AND NOT u.disabled AND r.enabled AND (u.is_admin OR (b.cancelled_at IS NULL AND b.starts_at<=now() AND b.ends_at>now() AND 'board.use'=ANY(r.permissions)))))",
        "SELECT f.session_id FROM device_file_grants g JOIN session_files f ON f.id=g.file_id WHERE g.file_id=$1 AND g.token_hash=$2 AND g.expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND (NOT $3 OR EXISTS(SELECT 1 FROM session_owners o JOIN users u ON u.id=o.user_id JOIN roles r ON r.id=u.role_id LEFT JOIN board_rentals b ON b.id=o.rental_id WHERE o.session_id=f.session_id AND NOT u.disabled AND r.enabled AND (u.is_admin OR (b.cancelled_at IS NULL AND b.starts_at<=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND b.ends_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND 'board.use' IN (SELECT value FROM json_each(r.permissions))))))",
    );
}
pub(crate) mod files {
    use ostool_service::persistence::query::Statement;
    pub(crate) const ACTIVE_LOGIN: Statement<'static> = Statement::dialect(
        "SELECT EXISTS(SELECT 1 FROM oauth_sessions s JOIN users u ON u.id=s.user_id WHERE s.family_id=(SELECT family_id FROM oauth_sessions WHERE id=$1) AND s.revoked_at IS NULL AND s.access_expires_at>clock_timestamp() AND s.absolute_expires_at>clock_timestamp() AND s.last_seen_at>clock_timestamp()-interval '1 day' AND s.security_version=u.security_version AND u.id=$2 AND u.security_version=$3 AND NOT u.disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=u.role_id AND r.enabled))",
        "SELECT EXISTS(SELECT 1 FROM oauth_sessions s JOIN users u ON u.id=s.user_id WHERE s.family_id=(SELECT family_id FROM oauth_sessions WHERE id=$1) AND s.revoked_at IS NULL AND s.access_expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND s.absolute_expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND s.last_seen_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-1 day') AND s.security_version=u.security_version AND u.id=$2 AND u.security_version=$3 AND NOT u.disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=u.role_id AND r.enabled))",
    );
    pub(crate) const ACTIVE_TOKEN: Statement<'static> = Statement::dialect(
        "SELECT EXISTS(SELECT 1 FROM personal_access_tokens p JOIN users u ON u.id=p.user_id WHERE p.token_hash=$1 AND (p.expires_at IS NULL OR p.expires_at>clock_timestamp()) AND u.id=$2 AND u.security_version=$3 AND NOT u.disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=u.role_id AND r.enabled))",
        "SELECT EXISTS(SELECT 1 FROM personal_access_tokens p JOIN users u ON u.id=p.user_id WHERE p.token_hash=$1 AND (p.expires_at IS NULL OR p.expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now')) AND u.id=$2 AND u.security_version=$3 AND NOT u.disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=u.role_id AND r.enabled))",
    );
}
pub(crate) mod credentials {
    use ostool_service::persistence::query::Statement;
    pub(crate) const EMAIL_TAKEN: Statement<'static> =
        Statement::common("SELECT EXISTS(SELECT 1 FROM users WHERE email=$1)");
    pub(crate) const CREATE_USER: Statement<'static> = Statement::common(
        "INSERT INTO users (email, password_hash, display_name, is_admin, role_id, username) VALUES ($1,$2,$3,$4,CASE WHEN $4 THEN 'admin' ELSE 'member' END,$5) RETURNING id,username,email,display_name,is_admin,security_version",
    );
    pub(crate) const USER_BY_EMAIL: Statement<'static> = Statement::common(
        "SELECT id,username,email,display_name,is_admin,security_version FROM users WHERE email=$1 AND disabled=false AND EXISTS(SELECT 1 FROM roles r WHERE r.id=users.role_id AND r.enabled)",
    );
    pub(crate) const USER_BY_ID: Statement<'static> = Statement::common(
        "SELECT id,username,email,display_name,is_admin,security_version FROM users WHERE id=$1 AND disabled=false AND EXISTS(SELECT 1 FROM roles r WHERE r.id=users.role_id AND r.enabled)",
    );
    pub(crate) const FIND_LOGIN: Statement<'static> =
        Statement::common("SELECT id FROM users WHERE email=$1 OR lower(username)=$1");
    pub(crate) const LOGIN_USER: Statement<'static> = Statement::common(
        "SELECT id,username,email,display_name,is_admin,security_version,password_hash FROM users WHERE (email=$1 OR lower(username)=$1) AND NOT disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=users.role_id AND r.enabled)",
    );
    pub(crate) const LOCK_LOGIN: Statement<'static> = Statement::dialect(
        "SELECT id FROM users WHERE id=$1 AND security_version=$2 AND NOT disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=users.role_id AND r.enabled) FOR UPDATE",
        "SELECT id FROM users WHERE id=$1 AND security_version=$2 AND NOT disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=users.role_id AND r.enabled)",
    );
    pub(crate) const REVOKE_CLIENT: Statement<'static> = Statement::dialect(
        "UPDATE oauth_sessions SET revoked_at=now() WHERE id IN (SELECT id FROM oauth_sessions WHERE user_id=$1 AND client_id=$2 AND revoked_at IS NULL AND refresh_expires_at>now() ORDER BY created_at DESC,id OFFSET $3)",
        "UPDATE oauth_sessions SET revoked_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id IN (SELECT id FROM oauth_sessions WHERE user_id=$1 AND client_id=$2 AND revoked_at IS NULL AND refresh_expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') ORDER BY created_at DESC,id LIMIT -1 OFFSET $3)",
    );
    pub(crate) const ISSUE_GRANT: Statement<'static> = Statement::common(
        "INSERT INTO oauth_sessions(user_id,client_id,scope,access_token_hash,refresh_token_hash,access_expires_at,refresh_expires_at,absolute_expires_at,security_version) VALUES($1,$2,$3,$4,$5,$6,$7,$7,$8) RETURNING id",
    );
    pub(crate) const CREDENTIAL: Statement<'static> = Statement::dialect(
        "SELECT u.id,u.username,u.email,u.display_name,u.is_admin,u.security_version,s.id AS session_id,s.client_id,s.scope,s.step_up_until FROM oauth_sessions s JOIN users u ON u.id=s.user_id WHERE s.access_token_hash=$1 AND s.revoked_at IS NULL AND s.access_expires_at>now() AND s.absolute_expires_at>now() AND s.last_seen_at>now()-interval '1 day' AND s.security_version=u.security_version AND NOT u.disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=u.role_id AND r.enabled) UNION ALL SELECT u.id,u.username,u.email,u.display_name,u.is_admin,u.security_version,NULL::uuid,'pat','board:operate',NULL::timestamptz FROM personal_access_tokens p JOIN users u ON u.id=p.user_id WHERE p.token_hash=$1 AND (p.expires_at IS NULL OR p.expires_at>now()) AND NOT u.disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=u.role_id AND r.enabled) LIMIT 1",
        "SELECT u.id,u.username,u.email,u.display_name,u.is_admin,u.security_version,s.id AS session_id,s.client_id,s.scope,s.step_up_until FROM oauth_sessions s JOIN users u ON u.id=s.user_id WHERE s.access_token_hash=$1 AND s.revoked_at IS NULL AND s.access_expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND s.absolute_expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND s.last_seen_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-1 day') AND s.security_version=u.security_version AND NOT u.disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=u.role_id AND r.enabled) UNION ALL SELECT u.id,u.username,u.email,u.display_name,u.is_admin,u.security_version,NULL,'pat','board:operate',NULL FROM personal_access_tokens p JOIN users u ON u.id=p.user_id WHERE p.token_hash=$1 AND (p.expires_at IS NULL OR p.expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now')) AND NOT u.disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=u.role_id AND r.enabled) LIMIT 1",
    );
    pub(crate) const TOUCH_LOGIN: Statement<'static> = Statement::dialect(
        "UPDATE oauth_sessions SET last_seen_at=now() WHERE id=$1 AND last_seen_at<now()-interval '1 minute'",
        "UPDATE oauth_sessions SET last_seen_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=$1 AND last_seen_at<strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-1 minute')",
    );
    pub(crate) const TOUCH_PAT: Statement<'static> = Statement::dialect(
        "UPDATE personal_access_tokens SET last_used_at=now() WHERE token_hash=$1 AND (last_used_at IS NULL OR last_used_at<now()-interval '1 minute')",
        "UPDATE personal_access_tokens SET last_used_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE token_hash=$1 AND (last_used_at IS NULL OR last_used_at<strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-1 minute'))",
    );
    pub(crate) const VALID_GRANT: Statement<'static> = Statement::dialect(
        "SELECT EXISTS(SELECT 1 FROM oauth_sessions s JOIN users u ON u.id=s.user_id WHERE s.family_id=(SELECT family_id FROM oauth_sessions WHERE id=$1) AND s.revoked_at IS NULL AND s.access_expires_at>now() AND s.absolute_expires_at>now() AND s.last_seen_at>now()-interval '1 day' AND s.security_version=u.security_version AND NOT u.disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=u.role_id AND r.enabled))",
        "SELECT EXISTS(SELECT 1 FROM oauth_sessions s JOIN users u ON u.id=s.user_id WHERE s.family_id=(SELECT family_id FROM oauth_sessions WHERE id=$1) AND s.revoked_at IS NULL AND s.access_expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND s.absolute_expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND s.last_seen_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-1 day') AND s.security_version=u.security_version AND NOT u.disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=u.role_id AND r.enabled))",
    );
    pub(crate) const VALID_PAT: Statement<'static> = Statement::dialect(
        "SELECT EXISTS(SELECT 1 FROM personal_access_tokens p JOIN users u ON u.id=p.user_id WHERE p.token_hash=$1 AND (p.expires_at IS NULL OR p.expires_at>now()) AND NOT u.disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=u.role_id AND r.enabled))",
        "SELECT EXISTS(SELECT 1 FROM personal_access_tokens p JOIN users u ON u.id=p.user_id WHERE p.token_hash=$1 AND (p.expires_at IS NULL OR p.expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now')) AND NOT u.disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=u.role_id AND r.enabled))",
    );
    pub(crate) const CREATE_TOKEN: Statement<'static> = Statement::common(
        "INSERT INTO personal_access_tokens (user_id,token_hash,name,expires_at) VALUES ($1,$2,$3,$4) RETURNING id",
    );
    pub(crate) const DELETE_TOKEN: Statement<'static> =
        Statement::common("DELETE FROM personal_access_tokens WHERE id=$1 AND user_id=$2");
    pub(crate) const REFRESH_OWNER: Statement<'static> =
        Statement::common("SELECT user_id FROM oauth_sessions WHERE refresh_token_hash=$1");
    pub(crate) const ACTIVE_USER: Statement<'static> = Statement::dialect(
        "SELECT id FROM users WHERE id=$1 AND NOT disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=users.role_id AND r.enabled) FOR UPDATE",
        "SELECT id FROM users WHERE id=$1 AND NOT disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=users.role_id AND r.enabled)",
    );
    pub(crate) const REFRESH_SESSION: Statement<'static> = Statement::dialect(
        "SELECT s.*,u.username,u.email,u.display_name,u.is_admin,u.security_version AS current_version FROM oauth_sessions s JOIN users u ON u.id=s.user_id WHERE s.refresh_token_hash=$1 AND NOT u.disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=u.role_id AND r.enabled) FOR UPDATE OF s",
        "SELECT s.*,u.username,u.email,u.display_name,u.is_admin,u.security_version AS current_version FROM oauth_sessions s JOIN users u ON u.id=s.user_id WHERE s.refresh_token_hash=$1 AND NOT u.disabled AND EXISTS(SELECT 1 FROM roles r WHERE r.id=u.role_id AND r.enabled)",
    );
    pub(crate) const REVOKE: Statement<'static> = Statement::dialect(
        "UPDATE oauth_sessions SET revoked_at=now() WHERE id=$1",
        "UPDATE oauth_sessions SET revoked_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=$1",
    );
    pub(crate) const ROTATE: Statement<'static> = Statement::common(
        "INSERT INTO oauth_sessions(user_id,client_id,scope,access_token_hash,refresh_token_hash,access_expires_at,refresh_expires_at,absolute_expires_at,family_id,security_version,ip,user_agent,step_up_until,created_at) SELECT user_id,client_id,scope,$1,$2,$3,absolute_expires_at,absolute_expires_at,family_id,security_version,ip,user_agent,step_up_until,created_at FROM oauth_sessions WHERE id=$4 RETURNING id",
    );
    pub(crate) const SET_REFRESHED: Statement<'static> = Statement::dialect(
        "UPDATE oauth_sessions SET last_refreshed_at=now() WHERE id=$1",
        "UPDATE oauth_sessions SET last_refreshed_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=$1",
    );
    pub(crate) const REVOKE_FAMILY: Statement<'static> = Statement::dialect(
        "UPDATE oauth_sessions SET revoked_at=now() WHERE user_id=$1 AND family_id=$2 AND revoked_at IS NULL",
        "UPDATE oauth_sessions SET revoked_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE user_id=$1 AND family_id=$2 AND revoked_at IS NULL",
    );
    pub(crate) const REFRESH_FAMILY: Statement<'static> = Statement::dialect(
        "SELECT s.user_id,s.family_id FROM oauth_sessions s JOIN users u ON u.id=s.user_id WHERE s.refresh_token_hash=$1 FOR UPDATE OF u",
        "SELECT s.user_id,s.family_id FROM oauth_sessions s JOIN users u ON u.id=s.user_id WHERE s.refresh_token_hash=$1",
    );
    pub(crate) const TOKEN_USER: Statement<'static> =
        Statement::common("SELECT user_id FROM oauth_sessions WHERE refresh_token_hash=$1");
    pub(crate) const CREATE_DEVICE_CODE: Statement<'static> = Statement::common(
        "INSERT INTO oauth_device_codes (device_code_hash,user_code,client_id,scope,expires_at,interval_secs) VALUES ($1,$2,$3,$4,$5,5)",
    );
    pub(crate) const AUTHORIZE_DEVICE: Statement<'static> = Statement::dialect(
        "UPDATE oauth_device_codes SET user_id=$1, authorized_at=now() WHERE user_code=$2 AND authorized_at IS NULL AND denied_at IS NULL AND expires_at > now()",
        "UPDATE oauth_device_codes SET user_id=$1, authorized_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE user_code=$2 AND authorized_at IS NULL AND denied_at IS NULL AND expires_at > strftime('%Y-%m-%dT%H:%M:%f+00:00','now')",
    );
    pub(crate) const POLL_DEVICE: Statement<'static> = Statement::common(
        "SELECT d.*,u.id as uid,u.username,u.email,u.display_name,u.is_admin,u.security_version FROM oauth_device_codes d LEFT JOIN users u ON u.id=d.user_id WHERE d.device_code_hash=$1",
    );
    pub(crate) const CONSUME_DEVICE: Statement<'static> = Statement::dialect(
        "UPDATE oauth_device_codes SET consumed_at=now() WHERE device_code_hash=$1 AND consumed_at IS NULL",
        "UPDATE oauth_device_codes SET consumed_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE device_code_hash=$1 AND consumed_at IS NULL",
    );
}
pub(crate) mod mail {
    use ostool_service::persistence::query::Statement;
    pub(crate) const EMAIL_TAKEN: Statement<'static> =
        Statement::common("SELECT EXISTS(SELECT 1 FROM users WHERE email=$1)");
    pub(crate) const PROOF_COUNT: Statement<'static> = Statement::dialect(
        "SELECT (SELECT count(*) FROM email_verification_tokens WHERE consumed_at IS NULL AND invalidated_at IS NULL AND expires_at>now())+(SELECT count(*) FROM password_reset_tokens WHERE consumed_at IS NULL AND invalidated_at IS NULL AND expires_at>now())",
        "SELECT (SELECT count(*) FROM email_verification_tokens WHERE consumed_at IS NULL AND invalidated_at IS NULL AND expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))+(SELECT count(*) FROM password_reset_tokens WHERE consumed_at IS NULL AND invalidated_at IS NULL AND expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))",
    );
    pub(crate) fn invalidate_old(table: &str) -> Statement<'static> {
        match table {
            "email_verification_tokens" => Statement::dialect(
                "UPDATE email_verification_tokens SET invalidated_at=now() WHERE purpose=$1 AND email_hash=$2 AND consumed_at IS NULL AND invalidated_at IS NULL",
                "UPDATE email_verification_tokens SET invalidated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE purpose=$1 AND email_hash=$2 AND consumed_at IS NULL AND invalidated_at IS NULL",
            ),
            "password_reset_tokens" => Statement::dialect(
                "UPDATE password_reset_tokens SET invalidated_at=now() WHERE purpose=$1 AND email_hash=$2 AND consumed_at IS NULL AND invalidated_at IS NULL",
                "UPDATE password_reset_tokens SET invalidated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE purpose=$1 AND email_hash=$2 AND consumed_at IS NULL AND invalidated_at IS NULL",
            ),
            _ => unreachable!("invalid validation table"),
        }
    }
    pub(crate) fn create_proof(table: &str) -> Statement<'static> {
        match table {
            "email_verification_tokens" => Statement::dialect(
                "INSERT INTO email_verification_tokens(id,purpose,user_id,email_hash,code_hash,security_version,request_ip_hash,expires_at) VALUES($1,$2,$3,$4,$5,$6,$7,now()+make_interval(secs=>$8::double precision)) RETURNING expires_at",
                "INSERT INTO email_verification_tokens(id,purpose,user_id,email_hash,code_hash,security_version,request_ip_hash,expires_at) VALUES($1,$2,$3,$4,$5,$6,$7,strftime('%Y-%m-%dT%H:%M:%f+00:00','now',$8||' seconds')) RETURNING expires_at",
            ),
            "password_reset_tokens" => Statement::dialect(
                "INSERT INTO password_reset_tokens(id,purpose,user_id,email_hash,code_hash,security_version,request_ip_hash,expires_at) VALUES($1,$2,$3,$4,$5,$6,$7,now()+make_interval(secs=>$8::double precision)) RETURNING expires_at",
                "INSERT INTO password_reset_tokens(id,purpose,user_id,email_hash,code_hash,security_version,request_ip_hash,expires_at) VALUES($1,$2,$3,$4,$5,$6,$7,strftime('%Y-%m-%dT%H:%M:%f+00:00','now',$8||' seconds')) RETURNING expires_at",
            ),
            _ => unreachable!("invalid validation table"),
        }
    }
    pub(crate) const MAIL_START: Statement<'static> = Statement::dialect(
        "INSERT INTO mail_deliveries(challenge_id,user_id,purpose,recipient_email,recipient_hash,transport,status,completed_at) VALUES($1,$2,$3,$4,$5,$6,$7,CASE WHEN $8 THEN now() ELSE NULL END) RETURNING id",
        "INSERT INTO mail_deliveries(challenge_id,user_id,purpose,recipient_email,recipient_hash,transport,status,completed_at) VALUES($1,$2,$3,$4,$5,$6,$7,CASE WHEN $8 THEN strftime('%Y-%m-%dT%H:%M:%f+00:00','now') ELSE NULL END) RETURNING id",
    );
    pub(crate) fn invalidate_proof(table: &str) -> Statement<'static> {
        match table {
            "email_verification_tokens" => Statement::dialect(
                "UPDATE email_verification_tokens SET invalidated_at=now() WHERE id=$1",
                "UPDATE email_verification_tokens SET invalidated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=$1",
            ),
            "password_reset_tokens" => Statement::dialect(
                "UPDATE password_reset_tokens SET invalidated_at=now() WHERE id=$1",
                "UPDATE password_reset_tokens SET invalidated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=$1",
            ),
            _ => unreachable!("invalid validation table"),
        }
    }
    pub(crate) const EMAIL_SENT: Statement<'static> = Statement::dialect(
        "UPDATE email_verification_tokens SET sent_at=now() WHERE id=$1",
        "UPDATE email_verification_tokens SET sent_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=$1",
    );
    pub(crate) const MAIL_FINISH: Statement<'static> = Statement::dialect(
        "UPDATE mail_deliveries SET status=$2,error_code=$3,completed_at=now() WHERE id=$1",
        "UPDATE mail_deliveries SET status=$2,error_code=$3,completed_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=$1",
    );
    pub(crate) fn mark_sent(table: &str) -> Statement<'static> {
        match table {
            "email_verification_tokens" => Statement::dialect(
                "UPDATE email_verification_tokens SET sent_at=CASE WHEN $2 THEN now() ELSE sent_at END,invalidated_at=CASE WHEN NOT $2 THEN now() ELSE invalidated_at END WHERE id=$1",
                "UPDATE email_verification_tokens SET sent_at=CASE WHEN $2 THEN strftime('%Y-%m-%dT%H:%M:%f+00:00','now') ELSE sent_at END,invalidated_at=CASE WHEN NOT $2 THEN strftime('%Y-%m-%dT%H:%M:%f+00:00','now') ELSE invalidated_at END WHERE id=$1",
            ),
            "password_reset_tokens" => Statement::dialect(
                "UPDATE password_reset_tokens SET sent_at=CASE WHEN $2 THEN now() ELSE sent_at END,invalidated_at=CASE WHEN NOT $2 THEN now() ELSE invalidated_at END WHERE id=$1",
                "UPDATE password_reset_tokens SET sent_at=CASE WHEN $2 THEN strftime('%Y-%m-%dT%H:%M:%f+00:00','now') ELSE sent_at END,invalidated_at=CASE WHEN NOT $2 THEN strftime('%Y-%m-%dT%H:%M:%f+00:00','now') ELSE invalidated_at END WHERE id=$1",
            ),
            _ => unreachable!("invalid validation table"),
        }
    }
    pub(crate) const CONSUME_REGISTRATION: Statement<'static> = Statement::dialect(
        "UPDATE email_verification_tokens SET consumed_at=clock_timestamp() WHERE id=$1 AND purpose='email:register' AND email_hash=$2 AND code_hash=$3 AND consumed_at IS NULL AND invalidated_at IS NULL AND expires_at>clock_timestamp() AND attempts<$4",
        "UPDATE email_verification_tokens SET consumed_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=$1 AND purpose='email:register' AND email_hash=$2 AND code_hash=$3 AND consumed_at IS NULL AND invalidated_at IS NULL AND expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND attempts<$4",
    );
    pub(crate) fn proof_for_update(table: &str) -> Statement<'static> {
        match table {
            "email_verification_tokens" => Statement::dialect(
                "SELECT * FROM email_verification_tokens WHERE id=$1 FOR UPDATE",
                "SELECT * FROM email_verification_tokens WHERE id=$1",
            ),
            "password_reset_tokens" => Statement::dialect(
                "SELECT * FROM password_reset_tokens WHERE id=$1 FOR UPDATE",
                "SELECT * FROM password_reset_tokens WHERE id=$1",
            ),
            _ => unreachable!("invalid validation table"),
        }
    }
    pub(crate) fn check_proof(table: &str) -> Statement<'static> {
        match table {
            "email_verification_tokens" => Statement::dialect(
                "UPDATE email_verification_tokens SET attempts=LEAST(attempts+CASE WHEN $2 THEN 0 ELSE 1 END,5),consumed_at=CASE WHEN $2 AND $4 THEN now() ELSE consumed_at END,invalidated_at=CASE WHEN NOT $2 AND attempts+1 >= $3 THEN COALESCE(invalidated_at,now()) ELSE invalidated_at END WHERE id=$1",
                "UPDATE email_verification_tokens SET attempts=min(attempts+CASE WHEN $2 THEN 0 ELSE 1 END,5),consumed_at=CASE WHEN $2 AND $4 THEN strftime('%Y-%m-%dT%H:%M:%f+00:00','now') ELSE consumed_at END,invalidated_at=CASE WHEN NOT $2 AND attempts+1 >= $3 THEN COALESCE(invalidated_at,strftime('%Y-%m-%dT%H:%M:%f+00:00','now')) ELSE invalidated_at END WHERE id=$1",
            ),
            "password_reset_tokens" => Statement::dialect(
                "UPDATE password_reset_tokens SET attempts=LEAST(attempts+CASE WHEN $2 THEN 0 ELSE 1 END,5),consumed_at=CASE WHEN $2 AND $4 THEN now() ELSE consumed_at END,invalidated_at=CASE WHEN NOT $2 AND attempts+1 >= $3 THEN COALESCE(invalidated_at,now()) ELSE invalidated_at END WHERE id=$1",
                "UPDATE password_reset_tokens SET attempts=min(attempts+CASE WHEN $2 THEN 0 ELSE 1 END,5),consumed_at=CASE WHEN $2 AND $4 THEN strftime('%Y-%m-%dT%H:%M:%f+00:00','now') ELSE consumed_at END,invalidated_at=CASE WHEN NOT $2 AND attempts+1 >= $3 THEN COALESCE(invalidated_at,strftime('%Y-%m-%dT%H:%M:%f+00:00','now')) ELSE invalidated_at END WHERE id=$1",
            ),
            _ => unreachable!("invalid validation table"),
        }
    }
    pub(crate) const VALIDATE_USER: Statement<'static> = Statement::dialect(
        "SELECT NOT disabled AND security_version=$2 FROM users WHERE id=$1 FOR UPDATE",
        "SELECT NOT disabled AND security_version=$2 FROM users WHERE id=$1",
    );
    pub(crate) const CONSUME_RESET: Statement<'static> = Statement::dialect(
        "UPDATE password_reset_tokens SET consumed_at=now() WHERE id=$1 AND user_id=$2 AND purpose='email:reset' AND code_hash=$3 AND security_version=$4 AND consumed_at IS NULL AND invalidated_at IS NULL AND expires_at>clock_timestamp() AND attempts<$5",
        "UPDATE password_reset_tokens SET consumed_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=$1 AND user_id=$2 AND purpose='email:reset' AND code_hash=$3 AND security_version=$4 AND consumed_at IS NULL AND invalidated_at IS NULL AND expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND attempts<$5",
    );
    pub(crate) const RESET_PASSWORD: Statement<'static> = Statement::common(
        "UPDATE users SET password_hash=$2 WHERE id=$1 AND NOT disabled AND security_version=$3",
    );
    pub(crate) const VERIFY_EMAIL: Statement<'static> = Statement::dialect(
        "UPDATE users SET email_verified_at=now() WHERE id=$1 AND email=$2 AND NOT disabled",
        "UPDATE users SET email_verified_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE id=$1 AND email=$2 AND NOT disabled",
    );
}
pub(crate) mod mfa {
    use ostool_service::persistence::query::Statement;
    pub(crate) const HAS_MFA: Statement<'static> =
        Statement::common("SELECT EXISTS(SELECT 1 FROM mfa_credentials WHERE user_id=$1)");
    pub(crate) const MFA_FOR_UPDATE: Statement<'static> = Statement::dialect(
        "SELECT secret_ciphertext,last_step,recovery_hashes FROM mfa_credentials WHERE user_id=$1 FOR UPDATE",
        "SELECT secret_ciphertext,last_step,recovery_hashes FROM mfa_credentials WHERE user_id=$1",
    );
    pub(crate) const ADVANCE_STEP: Statement<'static> =
        Statement::common("UPDATE mfa_credentials SET last_step=$2 WHERE user_id=$1");
    pub(crate) const UPDATE_RECOVERY: Statement<'static> =
        Statement::common("UPDATE mfa_credentials SET recovery_hashes=$2 WHERE user_id=$1");
    pub(crate) const CHALLENGE_OWNER: Statement<'static> = Statement::common(
        "SELECT user_id FROM security_challenges WHERE id=$1 AND purpose='mfa-login'",
    );
    pub(crate) const LOCK_VERSION: Statement<'static> = Statement::dialect(
        "SELECT security_version FROM users WHERE id=$1 AND NOT disabled FOR UPDATE",
        "SELECT security_version FROM users WHERE id=$1 AND NOT disabled",
    );
    pub(crate) const CHALLENGE: Statement<'static> = Statement::dialect(
        "SELECT subject,payload,expires_at,attempts FROM security_challenges WHERE id=$1 AND purpose='mfa-login' FOR UPDATE",
        "SELECT subject,payload,expires_at,attempts FROM security_challenges WHERE id=$1 AND purpose='mfa-login'",
    );
    pub(crate) const ATTEMPT: Statement<'static> =
        Statement::common("UPDATE security_challenges SET attempts=attempts+1 WHERE id=$1");
    pub(crate) const DELETE_CHALLENGE: Statement<'static> =
        Statement::common("DELETE FROM security_challenges WHERE id=$1");
    pub(crate) const VERIFY_VERSION: Statement<'static> = Statement::dialect(
        "SELECT id FROM users WHERE id=$1 AND security_version=$2 AND NOT disabled FOR UPDATE",
        "SELECT id FROM users WHERE id=$1 AND security_version=$2 AND NOT disabled",
    );
    pub(crate) const STEP_UP: Statement<'static> = Statement::dialect(
        "UPDATE oauth_sessions SET step_up_until=now()+interval '3 minutes' WHERE id=$1 AND user_id=$2 AND security_version=$3 AND revoked_at IS NULL AND access_expires_at>now()",
        "UPDATE oauth_sessions SET step_up_until=strftime('%Y-%m-%dT%H:%M:%f+00:00','now','+3 minutes') WHERE id=$1 AND user_id=$2 AND security_version=$3 AND revoked_at IS NULL AND access_expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now')",
    );
    pub(crate) const MFA_STATUS: Statement<'static> = Statement::dialect(
        "SELECT (SELECT cardinality(recovery_hashes) FROM mfa_credentials WHERE user_id=$1) AS recovery_count,(SELECT email_verified_at IS NOT NULL FROM users WHERE id=$1) AS email_verified",
        "SELECT (SELECT json_array_length(recovery_hashes) FROM mfa_credentials WHERE user_id=$1) AS recovery_count,(SELECT email_verified_at IS NOT NULL FROM users WHERE id=$1) AS email_verified",
    );
    pub(crate) const CLEAR_CHALLENGES: Statement<'static> = Statement::common(
        "DELETE FROM security_challenges WHERE user_id=$1 AND purpose='mfa-enroll'",
    );
    pub(crate) const ENROLL_CHALLENGE: Statement<'static> = Statement::dialect(
        "SELECT subject,payload,expires_at,attempts FROM security_challenges WHERE id=$1 AND purpose='mfa-enroll' AND user_id=$2 FOR UPDATE",
        "SELECT subject,payload,expires_at,attempts FROM security_challenges WHERE id=$1 AND purpose='mfa-enroll' AND user_id=$2",
    );
    pub(crate) const ENROLL: Statement<'static> = Statement::common(
        "INSERT INTO mfa_credentials(user_id,secret_ciphertext,last_step,recovery_hashes) VALUES($1,$2,$3,$4)",
    );
    pub(crate) const CURRENT_LOGIN: Statement<'static> = Statement::common(
        "SELECT EXISTS(SELECT 1 FROM oauth_sessions WHERE id=$1 AND revoked_at IS NULL)",
    );
    pub(crate) const INVALIDATE_USER: Statement<'static> =
        Statement::common("UPDATE users SET security_version=security_version+1 WHERE id=$1");
    pub(crate) const RESTORE_LOGIN: Statement<'static> = Statement::dialect(
        "UPDATE oauth_sessions SET revoked_at=NULL,security_version=(SELECT security_version FROM users WHERE id=$2),scope='board:operate offline_access',step_up_until=now()+interval '3 minutes' WHERE id=$1 AND user_id=$2",
        "UPDATE oauth_sessions SET revoked_at=NULL,security_version=(SELECT security_version FROM users WHERE id=$2),scope='board:operate offline_access',step_up_until=strftime('%Y-%m-%dT%H:%M:%f+00:00','now','+3 minutes') WHERE id=$1 AND user_id=$2",
    );
    pub(crate) const REMOVE_MFA: Statement<'static> =
        Statement::common("DELETE FROM mfa_credentials WHERE user_id=$1");
    pub(crate) const RESTORE_STEP_UP: Statement<'static> = Statement::dialect(
        "UPDATE oauth_sessions SET revoked_at=NULL,security_version=(SELECT security_version FROM users WHERE id=$2),step_up_until=now()+interval '3 minutes' WHERE id=$1 AND user_id=$2",
        "UPDATE oauth_sessions SET revoked_at=NULL,security_version=(SELECT security_version FROM users WHERE id=$2),step_up_until=strftime('%Y-%m-%dT%H:%M:%f+00:00','now','+3 minutes') WHERE id=$1 AND user_id=$2",
    );
    pub(crate) const PRIVILEGES: Statement<'static> = Statement::common(
        "SELECT r.id AS role_id,u.is_admin,r.permissions,r.allocation_policy FROM users u JOIN roles r ON r.id=u.role_id WHERE u.id=$1 AND NOT u.disabled AND r.enabled",
    );
}
pub(crate) mod sessions {
    use ostool_service::persistence::query::Statement;
    pub(crate) const FAMILY: Statement<'static> = Statement::common(
        "SELECT family_id FROM oauth_sessions WHERE id=$1 AND user_id=$2 AND revoked_at IS NULL",
    );
    pub(crate) const ACTIVE_FAMILIES: Statement<'static> = Statement::dialect(
        "SELECT DISTINCT ON (family_id) id,family_id,client_id,created_at,last_seen_at,absolute_expires_at,ip,user_agent FROM oauth_sessions WHERE user_id=$1 AND revoked_at IS NULL AND absolute_expires_at>now() AND last_seen_at>now()-interval '1 day' ORDER BY family_id,created_at DESC",
        "SELECT id,family_id,client_id,created_at,last_seen_at,absolute_expires_at,ip,user_agent FROM (SELECT *,row_number() OVER(PARTITION BY family_id ORDER BY created_at DESC,id DESC) AS rank FROM oauth_sessions WHERE user_id=$1 AND revoked_at IS NULL AND absolute_expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND last_seen_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now','-1 day')) WHERE rank=1 ORDER BY family_id",
    );
    pub(crate) const LOCK_USER: Statement<'static> = Statement::dialect(
        "SELECT id FROM users WHERE id=$1 FOR UPDATE",
        "SELECT id FROM users WHERE id=$1",
    );
    pub(crate) const REVOKE_OTHERS: Statement<'static> = Statement::dialect(
        "UPDATE oauth_sessions SET revoked_at=now() WHERE user_id=$1 AND family_id<>$2 AND revoked_at IS NULL",
        "UPDATE oauth_sessions SET revoked_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE user_id=$1 AND family_id<>$2 AND revoked_at IS NULL",
    );
    pub(crate) const TARGET_FAMILY: Statement<'static> =
        Statement::common("SELECT family_id FROM oauth_sessions WHERE id=$1 AND user_id=$2");
    pub(crate) const PRUNE_CHALLENGES: Statement<'static> = Statement::dialect(
        "DELETE FROM security_challenges WHERE expires_at<=now()",
        "DELETE FROM security_challenges WHERE expires_at<=strftime('%Y-%m-%dT%H:%M:%f+00:00','now')",
    );
    pub(crate) const CHALLENGE_COUNT: Statement<'static> =
        Statement::common("SELECT count(*) FROM security_challenges");
    pub(crate) const ADD_CHALLENGE: Statement<'static> = Statement::dialect(
        "INSERT INTO security_challenges(id,purpose,subject,secret_hash,user_id,payload,expires_at) VALUES($1,$2,$3,$4,$5,$6,now()+make_interval(secs=>$7::double precision))",
        "INSERT INTO security_challenges(id,purpose,subject,secret_hash,user_id,payload,expires_at) VALUES($1,$2,$3,$4,$5,$6,strftime('%Y-%m-%dT%H:%M:%f+00:00','now',$7||' seconds'))",
    );
    pub(crate) const CONSUME_CHALLENGE: Statement<'static> = Statement::common(
        "DELETE FROM security_challenges WHERE id=$1 RETURNING purpose,subject,secret_hash,payload,expires_at",
    );
    pub(crate) const SESSION_META: Statement<'static> = Statement::dialect(
        "UPDATE oauth_sessions SET ip=$2,user_agent=$3,step_up_until=now()+interval '3 minutes' WHERE id=$1",
        "UPDATE oauth_sessions SET ip=$2,user_agent=$3,step_up_until=strftime('%Y-%m-%dT%H:%M:%f+00:00','now','+3 minutes') WHERE id=$1",
    );
    pub(crate) const LOGIN_META: Statement<'static> = Statement::dialect(
        "UPDATE users SET last_login_at=now(),last_login_ip=$2 WHERE id=$1",
        "UPDATE users SET last_login_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now'),last_login_ip=$2 WHERE id=$1",
    );
}
pub(crate) mod uploads {
    use ostool_service::persistence::query::Statement;
    pub(crate) const ALLOWED_UPLOAD: Statement<'static> = Statement::dialect(
        "SELECT EXISTS(SELECT 1 FROM session_owners s JOIN board_rentals r ON r.id=s.rental_id JOIN users u ON u.id=s.user_id WHERE s.session_id=$1 AND s.user_id=$2 AND NOT u.disabled AND r.cancelled_at IS NULL AND r.starts_at<=now() AND r.ends_at>now())",
        "SELECT EXISTS(SELECT 1 FROM session_owners s JOIN board_rentals r ON r.id=s.rental_id JOIN users u ON u.id=s.user_id WHERE s.session_id=$1 AND s.user_id=$2 AND NOT u.disabled AND r.cancelled_at IS NULL AND r.starts_at<=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND r.ends_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))",
    );
    pub(crate) const PUBLISH_AUTHORIZED: Statement<'static> = Statement::dialect(
        "SELECT EXISTS(SELECT 1 FROM session_owners s JOIN board_rentals r ON r.id=s.rental_id JOIN users u ON u.id=s.user_id WHERE s.session_id=$1 AND s.user_id=$2 AND NOT u.disabled AND r.cancelled_at IS NULL AND r.starts_at<=clock_timestamp() AND r.ends_at>clock_timestamp())",
        "SELECT EXISTS(SELECT 1 FROM session_owners s JOIN board_rentals r ON r.id=s.rental_id JOIN users u ON u.id=s.user_id WHERE s.session_id=$1 AND s.user_id=$2 AND NOT u.disabled AND r.cancelled_at IS NULL AND r.starts_at<=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') AND r.ends_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))",
    );
}
