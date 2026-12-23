pub(crate) mod ota {
    use crate::persistence::query::Statement;
    pub(crate) const IMAGES: Statement<'static> =
        Statement::common("SELECT sha256,metadata FROM ota_images ORDER BY sha256");
    pub(crate) const IMAGE_CHUNKS: Statement<'static> = Statement::common(
        "SELECT chunk_index,content FROM ota_image_chunks WHERE sha256=$1 ORDER BY chunk_index",
    );
    pub(crate) const PUT_IMAGE: Statement<'static> = Statement::common(
        "INSERT INTO ota_images (sha256,metadata) VALUES ($1,$2) ON CONFLICT (sha256) DO UPDATE SET metadata=excluded.metadata",
    );
    pub(crate) const WRITE_CHUNK: Statement<'static> = Statement::common(
        "INSERT INTO ota_image_chunks (sha256,chunk_index,content) VALUES ($1,$2,$3) ON CONFLICT (sha256,chunk_index) DO UPDATE SET content=excluded.content",
    );
    pub(crate) const DELETE_IMAGE: Statement<'static> =
        Statement::common("DELETE FROM ota_images WHERE sha256=$1");
    pub(crate) const SAVE_JOBS: Statement<'static> = Statement::dialect(
        "UPDATE server_records SET payload=$2,updated_at=now() WHERE name=$1",
        "UPDATE server_records SET payload=$2,updated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE name=$1",
    );
    pub(crate) const JOBS_FOR_UPDATE: Statement<'static> = Statement::dialect(
        "SELECT payload FROM server_records WHERE name='ota-jobs' FOR UPDATE",
        "SELECT payload FROM server_records WHERE name='ota-jobs'",
    );
    pub(crate) const UPSERT_JOBS: Statement<'static> = Statement::dialect(
        "INSERT INTO server_records(name,payload) VALUES ('ota-jobs',$1) ON CONFLICT(name) DO UPDATE SET payload=excluded.payload,updated_at=now()",
        "INSERT INTO server_records(name,payload) VALUES ('ota-jobs',$1) ON CONFLICT(name) DO UPDATE SET payload=excluded.payload,updated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now')",
    );
    pub(crate) const LOG_CHANGE: Statement<'static> = Statement::dialect(
        "INSERT INTO audit_events(id,request_id,finished_at,actor_name,actor_kind,source,action,summary,resource,target_id,result,duration_ms,details) VALUES ($1,$1,now(),'系统','system','system',$2,$3,'ota',$4,$5,0,$6)",
        "INSERT INTO audit_events(id,request_id,finished_at,actor_name,actor_kind,source,action,summary,resource,target_id,result,duration_ms,details) VALUES ($1,$1,strftime('%Y-%m-%dT%H:%M:%f+00:00','now'),'系统','system','system',$2,$3,'ota',$4,$5,0,$6)",
    );
}
pub(crate) mod documents {
    use crate::persistence::query::Statement;
    pub(crate) const DOCUMENT: Statement<'static> =
        Statement::common("SELECT revision,document FROM device_documents WHERE board_id=$1");
    pub(crate) const DOCUMENTS: Statement<'static> = Statement::common(
        "SELECT board_id,revision,updated_at,document->>'title' title,document->>'summary' summary,document->>'image_url' image_url FROM device_documents ORDER BY board_id",
    );
    pub(crate) const UPDATE_DOCUMENT: Statement<'static> = Statement::dialect(
        "UPDATE device_documents SET revision=revision+1,document=$3,updated_at=now() WHERE board_id=$1 AND revision=$2",
        "UPDATE device_documents SET revision=revision+1,document=$3,updated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now') WHERE board_id=$1 AND revision=$2",
    );
    pub(crate) const CREATE_DOCUMENT: Statement<'static> = Statement::common(
        "INSERT INTO device_documents(board_id,revision,document) VALUES($1,1,$2) ON CONFLICT(board_id) DO NOTHING",
    );
}
pub(crate) mod files {
    pub(crate) const ENDED_SESSIONS: Statement<'static> = Statement::dialect(
        "SELECT session_id FROM session_history WHERE session_id=ANY($1) AND ended_at IS NOT NULL",
        "SELECT session_id FROM session_history WHERE session_id IN (SELECT value FROM json_each($1)) AND ended_at IS NOT NULL",
    );

    use crate::persistence::query::Statement;
    pub(crate) const FILE: Statement<'static> =
        Statement::common("SELECT * FROM session_files WHERE session_id=$1 AND path=$2");
    pub(crate) const FILE_BY_ID: Statement<'static> =
        Statement::common("SELECT * FROM session_files WHERE id=$1");
    pub(crate) const LIST_FILES: Statement<'static> = Statement::dialect(
        "SELECT * FROM session_files WHERE session_id=$1 ORDER BY path COLLATE \"C\"",
        "SELECT * FROM session_files WHERE session_id=$1 ORDER BY path COLLATE BINARY",
    );
    pub(crate) const USAGE: Statement<'static> = Statement::dialect(
        "SELECT COALESCE(sum(size),0)::bigint AS total,COALESCE(sum(size) FILTER (WHERE session_id=$1),0)::bigint AS own,count(*) FILTER (WHERE session_id=$1) AS count,COALESCE(max(size) FILTER (WHERE session_id=$1 AND path=$2),0) AS old,COALESCE(sum(size) FILTER (WHERE session_id IN (SELECT session_id FROM session_history WHERE user_id=$3)),0)::bigint AS user_total FROM session_files",
        "SELECT COALESCE(sum(size),0) AS total,COALESCE(sum(size) FILTER (WHERE session_id=$1),0) AS own,count(*) FILTER (WHERE session_id=$1) AS count,COALESCE(max(size) FILTER (WHERE session_id=$1 AND path=$2),0) AS old,COALESCE(sum(size) FILTER (WHERE session_id IN (SELECT session_id FROM session_history WHERE user_id=$3)),0) AS user_total FROM session_files",
    );
    pub(crate) const REMOVE_FILE: Statement<'static> =
        Statement::common("DELETE FROM session_files WHERE session_id=$1 AND path=$2");
    pub(crate) const NEW_FILE: Statement<'static> = Statement::common(
        "INSERT INTO session_files(id,session_id,path,size,sha256) VALUES($1,$2,$3,0,'') RETURNING uploaded_at",
    );
    pub(crate) const WRITE_CHUNK: Statement<'static> = Statement::common(
        "INSERT INTO session_file_chunks(file_id,chunk_index,content) VALUES($1,$2,$3)",
    );
    pub(crate) const SEAL_FILE: Statement<'static> =
        Statement::common("UPDATE session_files SET size=$2,sha256=$3 WHERE id=$1");
    pub(crate) const CHUNK: Statement<'static> = Statement::common(
        "SELECT content FROM session_file_chunks WHERE file_id=$1 AND chunk_index=$2",
    );
    pub(crate) const FILE_EXISTS: Statement<'static> =
        Statement::common("SELECT EXISTS(SELECT 1 FROM session_files WHERE id=$1)");
    pub(crate) const DELETE_FILES: Statement<'static> =
        Statement::common("DELETE FROM session_files WHERE session_id=$1");
    pub(crate) const ENDED_FILES: Statement<'static> = Statement::common(
        "SELECT DISTINCT f.session_id FROM session_files f JOIN session_history h ON h.session_id=f.session_id WHERE h.ended_at IS NOT NULL",
    );
    pub(crate) const CHUNKS: Statement<'static> = Statement::common(
        "SELECT chunk_index,content FROM session_file_chunks WHERE file_id=$1 ORDER BY chunk_index",
    );
    pub(crate) const STAGED_USAGE: Statement<'static> = Statement::dialect(
        "SELECT COALESCE(sum(size),0)::bigint AS total,COALESCE(sum(size) FILTER (WHERE session_id=$1),0)::bigint AS own,count(*) FILTER (WHERE session_id=$1) AS count,COALESCE(sum(size) FILTER (WHERE session_id IN (SELECT session_id FROM session_history WHERE user_id=$2)),0)::bigint AS user_total FROM session_files",
        "SELECT COALESCE(sum(size),0) AS total,COALESCE(sum(size) FILTER (WHERE session_id=$1),0) AS own,count(*) FILTER (WHERE session_id=$1) AS count,COALESCE(sum(size) FILTER (WHERE session_id IN (SELECT session_id FROM session_history WHERE user_id=$2)),0) AS user_total FROM session_files",
    );
    pub(crate) const SESSION_ACTIVE: Statement<'static> = Statement::dialect(
        "SELECT EXISTS(SELECT 1 FROM session_history WHERE session_id=$1 AND ended_at IS NULL AND stop_requested_at IS NULL AND expires_at>clock_timestamp())",
        "SELECT EXISTS(SELECT 1 FROM session_history WHERE session_id=$1 AND ended_at IS NULL AND stop_requested_at IS NULL AND expires_at>strftime('%Y-%m-%dT%H:%M:%f+00:00','now'))",
    );
}
pub(crate) mod settings {
    use crate::persistence::query::Statement;
    pub(crate) const RECORD: Statement<'static> =
        Statement::common("SELECT payload FROM server_records WHERE name=$1");
    pub(crate) const INITIALIZE_RECORD: Statement<'static> = Statement::common(
        "INSERT INTO server_records (name,payload) VALUES ($1,$2) ON CONFLICT DO NOTHING",
    );
    pub(crate) const SAVE_RECORD: Statement<'static> = Statement::dialect(
        "INSERT INTO server_records (name,payload) VALUES ($1,$2) ON CONFLICT (name) DO UPDATE SET payload=excluded.payload,updated_at=now()",
        "INSERT INTO server_records (name,payload) VALUES ($1,$2) ON CONFLICT (name) DO UPDATE SET payload=excluded.payload,updated_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now')",
    );
    pub(crate) const RECORDS_WITH_PREFIX: Statement<'static> = Statement::dialect(
        "SELECT payload FROM server_records WHERE starts_with(name, $1)",
        "SELECT payload FROM server_records WHERE substr(name,1,length($1))=$1",
    );
    pub(crate) const DELETE_RECORD: Statement<'static> =
        Statement::common("DELETE FROM server_records WHERE name = $1");
}

pub(crate) mod leases {
    use crate::persistence::query::Statement;

    pub(crate) const INSERT: Statement<'static> = Statement::common(
        "INSERT INTO session_history(session_id,board_id,board_type,client_name,created_at,last_heartbeat_at,expires_at)
         VALUES($1,$2,$3,$4,$5,$6,$7)",
    );
    pub(crate) const STOP: Statement<'static> = Statement::common(
        "UPDATE session_history SET stop_requested_at=COALESCE(stop_requested_at,$3),
             stop_reason=COALESCE(stop_reason,$2)
         WHERE session_id=$1 AND ended_at IS NULL",
    );
    pub(crate) const RELEASE_FAILED: Statement<'static> = Statement::common(
        "UPDATE session_history SET release_failures=release_failures+1,last_release_error=$2
         WHERE session_id=$1 AND ended_at IS NULL",
    );
    pub(crate) const FINISH: Statement<'static> = Statement::common(
        "UPDATE session_history SET ended_at=CASE WHEN created_at>$3 THEN created_at ELSE $3 END,
             stop_requested_at=COALESCE(stop_requested_at,$3),stop_reason=COALESCE(stop_reason,$2),end_reason=$2
         WHERE session_id=$1 AND ended_at IS NULL",
    );
    pub(crate) const INTERRUPT: Statement<'static> = Statement::common(
        "UPDATE session_history SET ended_at=CASE WHEN created_at>$1 THEN created_at ELSE $1 END,
             end_reason='server_interrupted' WHERE ended_at IS NULL",
    );

    // Keep the minimum rental duration identical for normal release and crash recovery.
    macro_rules! release_instant {
        ($condition:literal) => {
            Statement::dialect(
                concat!("UPDATE board_rentals SET released_at=now(),
                    ends_at=LEAST(ends_at,GREATEST(now(),starts_at+interval '1 millisecond'))
                    WHERE source='instant' AND ", $condition),
                concat!("UPDATE board_rentals SET released_at=strftime('%Y-%m-%dT%H:%M:%f+00:00','now'),
                    ends_at=min(ends_at,max(strftime('%Y-%m-%dT%H:%M:%f+00:00','now'),
                        strftime('%Y-%m-%dT%H:%M:%f+00:00',starts_at,'+0.001 seconds')))
                    WHERE source='instant' AND ", $condition),
            )
        };
    }

    pub(crate) const RELEASE_INSTANT: Statement<'static> =
        release_instant!("id=(SELECT rental_id FROM session_owners WHERE session_id=$1)");
    pub(crate) const RELEASE_INTERRUPTED: Statement<'static> =
        release_instant!("released_at IS NULL");
}
