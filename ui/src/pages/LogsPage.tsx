import { useCallback, useEffect, useRef, useState } from 'react';
import { Download, Pause, Play, RefreshCw, RotateCcw } from 'lucide-react';
import {
  ApiError,
  api,
  type AuditLogEntry,
  type LogQueryParams,
  type RequestLogEntry,
} from '../api';
import { BrandLoader } from '../components/BrandLoader';
import {
  Badge,
  Button,
  CardHeader,
  GlassCard,
  SegmentedControl,
  Select,
} from '../components/ui';
import { fmtNum, fmtTime, fmtTokens, fmtUsd } from '../utils/format';
import { computeSseBackoffMs } from '../utils/sseBackoff';

type SseState = 'connecting' | 'connected' | 'reconnecting' | 'stopped' | 'paused';

export function LogsPage({
  notify,
  onSelectLog,
}: {
  notify: (msg: string) => void;
  onSelectLog?: (entry: RequestLogEntry) => void;
}) {
  const [subTab, setSubTab] = useState<'logs' | 'audit'>('logs');
  const [mode, setMode] = useState<'live' | 'history'>('live');
  const [paused, setPaused] = useState(false);
  const [sseState, setSseState] = useState<SseState>('connecting');
  const [disconnectReason, setDisconnectReason] = useState<string | null>(null);
  const [retryAttempt, setRetryAttempt] = useState(0);
  const [nextRetrySec, setNextRetrySec] = useState<number | null>(null);
  const [reconnectNonce, setReconnectNonce] = useState(0);

  const [liveRows, setLiveRows] = useState<RequestLogEntry[]>([]);
  const [historyRows, setHistoryRows] = useState<RequestLogEntry[]>([]);

  const [fKey, setFKey] = useState('');
  const [fProvider, setFProvider] = useState('');
  const [fRoute, setFRoute] = useState('');
  const [fOutcome, setFOutcome] = useState('');
  const [fHours, setFHours] = useState(24);

  const [auditRows, setAuditRows] = useState<AuditLogEntry[]>([]);
  const [auditAction, setAuditAction] = useState('');
  const [busy, setBusy] = useState(false);

  const retryCountRef = useRef(0);

  useEffect(() => {
    if (subTab !== 'logs' || mode !== 'live' || paused) {
      return;
    }

    let cancelled = false;
    let currentSource: EventSource | null = null;
    let reconnectTimer: number | null = null;

    const clearReconnectTimer = () => {
      if (reconnectTimer !== null) {
        window.clearTimeout(reconnectTimer);
        reconnectTimer = null;
      }
    };

    const diagnoseDisconnect = async (): Promise<{ reason: string; fatalAuth: boolean }> => {
      if (typeof navigator !== 'undefined' && navigator.onLine === false) {
        return { reason: 'Network connection offline', fatalAuth: false };
      }
      try {
        const me = await api.me();
        if (!me.authenticated) {
          return {
            reason: 'Admin session expired (401). Please sign in again.',
            fatalAuth: true,
          };
        }
        return {
          reason: 'SSE stream closed by server or proxy',
          fatalAuth: false,
        };
      } catch (err) {
        if (err instanceof ApiError) {
          if (err.status === 401 || err.status === 403) {
            return {
              reason: `Stream access denied (HTTP ${err.status})`,
              fatalAuth: true,
            };
          }
          if (err.status >= 500) {
            return {
              reason: err.message || `Server error (HTTP ${err.status})`,
              fatalAuth: false,
            };
          }
          return {
            reason: `Connection failed (HTTP ${err.status})`,
            fatalAuth: false,
          };
        }
        return {
          reason: 'Unable to reach rrouter server',
          fatalAuth: false,
        };
      }
    };

    const connect = () => {
      if (cancelled) return;
      clearReconnectTimer();
      setSseState(retryCountRef.current > 0 ? 'reconnecting' : 'connecting');

      const es = new EventSource('/admin/api/logs/stream', { withCredentials: true });
      currentSource = es;

      es.onopen = () => {
        if (cancelled) return;
        retryCountRef.current = 0;
        setRetryAttempt(0);
        setNextRetrySec(null);
        setDisconnectReason(null);
        setSseState('connected');
      };

      es.addEventListener('log', (ev) => {
        if (cancelled) return;
        try {
          const entry = JSON.parse((ev as MessageEvent).data) as RequestLogEntry;
          setLiveRows((prev) => {
            const dedup = prev.filter((x) => x.id !== entry.id);
            return [entry, ...dedup].slice(0, 200);
          });
        } catch {
          return;
        }
      });

      es.onerror = () => {
        if (cancelled) return;
        es.close();
        currentSource = null;

        void (async () => {
          const { reason, fatalAuth } = await diagnoseDisconnect();
          if (cancelled) return;

          setDisconnectReason(reason);
          if (fatalAuth) {
            setSseState('stopped');
            setNextRetrySec(null);
            return;
          }

          const delayMs = computeSseBackoffMs(retryCountRef.current);
          retryCountRef.current += 1;
          setRetryAttempt(retryCountRef.current);
          setNextRetrySec(Math.round(delayMs / 1000));
          setSseState('reconnecting');

          reconnectTimer = window.setTimeout(() => {
            connect();
          }, delayMs);
        })();
      };
    };

    retryCountRef.current = 0;
    connect();

    return () => {
      cancelled = true;
      clearReconnectTimer();
      if (currentSource) {
        currentSource.close();
        currentSource = null;
      }
    };
  }, [subTab, mode, paused, reconnectNonce]);

  const currentQuery = useCallback(
    (): LogQueryParams => ({
      limit: 150,
      key_name: fKey || undefined,
      provider_id: fProvider || undefined,
      route: fRoute || undefined,
      outcome: fOutcome || undefined,
      since_hours: fHours,
    }),
    [fKey, fProvider, fRoute, fOutcome, fHours],
  );

  const loadHistory = useCallback(async () => {
    setBusy(true);
    try {
      const rows = await api.logs(currentQuery());
      setHistoryRows(rows);
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to load logs');
    } finally {
      setBusy(false);
    }
  }, [currentQuery, notify]);

  const loadAudit = useCallback(async () => {
    setBusy(true);
    try {
      const rows = await api.auditLogs(auditAction, 150);
      setAuditRows(rows);
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to load audit logs');
    } finally {
      setBusy(false);
    }
  }, [auditAction, notify]);

  useEffect(() => {
    let cancelled = false;
    if (subTab === 'logs' && mode === 'history') {
      void (async () => {
        try {
          setBusy(true);
          const rows = await api.logs(currentQuery());
          if (!cancelled) setHistoryRows(rows);
        } catch (err) {
          if (!cancelled) notify(err instanceof Error ? err.message : 'Failed to load logs');
        } finally {
          if (!cancelled) setBusy(false);
        }
      })();
    } else if (subTab === 'audit') {
      void (async () => {
        try {
          setBusy(true);
          const rows = await api.auditLogs(auditAction, 150);
          if (!cancelled) setAuditRows(rows);
        } catch (err) {
          if (!cancelled) notify(err instanceof Error ? err.message : 'Failed to load audit logs');
        } finally {
          if (!cancelled) setBusy(false);
        }
      })();
    }
    return () => {
      cancelled = true;
    };
  }, [subTab, mode, currentQuery, auditAction, notify]);

  const handleExportCsv = async () => {
    setBusy(true);
    try {
      const blob = await api.exportLogsCsv(currentQuery());
      const objectUrl = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = objectUrl;
      a.download = 'rrouter-logs.csv';
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      window.setTimeout(() => URL.revokeObjectURL(objectUrl), 1000);
      notify('Downloaded rrouter-logs.csv');
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to export CSV logs');
    } finally {
      setBusy(false);
    }
  };

  const handleManualReconnect = () => {
    setDisconnectReason(null);
    setNextRetrySec(null);
    setRetryAttempt(0);
    setPaused(false);
    setReconnectNonce((n) => n + 1);
  };

  const renderOutcomeBadge = (e: RequestLogEntry) => {
    if (e.outcome === 'ok') return <Badge tone="ok">OK {e.status_code}</Badge>;
    if (e.outcome === 'fallback_ok') return <Badge tone="warn">FALLBACK {e.status_code}</Badge>;
    if (e.outcome === 'client_disconnect') return <Badge tone="warn">DISC</Badge>;
    if (e.outcome === 'error_midstream') return <Badge tone="err">MIDSTREAM</Badge>;
    if (e.outcome === 'hedge_lost') return <Badge tone="neu">HEDGE</Badge>;
    return <Badge tone="err">ERR {e.status_code}</Badge>;
  };

  const displayedLogs = mode === 'live' ? liveRows : historyRows;
  const effectiveSseState: SseState = paused ? 'paused' : sseState;

  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-center justify-between gap-3 flex-wrap">
        <SegmentedControl
          ariaLabel="Log view"
          value={subTab}
          onChange={setSubTab}
          options={[
            { value: 'logs', label: 'Request Logs' },
            { value: 'audit', label: 'Audit Trail' },
          ]}
        />
      </div>

      {subTab === 'logs' && (
        <GlassCard>
          <CardHeader
            title="Request Logs"
            subtitle="Real-time metadata stream without storing prompt/response bodies, with history filters and CSV export"
            action={
              <>
                <SegmentedControl
                  ariaLabel="Log mode"
                  value={mode}
                  onChange={setMode}
                  options={[
                    { value: 'live', label: 'Live SSE' },
                    { value: 'history', label: 'History Filter' },
                  ]}
                />
                {mode === 'live' ? (
                  <Button size="sm" onClick={() => setPaused((p) => !p)}>
                    {paused ? (
                      <Play className="w-3.5 h-3.5" aria-hidden="true" />
                    ) : (
                      <Pause className="w-3.5 h-3.5" aria-hidden="true" />
                    )}
                    {paused ? 'Resume' : 'Pause'}
                  </Button>
                ) : (
                  <Button size="sm" disabled={busy} onClick={() => void loadHistory()}>
                    <RefreshCw className="w-3.5 h-3.5" aria-hidden="true" />
                    Apply
                  </Button>
                )}
                <Button
                  size="sm"
                  variant={displayedLogs.length > 0 ? 'primary' : 'default'}
                  disabled={busy || displayedLogs.length === 0}
                  onClick={() => void handleExportCsv()}
                >
                  <Download className="w-3.5 h-3.5" aria-hidden="true" />
                  Export CSV
                </Button>
              </>
            }
          />

          {mode === 'live' ? (
            <div className="flex flex-col gap-2 mb-3">
              <div className="flex items-center justify-between gap-2 flex-wrap text-xs text-[var(--ink-secondary)]">
                <div className="flex items-center gap-2">
                  <span
                    className={`w-2 h-2 rounded-full inline-block ${
                      effectiveSseState === 'connected'
                        ? 'bg-[var(--ok)]'
                        : effectiveSseState === 'paused' || effectiveSseState === 'reconnecting'
                          ? 'bg-[var(--warn)]'
                          : effectiveSseState === 'stopped'
                            ? 'bg-[var(--err)]'
                            : 'bg-[var(--ink-muted)]'
                    }`}
                    aria-hidden="true"
                  />
                  <span>
                    {effectiveSseState === 'paused'
                      ? 'Stream paused'
                      : effectiveSseState === 'connected'
                        ? `Live SSE connected (${liveRows.length} buffered entries)`
                        : effectiveSseState === 'reconnecting'
                          ? `Reconnecting (attempt #${retryAttempt}${
                              nextRetrySec != null ? `, backoff ${nextRetrySec}s` : ''
                            })`
                          : effectiveSseState === 'stopped'
                            ? 'SSE stream stopped'
                            : 'Connecting SSE...'}
                  </span>
                </div>

                {(effectiveSseState === 'reconnecting' || effectiveSseState === 'stopped') && (
                  <Button size="sm" onClick={handleManualReconnect}>
                    <RotateCcw className="w-3.5 h-3.5" aria-hidden="true" />
                    Reconnect
                  </Button>
                )}
              </div>

              {disconnectReason && effectiveSseState !== 'connected' && effectiveSseState !== 'paused' && (
                <div
                  role="alert"
                  className="px-3.5 py-2 rounded-xl border border-[var(--warn-border)] bg-[var(--warn-bg)] text-[var(--warn)] text-xs"
                >
                  Disconnected: {disconnectReason}
                </div>
              )}
            </div>
          ) : (
            <div className="grid grid-cols-2 sm:grid-cols-5 gap-2.5 mb-3">
              <input
                aria-label="Filter client key"
                className="gk-input text-xs"
                placeholder="Client key..."
                value={fKey}
                onChange={(e) => setFKey(e.target.value)}
              />
              <input
                aria-label="Filter provider ID"
                className="gk-input mono text-xs"
                placeholder="Provider ID..."
                value={fProvider}
                onChange={(e) => setFProvider(e.target.value)}
              />
              <input
                aria-label="Filter route"
                className="gk-input mono text-xs"
                placeholder="Route..."
                value={fRoute}
                onChange={(e) => setFRoute(e.target.value)}
              />
              <Select
                ariaLabel="Filter outcome"
                className="text-xs"
                value={fOutcome}
                onChange={setFOutcome}
                options={[
                  { value: '', label: 'All Outcomes' },
                  { value: 'ok', label: 'ok' },
                  { value: 'fallback_ok', label: 'fallback_ok' },
                  { value: 'client_disconnect', label: 'client_disconnect' },
                  { value: 'error_midstream', label: 'error_midstream' },
                  { value: 'hedge_lost', label: 'hedge_lost' },
                  { value: 'error', label: 'error' },
                ]}
              />
              <Select
                ariaLabel="Filter time range"
                className="text-xs"
                value={String(fHours)}
                onChange={(v) => setFHours(Number(v) || 24)}
                options={[
                  { value: '24', label: 'Last 24 hours' },
                  { value: '168', label: 'Last 7 days' },
                  { value: '720', label: 'Last 30 days' },
                ]}
              />
            </div>
          )}

          {mode === 'history' && busy && historyRows.length === 0 ? (
            <BrandLoader compact label="Loading log history..." />
          ) : (
          <div className="gk-table-wrap">
            <table className="gk-table">
              <thead>
                <tr>
                  <th>Time</th>
                  <th>Key</th>
                  <th>Route</th>
                  <th>Provider / Key</th>
                  <th>Model</th>
                  <th>Outcome</th>
                  <th className="text-right">Latency</th>
                  <th className="text-right">Tokens</th>
                  <th className="text-right">Cost</th>
                </tr>
              </thead>
              <tbody>
                {displayedLogs.length === 0 ? (
                  <tr>
                    <td colSpan={9} className="text-center py-8 text-[var(--ink-muted)]">
                      No logs recorded yet.
                    </td>
                  </tr>
                ) : (
                  displayedLogs.map((e) => (
                    <tr
                      key={e.id}
                      className={onSelectLog ? 'clickable-row' : undefined}
                      tabIndex={onSelectLog ? 0 : undefined}
                      onClick={() => onSelectLog?.(e)}
                      onKeyDown={(ev) => {
                        if (onSelectLog && (ev.key === 'Enter' || ev.key === ' ')) {
                          ev.preventDefault();
                          onSelectLog(e);
                        }
                      }}
                    >
                      <td className="mono text-xs">{fmtTime(e.timestamp)}</td>
                      <td>{e.key_name || 'local'}</td>
                      <td className="mono text-[var(--ink)]">{e.route}</td>
                      <td className="mono text-xs">
                        {e.provider_id}
                        {e.provider_key_id ? ` · ${e.provider_key_id.slice(0, 6)}` : ''}
                      </td>
                      <td className="mono text-xs">{e.model}</td>
                      <td>{renderOutcomeBadge(e)}</td>
                      <td className="text-right mono">
                        {fmtNum(e.latency_ms)} ms
                        {e.ttfb_ms != null ? ` (${e.ttfb_ms})` : ''}
                      </td>
                      <td className="text-right mono">
                        {fmtTokens((e.input_tokens ?? 0) + (e.output_tokens ?? 0))}
                      </td>
                      <td className="text-right mono">
                        {e.estimated_cost_usd != null ? fmtUsd(e.estimated_cost_usd) : '-'}
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
          )}
        </GlassCard>
      )}

      {subTab === 'audit' && (
        <GlassCard>
          <CardHeader
            title="Admin & System Audit Trail"
            subtitle="Records admin sign-ins, provider/route/key changes, HTTP 401/403 auto-disables, and backup/restore events"
            action={
              <Button size="sm" variant="primary" disabled={busy} onClick={() => void loadAudit()}>
                <RefreshCw className="w-3.5 h-3.5" aria-hidden="true" />
                Reload
              </Button>
            }
          />

          <div className="flex items-center gap-2.5 mb-3 max-w-sm">
            <Select
              ariaLabel="Filter audit action"
              className="w-full text-xs"
              value={auditAction}
              onChange={setAuditAction}
              options={[
                { value: '', label: 'All Actions' },
                { value: 'provider_key.auto_disabled', label: 'provider_key.auto_disabled' },
                { value: 'admin.login', label: 'admin.login' },
                { value: 'admin.login_failed', label: 'admin.login_failed' },
                { value: 'provider.upsert', label: 'provider.upsert' },
                { value: 'provider_keys.import', label: 'provider_keys.import' },
                { value: 'route.upsert', label: 'route.upsert' },
                { value: 'client_key.create', label: 'client_key.create' },
                { value: 'alerts.update', label: 'alerts.update' },
                { value: 'db.backup', label: 'db.backup' },
                { value: 'db.restore', label: 'db.restore' },
              ]}
            />
          </div>

          {busy && auditRows.length === 0 ? (
            <BrandLoader compact label="Loading audit trail..." />
          ) : (
          <div className="gk-table-wrap">
            <table className="gk-table">
              <thead>
                <tr>
                  <th>Time</th>
                  <th>Actor</th>
                  <th>Action</th>
                  <th>Target</th>
                  <th>Detail</th>
                  <th>IP</th>
                </tr>
              </thead>
              <tbody>
                {auditRows.length === 0 ? (
                  <tr>
                    <td colSpan={6} className="text-center py-8 text-[var(--ink-muted)]">
                      No audit log entries found.
                    </td>
                  </tr>
                ) : (
                  auditRows.map((a) => (
                    <tr key={a.id}>
                      <td className="mono text-xs">{fmtTime(a.timestamp)}</td>
                      <td>{a.actor}</td>
                      <td>
                        <Badge
                          tone={
                            a.action.includes('failed') || a.action.includes('disabled')
                              ? 'err'
                              : 'neu'
                          }
                        >
                          {a.action}
                        </Badge>
                      </td>
                      <td className="mono text-xs text-[var(--ink)]">{a.target}</td>
                      <td className="text-xs max-w-[260px] truncate">{a.detail ?? '-'}</td>
                      <td className="mono text-xs">{a.ip_addr ?? '-'}</td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
          )}
        </GlassCard>
      )}
    </div>
  );
}
