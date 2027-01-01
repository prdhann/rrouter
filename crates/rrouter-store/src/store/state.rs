use super::GatewayStore;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use rrouter_core::{Fault, GatewayResult, Message, VideoJobRecord};
use rusqlite::{params, Connection, OptionalExtension};

const MAX_VISION_CACHE_ENTRIES: i64 = 1000;

impl GatewayStore {
    pub fn get_vision_cache(&self, cache_key: &str) -> GatewayResult<Option<String>> {
        let ck = cache_key.to_string();
        self.read_pool
            .call(move |conn| get_vision_cache_from_conn(conn, &ck))
    }

    pub async fn get_vision_cache_async(&self, cache_key: &str) -> GatewayResult<Option<String>> {
        let ck = cache_key.to_string();
        self.read_pool
            .call_async(move |conn| get_vision_cache_from_conn(conn, &ck))
            .await
    }

    pub fn put_vision_cache(
        &self,
        cache_key: &str,
        mode: &str,
        description: &str,
        vision_model: &str,
        ttl_secs: u64,
    ) -> GatewayResult<()> {
        let ck = cache_key.to_string();
        let m = mode.to_string();
        let d = description.to_string();
        let vm = vision_model.to_string();
        self.worker
            .call(move |conn| put_vision_cache_to_conn(conn, &ck, &m, &d, &vm, ttl_secs))
    }

    pub async fn put_vision_cache_async(
        &self,
        cache_key: &str,
        mode: &str,
        description: &str,
        vision_model: &str,
        ttl_secs: u64,
    ) -> GatewayResult<()> {
        let ck = cache_key.to_string();
        let m = mode.to_string();
        let d = description.to_string();
        let vm = vision_model.to_string();
        self.worker
            .call_async(move |conn| put_vision_cache_to_conn(conn, &ck, &m, &d, &vm, ttl_secs))
            .await
    }

    pub fn get_response_state(&self, response_id: &str) -> GatewayResult<Option<Vec<Message>>> {
        let rid = response_id.to_string();
        self.read_pool
            .call(move |conn| get_response_state_from_conn(conn, &rid))
    }

    pub async fn get_response_state_async(
        &self,
        response_id: &str,
    ) -> GatewayResult<Option<Vec<Message>>> {
        let rid = response_id.to_string();
        self.read_pool
            .call_async(move |conn| get_response_state_from_conn(conn, &rid))
            .await
    }

    pub fn put_response_state(
        &self,
        response_id: &str,
        model: &str,
        messages: &[Message],
        ttl_hours: i64,
    ) -> GatewayResult<()> {
        let now = Utc::now();
        let expires = now + ChronoDuration::hours(ttl_hours.max(1));
        let Some(json) = serialize_bounded_response_messages(messages) else {
            return Ok(());
        };
        let rid = response_id.to_string();
        let m = model.to_string();
        let now_str = now.to_rfc3339();
        let exp_str = expires.to_rfc3339();
        self.worker.call(move |conn| {
            write_response_state_bounded(conn, &rid, &json, &m, &now_str, &exp_str)
        })
    }

    pub fn put_response_state_nonblocking(
        &self,
        response_id: &str,
        model: &str,
        messages: &[Message],
        ttl_hours: i64,
    ) {
        let now = Utc::now();
        let expires = now + ChronoDuration::hours(ttl_hours.max(1));
        let Some(json) = serialize_bounded_response_messages(messages) else {
            return;
        };
        let rid = response_id.to_string();
        let m = model.to_string();
        let now_str = now.to_rfc3339();
        let exp_str = expires.to_rfc3339();
        self.worker.dispatch(move |conn| {
            let _ = write_response_state_bounded(conn, &rid, &json, &m, &now_str, &exp_str);
        });
    }

    pub fn insert_video_job(&self, job: &VideoJobRecord) -> GatewayResult<()> {
        let j = job.clone();
        self.worker.call(move |conn| db_insert_video_job(conn, &j))
    }

    pub async fn insert_video_job_async(&self, job: &VideoJobRecord) -> GatewayResult<()> {
        let j = job.clone();
        self.worker
            .call_async(move |conn| db_insert_video_job(conn, &j))
            .await
    }

    pub fn get_video_job(&self, id: &str) -> GatewayResult<Option<VideoJobRecord>> {
        let jid = id.to_string();
        self.read_pool
            .call(move |conn| db_get_video_job(conn, &jid))
    }

    pub async fn get_video_job_async(&self, id: &str) -> GatewayResult<Option<VideoJobRecord>> {
        let jid = id.to_string();
        self.read_pool
            .call_async(move |conn| db_get_video_job(conn, &jid))
            .await
    }

    pub fn update_video_job_status(
        &self,
        id: &str,
        status: &str,
        metadata_json: Option<&str>,
    ) -> GatewayResult<()> {
        let now = Utc::now().to_rfc3339();
        let jid = id.to_string();
        let st = status.to_string();
        let meta = metadata_json.map(str::to_string);
        self.worker.call(move |conn| {
            conn.execute(
                "UPDATE video_jobs SET status = ?1, updated_at = ?2, metadata_json = COALESCE(?3, metadata_json) WHERE id = ?4",
                params![st, now, meta, jid],
            )
            .map_err(|e| Fault::internal("failed to update video job").with_internal(e.to_string()))?;
            Ok(())
        })
    }

    pub async fn update_video_job_status_async(
        &self,
        id: &str,
        status: &str,
        metadata_json: Option<&str>,
    ) -> GatewayResult<()> {
        let now = Utc::now().to_rfc3339();
        let jid = id.to_string();
        let st = status.to_string();
        let meta = metadata_json.map(str::to_string);
        self.worker
            .call_async(move |conn| {
                conn.execute(
                    "UPDATE video_jobs SET status = ?1, updated_at = ?2, metadata_json = COALESCE(?3, metadata_json) WHERE id = ?4",
                    params![st, now, meta, jid],
                )
                .map_err(|e| {
                    Fault::internal("failed to update video job").with_internal(e.to_string())
                })?;
                Ok(())
            })
            .await
    }
}

fn db_insert_video_job(conn: &mut Connection, j: &VideoJobRecord) -> GatewayResult<()> {
    conn.execute(
        "INSERT INTO video_jobs (id, provider_id, upstream_job_id, model, status, key_name, created_at, updated_at, metadata_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            j.id,
            j.provider_id,
            j.upstream_job_id,
            j.model,
            j.status,
            j.key_name,
            j.created_at.to_rfc3339(),
            j.updated_at.to_rfc3339(),
            j.metadata_json,
        ],
    )
    .map_err(|e| Fault::internal("failed to store video job").with_internal(e.to_string()))?;
    Ok(())
}

fn db_get_video_job(conn: &mut Connection, jid: &str) -> GatewayResult<Option<VideoJobRecord>> {
    conn.query_row(
        "SELECT id, provider_id, upstream_job_id, model, status, key_name, created_at, updated_at, metadata_json
         FROM video_jobs WHERE id = ?1",
        params![jid],
        |row| {
            let created_raw: String = row.get(6)?;
            let updated_raw: String = row.get(7)?;
            Ok(VideoJobRecord {
                id: row.get(0)?,
                provider_id: row.get(1)?,
                upstream_job_id: row.get(2)?,
                model: row.get(3)?,
                status: row.get(4)?,
                key_name: row.get(5)?,
                created_at: DateTime::parse_from_rfc3339(&created_raw)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
                updated_at: DateTime::parse_from_rfc3339(&updated_raw)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
                metadata_json: row.get(8)?,
            })
        },
    )
    .optional()
    .map_err(|e| Fault::internal("failed to fetch video job").with_internal(e.to_string()))
}

fn get_vision_cache_from_conn(conn: &Connection, cache_key: &str) -> GatewayResult<Option<String>> {
    let now = Utc::now().to_rfc3339();
    conn.query_row(
        "SELECT description FROM vision_cache WHERE cache_key = ?1 AND expires_at > ?2",
        params![cache_key, now],
        |row| row.get(0),
    )
    .optional()
    .map_err(|e| Fault::internal("vision cache read failed").with_internal(e.to_string()))
}

fn put_vision_cache_to_conn(
    conn: &Connection,
    cache_key: &str,
    mode: &str,
    description: &str,
    vision_model: &str,
    ttl_secs: u64,
) -> GatewayResult<()> {
    let now = Utc::now();
    let expires = now + ChronoDuration::seconds(ttl_secs.max(60) as i64);
    conn.execute(
        "INSERT INTO vision_cache (cache_key, mode, description, vision_model, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(cache_key) DO UPDATE SET description = excluded.description, vision_model = excluded.vision_model, expires_at = excluded.expires_at",
        params![cache_key, mode, description, vision_model, now.to_rfc3339(), expires.to_rfc3339()],
    )
    .map_err(|e| Fault::internal("vision cache write failed").with_internal(e.to_string()))?;

    let _ = conn.execute(
        "DELETE FROM vision_cache WHERE cache_key IN (
            SELECT cache_key FROM vision_cache ORDER BY created_at DESC LIMIT -1 OFFSET ?1
        )",
        params![MAX_VISION_CACHE_ENTRIES],
    );
    Ok(())
}

fn get_response_state_from_conn(
    conn: &Connection,
    response_id: &str,
) -> GatewayResult<Option<Vec<Message>>> {
    let now = Utc::now().to_rfc3339();
    let raw: Option<String> = conn
        .query_row(
            "SELECT messages_json FROM responses_state WHERE response_id = ?1 AND expires_at > ?2",
            params![response_id, now],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| Fault::internal("responses state read failed").with_internal(e.to_string()))?;
    match raw {
        Some(json) => {
            let msgs: Vec<Message> = serde_json::from_str(&json).map_err(|e| {
                Fault::internal("corrupted responses state").with_internal(e.to_string())
            })?;
            Ok(Some(msgs))
        }
        None => Ok(None),
    }
}

const MAX_RESPONSES_STATE_ENTRY_BYTES: usize = 512 * 1024;
const MAX_RESPONSES_STATE_ROWS: i64 = 10_000;

fn serialize_bounded_response_messages(messages: &[Message]) -> Option<String> {
    if let Ok(json) = serde_json::to_string(messages) {
        if json.len() <= MAX_RESPONSES_STATE_ENTRY_BYTES {
            return Some(json);
        }
    }
    // Trim oldest turns until serialized history fits within MAX_RESPONSES_STATE_ENTRY_BYTES
    for start in 1..messages.len() {
        if let Ok(json) = serde_json::to_string(&messages[start..]) {
            if json.len() <= MAX_RESPONSES_STATE_ENTRY_BYTES {
                return Some(json);
            }
        }
    }
    None
}

fn write_response_state_bounded(
    conn: &Connection,
    response_id: &str,
    messages_json: &str,
    model: &str,
    now_str: &str,
    expires_str: &str,
) -> GatewayResult<()> {
    conn.execute(
        "INSERT INTO responses_state (response_id, messages_json, model, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(response_id) DO UPDATE SET messages_json = excluded.messages_json, expires_at = excluded.expires_at",
        params![response_id, messages_json, model, now_str, expires_str],
    )
    .map_err(|e| Fault::internal("responses state write failed").with_internal(e.to_string()))?;

    let _ = conn.execute(
        "DELETE FROM responses_state WHERE expires_at < ?1",
        params![now_str],
    );
    let _ = conn.execute(
        "DELETE FROM responses_state WHERE response_id IN (
            SELECT response_id FROM responses_state ORDER BY expires_at DESC LIMIT -1 OFFSET ?1
        )",
        params![MAX_RESPONSES_STATE_ROWS],
    );
    Ok(())
}
