use super::{
    GatewayStore, InitialSpendSnapshot, LogQuery, RuntimeMetricsSnapshot, TaskGroupSummary,
    TimeSeriesBucket, UsageSummary, ANALYTICS_CACHE_MAX_ENTRIES, ANALYTICS_CACHE_TTL,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use rrouter_core::{ApiFormat, Fault, GatewayResult, RequestLogEntry, RequestOutcome};
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::Instant;
use tokio::sync::broadcast;
use tracing::warn;

const HEURISTIC_TASK_GAP_SECS: i64 = 120;

impl GatewayStore {
    pub fn record_log(&self, entry: RequestLogEntry) {
        self.runtime_metrics.record(&entry);
        {
            let mut ring = self.live_ring.write();
            if ring.len() >= self.live_ring_cap {
                ring.pop_front();
            }
            ring.push_back(entry.clone());
        }
        let _ = self.live_tx.send(entry.clone());

        if let Err(err) = self.log_tx.try_send(entry) {
            self.dropped_logs.fetch_add(1, Ordering::Relaxed);
            warn!("usage_log channel full/closed; dropped entry: {err}");
        }
    }

    pub fn runtime_metrics(&self) -> RuntimeMetricsSnapshot {
        self.runtime_metrics.snapshot()
    }

    pub fn record_log_sync(&self, entry: &RequestLogEntry) -> GatewayResult<()> {
        let batch = vec![entry.clone()];
        let res = self.worker.call(move |conn| insert_log_batch(conn, &batch));
        if res.is_ok() {
            self.invalidate_analytics_cache();
        }
        res
    }

    pub fn dropped_log_count(&self) -> u64 {
        self.dropped_logs.load(Ordering::Relaxed)
    }

    pub fn recent_live_logs(&self) -> Vec<RequestLogEntry> {
        self.live_ring.read().iter().cloned().collect()
    }

    pub fn subscribe_live_logs(&self) -> broadcast::Receiver<RequestLogEntry> {
        self.live_tx.subscribe()
    }

    pub fn query_logs(&self, q: &LogQuery) -> GatewayResult<Vec<RequestLogEntry>> {
        let qc = q.clone();
        self.read_pool
            .call(move |conn| query_logs_from_conn(conn, &qc))
    }

    pub async fn query_logs_async(&self, q: LogQuery) -> GatewayResult<Vec<RequestLogEntry>> {
        self.read_pool
            .call_async(move |conn| query_logs_from_conn(conn, &q))
            .await
    }

    pub fn query_initial_spend(
        &self,
        day_prefix: &str,
        month_prefix: &str,
    ) -> GatewayResult<InitialSpendSnapshot> {
        let day = day_prefix.to_string();
        let month = month_prefix.to_string();
        self.worker.call(move |conn| {
            let mut client_daily = HashMap::new();
            let mut client_daily_tokens = HashMap::new();
            {
                let mut stmt = conn
                    .prepare(
                        "SELECT key_id, COALESCE(SUM(estimated_cost_usd), 0.0), COALESCE(SUM(COALESCE(input_tokens, 0) + COALESCE(output_tokens, 0)), 0)
                         FROM usage_log
                         WHERE key_id IS NOT NULL AND substr(timestamp, 1, 10) = ?1
                         GROUP BY key_id",
                    )
                    .map_err(|e| {
                        Fault::internal("spend query failed").with_internal(e.to_string())
                    })?;
                let rows = stmt
                    .query_map(params![day], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, f64>(1)?,
                            r.get::<_, i64>(2)?.max(0) as u64,
                        ))
                    })
                    .map_err(|e| {
                        Fault::internal("spend query failed").with_internal(e.to_string())
                    })?;
                for r in rows.flatten() {
                    client_daily.insert(r.0.clone(), r.1);
                    client_daily_tokens.insert(r.0, r.2);
                }
            }

            let mut client_monthly = HashMap::new();
            let mut client_monthly_tokens = HashMap::new();
            {
                let mut stmt = conn
                    .prepare(
                        "SELECT key_id, COALESCE(SUM(estimated_cost_usd), 0.0), COALESCE(SUM(COALESCE(input_tokens, 0) + COALESCE(output_tokens, 0)), 0)
                         FROM usage_log
                         WHERE key_id IS NOT NULL AND substr(timestamp, 1, 7) = ?1
                         GROUP BY key_id",
                    )
                    .map_err(|e| {
                        Fault::internal("spend query failed").with_internal(e.to_string())
                    })?;
                let rows = stmt
                    .query_map(params![month], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, f64>(1)?,
                            r.get::<_, i64>(2)?.max(0) as u64,
                        ))
                    })
                    .map_err(|e| {
                        Fault::internal("spend query failed").with_internal(e.to_string())
                    })?;
                for r in rows.flatten() {
                    client_monthly.insert(r.0.clone(), r.1);
                    client_monthly_tokens.insert(r.0, r.2);
                }
            }

            let mut provider_keys = HashMap::new();
            {
                let mut stmt = conn
                    .prepare(
                        "SELECT provider_key_id, COALESCE(SUM(estimated_cost_usd), 0.0)
                         FROM usage_log
                         WHERE provider_key_id IS NOT NULL
                         GROUP BY provider_key_id",
                    )
                    .map_err(|e| {
                        Fault::internal("spend query failed").with_internal(e.to_string())
                    })?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))
                    .map_err(|e| {
                        Fault::internal("spend query failed").with_internal(e.to_string())
                    })?;
                for r in rows.flatten() {
                    provider_keys.insert(r.0, r.1);
                }
            }

            // Merge durable budget_aggregates (survive usage_log retention pruning & channel drops)
            if let Ok(mut stmt) = conn.prepare(
                "SELECT period_kind, key_id, tokens, cost_usd
                 FROM budget_aggregates
                 WHERE (period_kind = 'day' AND period_key = ?1)
                    OR (period_kind = 'month' AND period_key = ?2)",
            ) {
                if let Ok(rows) = stmt.query_map(params![day, month], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?.max(0) as u64,
                        r.get::<_, f64>(3)?,
                    ))
                }) {
                    for (kind, kid, toks, usd) in rows.flatten() {
                        if kind == "day" {
                            let e_usd = client_daily.entry(kid.clone()).or_insert(0.0);
                            if usd > *e_usd {
                                *e_usd = usd;
                            }
                            let e_tok = client_daily_tokens.entry(kid).or_insert(0);
                            if toks > *e_tok {
                                *e_tok = toks;
                            }
                        } else if kind == "month" {
                            let e_usd = client_monthly.entry(kid.clone()).or_insert(0.0);
                            if usd > *e_usd {
                                *e_usd = usd;
                            }
                            let e_tok = client_monthly_tokens.entry(kid).or_insert(0);
                            if toks > *e_tok {
                                *e_tok = toks;
                            }
                        }
                    }
                }
            }

            // Merge durable lifetime provider_keys.spent_usd
            if let Ok(mut stmt) =
                conn.prepare("SELECT id, COALESCE(spent_usd, 0.0) FROM provider_keys")
            {
                if let Ok(rows) =
                    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))
                {
                    for (pkid, spent) in rows.flatten() {
                        if spent > 0.0 {
                            let e = provider_keys.entry(pkid).or_insert(0.0);
                            if spent > *e {
                                *e = spent;
                            }
                        }
                    }
                }
            }

            Ok(InitialSpendSnapshot {
                client_daily_usd: client_daily,
                client_monthly_usd: client_monthly,
                client_daily_tokens,
                client_monthly_tokens,
                provider_key_usd: provider_keys,
            })
        })
    }

    pub fn record_spend_aggregate(
        &self,
        today: &str,
        month: &str,
        client_key_id: Option<&str>,
        provider_key_id: Option<&str>,
        tokens: u64,
        cost_usd: Option<f64>,
    ) {
        let cost = cost_usd
            .filter(|c| c.is_finite() && *c > 0.0)
            .unwrap_or(0.0);
        if tokens == 0 && cost <= 0.0 {
            return;
        }
        let today = today.to_string();
        let month = month.to_string();
        let ck = client_key_id.map(str::to_string);
        let pk = provider_key_id.map(str::to_string);
        let toks = tokens as i64;
        self.worker.dispatch(move |conn| {
            if let Some(ref key_id) = ck {
                for (kind, period) in [("day", &today), ("month", &month)] {
                    let _ = conn.execute(
                        "INSERT INTO budget_aggregates (period_kind, period_key, key_id, tokens, cost_usd)
                         VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT(period_kind, period_key, key_id)
                         DO UPDATE SET tokens = tokens + excluded.tokens, cost_usd = cost_usd + excluded.cost_usd",
                        params![kind, period, key_id, toks, cost],
                    );
                }
            }
            if cost > 0.0 {
                if let Some(ref pkid) = pk {
                    let _ = conn.execute(
                        "UPDATE provider_keys SET spent_usd = COALESCE(spent_usd, 0.0) + ?1 WHERE id = ?2",
                        params![cost, pkid],
                    );
                }
            }
        });
    }

    pub fn query_usage_summary(&self, since_hours: i64) -> GatewayResult<UsageSummary> {
        let dropped = self.dropped_log_count();
        self.read_pool
            .call(move |conn| query_summary_from_conn(conn, since_hours, dropped))
    }

    pub async fn query_usage_summary_async(&self, since_hours: i64) -> GatewayResult<UsageSummary> {
        let key = since_hours.max(1);
        let now = Instant::now();
        {
            let cache = self.summary_cache.read();
            if let Some((cached_at, summary)) = cache.get(&key) {
                if now.duration_since(*cached_at) < ANALYTICS_CACHE_TTL {
                    let mut out = summary.clone();
                    out.dropped_logs = self.dropped_log_count();
                    return Ok(out);
                }
            }
        }
        let dropped = self.dropped_log_count();
        let summary = self
            .read_pool
            .call_async(move |conn| query_summary_from_conn(conn, key, dropped))
            .await?;
        {
            let mut cache = self.summary_cache.write();
            if cache.len() >= ANALYTICS_CACHE_MAX_ENTRIES {
                cache.retain(|_, (ts, _)| now.duration_since(*ts) < ANALYTICS_CACHE_TTL);
                if cache.len() >= ANALYTICS_CACHE_MAX_ENTRIES {
                    cache.clear();
                }
            }
            cache.insert(key, (Instant::now(), summary.clone()));
        }
        Ok(summary)
    }

    pub fn query_usage_timeseries(&self, since_hours: i64) -> GatewayResult<Vec<TimeSeriesBucket>> {
        self.read_pool
            .call(move |conn| query_timeseries_from_conn(conn, since_hours))
    }

    pub async fn query_usage_timeseries_async(
        &self,
        since_hours: i64,
    ) -> GatewayResult<Vec<TimeSeriesBucket>> {
        let key = since_hours.max(1);
        let now = Instant::now();
        {
            let cache = self.timeseries_cache.read();
            if let Some((cached_at, series)) = cache.get(&key) {
                if now.duration_since(*cached_at) < ANALYTICS_CACHE_TTL {
                    return Ok(series.clone());
                }
            }
        }
        let series = self
            .read_pool
            .call_async(move |conn| query_timeseries_from_conn(conn, key))
            .await?;
        {
            let mut cache = self.timeseries_cache.write();
            if cache.len() >= ANALYTICS_CACHE_MAX_ENTRIES {
                cache.retain(|_, (ts, _)| now.duration_since(*ts) < ANALYTICS_CACHE_TTL);
                if cache.len() >= ANALYTICS_CACHE_MAX_ENTRIES {
                    cache.clear();
                }
            }
            cache.insert(key, (Instant::now(), series.clone()));
        }
        Ok(series)
    }

    pub fn query_task_groups(
        &self,
        since_hours: i64,
        limit: usize,
    ) -> GatewayResult<Vec<TaskGroupSummary>> {
        let logs = self.query_logs(&LogQuery {
            limit: Some(1000),
            offset: Some(0),
            since_hours: Some(since_hours.max(1)),
            ..LogQuery::default()
        })?;
        Ok(build_task_groups(logs, limit))
    }

    pub async fn query_task_groups_async(
        &self,
        since_hours: i64,
        limit: usize,
    ) -> GatewayResult<Vec<TaskGroupSummary>> {
        let logs = self
            .query_logs_async(LogQuery {
                limit: Some(1000),
                offset: Some(0),
                since_hours: Some(since_hours.max(1)),
                ..LogQuery::default()
            })
            .await?;
        Ok(build_task_groups(logs, limit))
    }

    pub fn prune_old_logs(&self) -> GatewayResult<usize> {
        let days = self.retention_days;
        let res = self
            .worker
            .call(move |conn| prune_expired_records(conn, days));
        if res.is_ok() {
            self.invalidate_analytics_cache();
        }
        res
    }
}

fn query_logs_from_conn(conn: &Connection, q: &LogQuery) -> GatewayResult<Vec<RequestLogEntry>> {
    let limit = q.limit.unwrap_or(100).min(1000) as i64;
    let offset = q.offset.unwrap_or(0) as i64;
    let since = q
        .since_hours
        .map(|h| (Utc::now() - ChronoDuration::hours(h)).to_rfc3339());

    let mut sql = String::from(
        "SELECT id, timestamp, key_id, key_name, client_format, endpoint, route, provider_id,
                model, status_code, outcome, attempts, latency_ms, ttfb_ms, input_tokens,
                output_tokens, cached_input_tokens, reasoning_tokens, estimated_cost_usd,
                vision_adapter_used, session_id, error_code, provider_key_id,
                cache_write_input_tokens
         FROM usage_log WHERE 1=1",
    );
    let mut dyn_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    if let Some(ref k) = q.key_name {
        sql.push_str(" AND key_name = ?");
        dyn_params.push(Box::new(k.clone()));
    }
    if let Some(ref r) = q.route {
        sql.push_str(" AND route = ?");
        dyn_params.push(Box::new(r.clone()));
    }
    if let Some(ref p) = q.provider_id {
        sql.push_str(" AND provider_id = ?");
        dyn_params.push(Box::new(p.clone()));
    }
    if let Some(ref o) = q.outcome {
        sql.push_str(" AND outcome = ?");
        dyn_params.push(Box::new(o.clone()));
    }
    if let Some(ref s) = since {
        sql.push_str(" AND timestamp >= ?");
        dyn_params.push(Box::new(s.clone()));
    }
    sql.push_str(" ORDER BY timestamp DESC LIMIT ? OFFSET ?");
    dyn_params.push(Box::new(limit));
    dyn_params.push(Box::new(offset));

    let param_refs: Vec<&dyn rusqlite::ToSql> = dyn_params.iter().map(|p| p.as_ref()).collect();
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| Fault::internal("query_logs failed").with_internal(e.to_string()))?;
    let rows = stmt
        .query_map(param_refs.as_slice(), row_to_log_entry)
        .map_err(|e| Fault::internal("query_logs failed").with_internal(e.to_string()))?;

    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| Fault::internal("row read failed").with_internal(e.to_string()))?);
    }
    Ok(out)
}

fn query_summary_from_conn(
    conn: &Connection,
    since_hours: i64,
    dropped_logs: u64,
) -> GatewayResult<UsageSummary> {
    let cutoff = (Utc::now() - ChronoDuration::hours(since_hours.max(1))).to_rfc3339();
    let mut stmt = conn
        .prepare(
            "SELECT
                SUM(CASE WHEN outcome != 'hedge_lost' THEN 1 ELSE 0 END),
                SUM(CASE WHEN outcome = 'ok' THEN 1 ELSE 0 END),
                SUM(CASE WHEN outcome = 'fallback_ok' THEN 1 ELSE 0 END),
                SUM(CASE WHEN outcome IN ('error', 'error_midstream') THEN 1 ELSE 0 END),
                SUM(CASE WHEN outcome = 'hedge_lost' THEN 1 ELSE 0 END),
                COALESCE(SUM(input_tokens), 0),
                COALESCE(SUM(output_tokens), 0),
                COALESCE(SUM(cached_input_tokens), 0),
                COALESCE(SUM(reasoning_tokens), 0),
                COALESCE(SUM(estimated_cost_usd), 0.0),
                COALESCE(SUM(CASE WHEN outcome = 'hedge_lost' THEN estimated_cost_usd ELSE 0.0 END), 0.0),
                COALESCE(AVG(CASE WHEN outcome != 'hedge_lost' THEN latency_ms END), 0.0),
                SUM(CASE WHEN vision_adapter_used = 1 AND outcome != 'hedge_lost' THEN 1 ELSE 0 END)
             FROM usage_log
             WHERE timestamp >= ?1",
        )
        .map_err(|e| Fault::internal("summary query failed").with_internal(e.to_string()))?;

    stmt.query_row(params![cutoff], |row| {
        Ok(UsageSummary {
            total_requests: row.get::<_, Option<i64>>(0)?.unwrap_or(0) as u64,
            ok_requests: row.get::<_, Option<i64>>(1)?.unwrap_or(0) as u64,
            fallback_requests: row.get::<_, Option<i64>>(2)?.unwrap_or(0) as u64,
            error_requests: row.get::<_, Option<i64>>(3)?.unwrap_or(0) as u64,
            hedge_lost_requests: row.get::<_, Option<i64>>(4)?.unwrap_or(0) as u64,
            total_input_tokens: row.get::<_, i64>(5)? as u64,
            total_output_tokens: row.get::<_, i64>(6)? as u64,
            total_cached_tokens: row.get::<_, i64>(7)? as u64,
            total_reasoning_tokens: row.get::<_, i64>(8)? as u64,
            total_cost_usd: row.get::<_, f64>(9)?,
            hedge_estimated_cost_usd: row.get::<_, f64>(10)?,
            avg_latency_ms: row.get::<_, f64>(11)?,
            vision_adapter_requests: row.get::<_, Option<i64>>(12)?.unwrap_or(0) as u64,
            dropped_logs,
        })
    })
    .map_err(|e| Fault::internal("summary read failed").with_internal(e.to_string()))
}

fn query_timeseries_from_conn(
    conn: &Connection,
    since_hours: i64,
) -> GatewayResult<Vec<TimeSeriesBucket>> {
    let cutoff = (Utc::now() - ChronoDuration::hours(since_hours.max(1))).to_rfc3339();
    let bucket_len = if since_hours <= 48 { 13 } else { 10 };
    let mut stmt = conn
        .prepare(
            "SELECT
                substr(timestamp, 1, ?1) AS bucket,
                COUNT(*),
                SUM(CASE WHEN outcome IN ('error', 'error_midstream') THEN 1 ELSE 0 END),
                COALESCE(SUM(input_tokens), 0),
                COALESCE(SUM(output_tokens), 0),
                COALESCE(SUM(estimated_cost_usd), 0.0)
             FROM usage_log
             WHERE timestamp >= ?2 AND outcome != 'hedge_lost'
             GROUP BY bucket
             ORDER BY bucket ASC",
        )
        .map_err(|e| Fault::internal("timeseries query failed").with_internal(e.to_string()))?;

    let rows = stmt
        .query_map(params![bucket_len, cutoff], |row| {
            Ok(TimeSeriesBucket {
                bucket: row.get(0)?,
                requests: row.get::<_, i64>(1)? as u64,
                errors: row.get::<_, Option<i64>>(2)?.unwrap_or(0) as u64,
                input_tokens: row.get::<_, i64>(3)? as u64,
                output_tokens: row.get::<_, i64>(4)? as u64,
                cost_usd: row.get(5)?,
            })
        })
        .map_err(|e| Fault::internal("timeseries query failed").with_internal(e.to_string()))?;

    let mut out = Vec::new();
    for r in rows {
        out.push(
            r.map_err(|e| Fault::internal("timeseries row failed").with_internal(e.to_string()))?,
        );
    }
    Ok(out)
}

fn build_task_groups(mut logs: Vec<RequestLogEntry>, limit: usize) -> Vec<TaskGroupSummary> {
    logs.reverse();
    let mut explicit_groups: HashMap<String, TaskGroupSummary> = HashMap::new();
    let mut heuristic_groups: Vec<TaskGroupSummary> = Vec::new();
    let mut active_by_key: HashMap<String, usize> = HashMap::new();

    for entry in logs {
        if entry.outcome == RequestOutcome::HedgeLost {
            continue;
        }
        if let Some(ref sid) = entry.session_id {
            let g = explicit_groups
                .entry(sid.clone())
                .or_insert_with(|| TaskGroupSummary {
                    task_id: sid.clone(),
                    key_name: entry.key_name.clone(),
                    is_estimated: false,
                    started_at: entry.timestamp,
                    ended_at: entry.timestamp,
                    request_count: 0,
                    fallback_count: 0,
                    error_count: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                    total_cost_usd: 0.0,
                    routes: Vec::new(),
                    models: Vec::new(),
                });
            accumulate_task(g, &entry);
        } else {
            let reuse_idx = active_by_key.get(&entry.key_name).copied().filter(|&idx| {
                let prev = &heuristic_groups[idx];
                (entry.timestamp - prev.ended_at).num_seconds() <= HEURISTIC_TASK_GAP_SECS
            });
            let idx = if let Some(i) = reuse_idx {
                i
            } else {
                let new_idx = heuristic_groups.len();
                heuristic_groups.push(TaskGroupSummary {
                    task_id: format!("est-{}-{}", entry.key_name, entry.timestamp.timestamp()),
                    key_name: entry.key_name.clone(),
                    is_estimated: true,
                    started_at: entry.timestamp,
                    ended_at: entry.timestamp,
                    request_count: 0,
                    fallback_count: 0,
                    error_count: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                    total_cost_usd: 0.0,
                    routes: Vec::new(),
                    models: Vec::new(),
                });
                active_by_key.insert(entry.key_name.clone(), new_idx);
                new_idx
            };
            accumulate_task(&mut heuristic_groups[idx], &entry);
        }
    }

    let mut all: Vec<TaskGroupSummary> = explicit_groups.into_values().collect();
    all.extend(heuristic_groups);
    all.sort_by_key(|a| std::cmp::Reverse(a.ended_at));
    all.truncate(limit.min(200));
    all
}

fn accumulate_task(g: &mut TaskGroupSummary, entry: &RequestLogEntry) {
    if entry.timestamp < g.started_at {
        g.started_at = entry.timestamp;
    }
    if entry.timestamp > g.ended_at {
        g.ended_at = entry.timestamp;
    }
    g.request_count += 1;
    if entry.outcome == RequestOutcome::FallbackOk {
        g.fallback_count += 1;
    }
    if matches!(
        entry.outcome,
        RequestOutcome::Error | RequestOutcome::ErrorMidstream
    ) {
        g.error_count += 1;
    }
    g.input_tokens = g
        .input_tokens
        .saturating_add(entry.input_tokens.unwrap_or(0));
    g.output_tokens = g
        .output_tokens
        .saturating_add(entry.output_tokens.unwrap_or(0));
    g.total_cost_usd += entry.estimated_cost_usd.unwrap_or(0.0);
    if !g.routes.contains(&entry.route) {
        g.routes.push(entry.route.clone());
    }
    if !g.models.contains(&entry.model) {
        g.models.push(entry.model.clone());
    }
}

pub(super) fn insert_log_batch(
    conn: &mut Connection,
    batch: &[RequestLogEntry],
) -> GatewayResult<()> {
    let tx = conn
        .transaction()
        .map_err(|e| Fault::internal("tx start failed").with_internal(e.to_string()))?;
    {
        let mut stmt = tx
            .prepare_cached(
                "INSERT OR REPLACE INTO usage_log (
                    id, timestamp, key_id, key_name, client_format, endpoint, route, provider_id,
                    model, status_code, outcome, attempts, latency_ms, ttfb_ms, input_tokens,
                    output_tokens, cached_input_tokens, reasoning_tokens, estimated_cost_usd,
                    vision_adapter_used, session_id, error_code, provider_key_id,
                    cache_write_input_tokens
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)",
            )
            .map_err(|e| Fault::internal("prepare failed").with_internal(e.to_string()))?;

        for e in batch {
            stmt.execute(params![
                e.id,
                e.timestamp.to_rfc3339(),
                e.key_id,
                e.key_name,
                e.client_format.as_str(),
                e.endpoint,
                e.route,
                e.provider_id,
                e.model,
                e.status_code as i64,
                e.outcome.as_str(),
                e.attempts as i64,
                e.latency_ms as i64,
                e.ttfb_ms.map(|v| v as i64),
                e.input_tokens.map(|v| v as i64),
                e.output_tokens.map(|v| v as i64),
                e.cached_input_tokens.map(|v| v as i64),
                e.reasoning_tokens.map(|v| v as i64),
                e.estimated_cost_usd,
                if e.vision_adapter_used { 1i64 } else { 0i64 },
                e.session_id,
                e.error_code,
                e.provider_key_id,
                e.cache_write_input_tokens.map(|v| v as i64),
            ])
            .map_err(|err| Fault::internal("log insert failed").with_internal(err.to_string()))?;
        }
    }
    tx.commit()
        .map_err(|e| Fault::internal("tx commit failed").with_internal(e.to_string()))?;
    Ok(())
}

pub(super) fn prune_expired_records(
    conn: &mut Connection,
    retention_days: i64,
) -> GatewayResult<usize> {
    let cutoff = (Utc::now() - ChronoDuration::days(retention_days.max(1))).to_rfc3339();
    let now = Utc::now().to_rfc3339();
    let deleted = conn
        .execute(
            "DELETE FROM usage_log WHERE timestamp < ?1",
            params![cutoff],
        )
        .map_err(|e| Fault::internal("prune usage_log failed").with_internal(e.to_string()))?;
    let _ = conn.execute(
        "DELETE FROM audit_log WHERE timestamp < ?1",
        params![cutoff],
    );
    let _ = conn.execute(
        "DELETE FROM vision_cache WHERE expires_at < ?1",
        params![now],
    );
    let _ = conn.execute(
        "DELETE FROM responses_state WHERE expires_at < ?1",
        params![now],
    );
    let _ = conn.execute(
        "DELETE FROM admin_sessions WHERE expires_at < ?1",
        params![now],
    );
    let _ = conn.execute(
        "DELETE FROM video_jobs WHERE updated_at < ?1",
        params![cutoff],
    );
    Ok(deleted)
}

fn row_to_log_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<RequestLogEntry> {
    let ts_raw: String = row.get(1)?;
    let fmt_raw: String = row.get(4)?;
    let outcome_raw: String = row.get(10)?;
    Ok(RequestLogEntry {
        id: row.get(0)?,
        timestamp: DateTime::parse_from_rfc3339(&ts_raw)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
        key_id: row.get(2)?,
        key_name: row.get(3)?,
        client_format: match fmt_raw.as_str() {
            "anthropic" => ApiFormat::Anthropic,
            "openai_responses" => ApiFormat::OpenAiResponses,
            "gemini" => ApiFormat::Gemini,
            _ => ApiFormat::OpenAiChat,
        },
        endpoint: row.get(5)?,
        route: row.get(6)?,
        provider_id: row.get(7)?,
        provider_key_id: row.get(22)?,
        model: row.get(8)?,
        status_code: row.get::<_, i64>(9)? as u16,
        outcome: match outcome_raw.as_str() {
            "fallback_ok" => RequestOutcome::FallbackOk,
            "error" => RequestOutcome::Error,
            "error_midstream" => RequestOutcome::ErrorMidstream,
            "client_disconnect" => RequestOutcome::ClientDisconnect,
            "hedge_lost" => RequestOutcome::HedgeLost,
            _ => RequestOutcome::Ok,
        },
        attempts: row.get::<_, i64>(11)? as u32,
        latency_ms: row.get::<_, i64>(12)? as u64,
        ttfb_ms: row.get::<_, Option<i64>>(13)?.map(|v| v as u64),
        input_tokens: row.get::<_, Option<i64>>(14)?.map(|v| v as u64),
        output_tokens: row.get::<_, Option<i64>>(15)?.map(|v| v as u64),
        cached_input_tokens: row.get::<_, Option<i64>>(16)?.map(|v| v as u64),
        cache_write_input_tokens: row.get::<_, Option<i64>>(23)?.map(|v| v as u64),
        reasoning_tokens: row.get::<_, Option<i64>>(17)?.map(|v| v as u64),
        estimated_cost_usd: row.get(18)?,
        vision_adapter_used: row.get::<_, i64>(19)? != 0,
        session_id: row.get(20)?,
        error_code: row.get(21)?,
    })
}
