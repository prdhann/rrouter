import { useEffect, useState } from 'react';
import type {
  ClientKeyRecord,
  ProviderConfig,
  ProviderHealthStatus,
  RequestLogEntry,
  UsageSummary,
} from '../api';
import { BrandLoader } from '../components/BrandLoader';
import type { NavTab } from '../components/navConfig';
import { Badge, Button, GlassCard } from '../components/ui';
import { fmtNum, fmtTime, fmtTokens, fmtUsd } from '../utils/format';

type LaneVisualState = 'active' | 'fallback' | 'idle' | 'disabled';

export function OverviewPage({
  summary,
  providers,
  statuses,
  clientKeys,
  recentLogs,
  loadingLogs,
  onSelectLog,
  onNavigate,
}: {
  summary: UsageSummary | null;
  providers: ProviderConfig[];
  statuses: ProviderHealthStatus[];
  clientKeys: ClientKeyRecord[];
  recentLogs: RequestLogEntry[];
  loadingLogs: boolean;
  onSelectLog: (entry: RequestLogEntry) => void;
  onNavigate: (tab: NavTab) => void;
}) {
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [mobileTopoMode, setMobileTopoMode] = useState<'flow' | 'list'>('flow');

  useEffect(() => {
    const id = window.setInterval(() => setNowMs(Date.now()), 15_000);
    return () => window.clearInterval(id);
  }, []);

  const statusById = new Map<string, ProviderHealthStatus>();
  statuses.forEach((s) => statusById.set(s.provider_id, s));

  // Track recent traffic per provider (within last 60s) so only hit branches light up
  const activeCutoffMs = nowMs - 60_000;
  const hitByProvider = new Map<
    string,
    { count: number; latestTs: number; latestOutcome: RequestLogEntry['outcome'] }
  >();
  for (const log of recentLogs) {
    const ts = Date.parse(log.timestamp);
    if (!Number.isFinite(ts) || ts < activeCutoffMs) continue;
    const prev = hitByProvider.get(log.provider_id);
    if (!prev) {
      hitByProvider.set(log.provider_id, {
        count: 1,
        latestTs: ts,
        latestOutcome: log.outcome,
      });
    } else {
      prev.count += 1;
      if (ts >= prev.latestTs) {
        prev.latestTs = ts;
        prev.latestOutcome = log.outcome;
      }
    }
  }

  const visibleLanes = providers.slice(0, 4).map((p) => {
    const st = statusById.get(p.id);
    const degraded = st ? !st.healthy || st.cooldown_remaining_secs > 0 || st.misconfigured : false;
    const hit = hitByProvider.get(p.id);
    const hitActive = Boolean(hit) && p.enabled;
    const isFallback = degraded || hit?.latestOutcome === 'fallback_ok';

    const visualState: LaneVisualState = !p.enabled
      ? 'disabled'
      : isFallback
        ? 'fallback'
        : hitActive
          ? 'active'
          : 'idle';

    const stateLabel = !p.enabled
      ? 'disabled'
      : st?.misconfigured
        ? 'misconfigured'
        : st && st.cooldown_remaining_secs > 0
          ? `cooldown ${st.cooldown_remaining_secs}s`
          : st && !st.healthy
            ? 'fallback'
            : hitActive
              ? hit!.latestOutcome === 'fallback_ok'
                ? `fallback · ${hit!.count} hit`
                : `live · ${hit!.count} hit`
              : 'idle';

    return {
      id: p.id,
      name: p.name,
      endpoint: p.format,
      latency: st?.ewma_ttfb_ms != null ? `${fmtNum(st.ewma_ttfb_ms)} ms` : 'idle',
      state: stateLabel,
      degraded,
      enabled: p.enabled,
      hitActive,
      hitCount: hit?.count ?? 0,
      visualState,
    };
  });

  const activeKeys = clientKeys.filter((k) => k.active);
  const totalReq = summary?.total_requests ?? 0;
  const okOrFallback = (summary?.ok_requests ?? 0) + (summary?.fallback_requests ?? 0);
  const successRateLabel =
    totalReq > 0 ? `${((okOrFallback / totalReq) * 100).toFixed(2)}%` : 'No data';
  const avgLatencyLabel =
    totalReq > 0 && summary ? `${Math.round(summary.avg_latency_ms)} ms` : 'No data';
  const reqPerSec = totalReq > 0 ? `${(totalReq / 86400).toFixed(2)} req/s` : '0 req/s';
  const inputTokens = summary?.total_input_tokens ?? 0;
  const cachedTokens = summary?.total_cached_tokens ?? 0;
  const outputTokens = summary?.total_output_tokens ?? 0;
  const hasActiveTraffic = visibleLanes.some((lane) => lane.hitActive);

  // Proportional lane anchor points so Bezier paths meet the center of each lane row
  const laneYCoords = (count: number): number[] => {
    if (count <= 0) return [];
    return Array.from({ length: count }, (_, idx) =>
      Math.round(((idx + 0.5) / count) * 248),
    );
  };

  const yCoords = laneYCoords(visibleLanes.length);

  const laneStroke = (state: LaneVisualState) => {
    if (state === 'active') return '#e86f3a';
    if (state === 'fallback') return '#fbbf24';
    if (state === 'disabled') return 'rgba(255,255,255,0.12)';
    return 'rgba(255,255,255,0.22)';
  };

  const laneRowClass = (state: LaneVisualState) => {
    if (state === 'active') return 'lane-row lane-row-active';
    if (state === 'fallback') return 'lane-row lane-row-degraded';
    if (state === 'disabled') return 'lane-row opacity-60';
    return 'lane-row lane-row-idle';
  };

  const renderOutcomeBadge = (e: RequestLogEntry) => {
    if (e.outcome === 'ok') return <Badge tone="ok">200 OK</Badge>;
    if (e.outcome === 'fallback_ok') return <Badge tone="warn">FBK {e.status_code}</Badge>;
    if (e.outcome === 'client_disconnect') return <Badge tone="warn">DISC</Badge>;
    if (e.outcome === 'error_midstream') return <Badge tone="err">MID ERR</Badge>;
    if (e.outcome === 'hedge_lost') return <Badge tone="neu">HEDGE</Badge>;
    return <Badge tone="err">{e.status_code} ERR</Badge>;
  };

  return (
    <div className="flex flex-col gap-5">
      <div className="hero-split">
        <GlassCard interactive className="flex flex-col">
          <div className="flex items-start justify-between gap-3 flex-wrap mb-3 pb-3 border-b border-[var(--line)]">
            <div>
              <h2 className="text-[14.5px] font-medium text-[var(--ink)] m-0">
                Live routing topology
              </h2>
              <p className="text-xs text-[var(--ink-muted)] mt-1 mb-0">
                Client keys flow through rrouter core to upstream providers with automatic fallback.
              </p>
            </div>
            <div className="flex items-center gap-3 flex-wrap justify-between sm:justify-end">
              <div className="inline-flex items-center gap-3 text-[11px] text-[var(--ink-secondary)]">
                <span className="inline-flex items-center gap-1.5">
                  <span className="w-3 h-0 border-t-[1.8px] border-[var(--accent)] inline-block" />
                  Active
                </span>
                <span className="inline-flex items-center gap-1.5">
                  <span className="w-3 h-0 border-t-[1.8px] border-dashed border-[var(--warn)] inline-block" />
                  Fallback
                </span>
                <span className="inline-flex items-center gap-1.5">
                  <span className="w-3 h-0 border-t-[1.8px] border-white/25 inline-block" />
                  Idle
                </span>
              </div>
              {visibleLanes.length > 0 && (
                <div
                  className="topo-mobile-toggle"
                  role="group"
                  aria-label="Mobile topology view mode"
                >
                  <button
                    type="button"
                    aria-pressed={mobileTopoMode === 'flow'}
                    onClick={() => setMobileTopoMode('flow')}
                    className={`topo-toggle-btn ${mobileTopoMode === 'flow' ? 'is-active' : ''}`}
                  >
                    Flow
                  </button>
                  <button
                    type="button"
                    aria-pressed={mobileTopoMode === 'list'}
                    onClick={() => setMobileTopoMode('list')}
                    className={`topo-toggle-btn ${mobileTopoMode === 'list' ? 'is-active' : ''}`}
                  >
                    List
                  </button>
                </div>
              )}
            </div>
          </div>

          {visibleLanes.length === 0 ? (
            <div className="flex-1 flex flex-col items-center justify-center text-center py-10 gap-3">
              <p className="text-xs text-[var(--ink-secondary)] m-0 max-w-sm">
                No upstream providers configured yet. Add your first provider to activate routing
                topology.
              </p>
              <Button size="sm" onClick={() => onNavigate('providers')}>
                Add Provider
              </Button>
            </div>
          ) : (
            <>
              <div className="topo-wrap" aria-label="Routing topology diagram">
                <div className="topo-node">
                  <span className="text-[13px] font-medium text-[var(--ink)]">Client Keys</span>
                  {activeKeys.length === 0 ? (
                    <span className="mono text-[10.5px] text-[var(--ink-muted)]">
                      0 active keys
                    </span>
                  ) : (
                    activeKeys.slice(0, 2).map((k) => (
                      <span
                        key={k.id}
                        className="mono text-[10.5px] text-[var(--ink-muted)] truncate"
                      >
                        {k.key_prefix}...
                      </span>
                    ))
                  )}
                  {activeKeys.length > 2 && (
                    <span className="mono text-[10px] text-[var(--ink-muted)]">
                      +{activeKeys.length - 2} more
                    </span>
                  )}
                </div>

                <div className="relative h-full w-full flex items-center" aria-hidden="true">
                  <svg
                    className="w-full h-[120px] block overflow-visible"
                    viewBox="0 0 48 120"
                    preserveAspectRatio="none"
                  >
                    <line
                      x1="0"
                      y1="60"
                      x2="48"
                      y2="60"
                      stroke={hasActiveTraffic ? '#e86f3a' : 'rgba(255,255,255,0.22)'}
                      strokeWidth={hasActiveTraffic ? '1.8' : '1.4'}
                      vectorEffect="non-scaling-stroke"
                    />
                    {hasActiveTraffic && (
                      <path
                        data-traffic-pulse="true"
                        d="M0,60 L48,60"
                        fill="none"
                        pathLength={1}
                        className="rr-topo-beam"
                        stroke="#fff"
                        strokeWidth="2.2"
                        strokeLinecap="round"
                        vectorEffect="non-scaling-stroke"
                      />
                    )}
                  </svg>
                  <span
                    className={`topo-anchor-dot right-[-3px] ${
                      hasActiveTraffic ? 'is-active' : 'is-idle'
                    }`}
                  />
                </div>

                <div
                  className={`topo-node topo-node-core ${
                    hasActiveTraffic ? 'is-active' : 'is-idle'
                  }`}
                >
                  <span
                    className={`mono text-[9.5px] tracking-[0.08em] ${
                      hasActiveTraffic ? 'text-[var(--accent)]' : 'text-[var(--ink-muted)]'
                    }`}
                  >
                    {hasActiveTraffic ? 'ROUTING' : 'CORE'}
                  </span>
                  <span className="text-[15px] font-semibold text-[var(--ink)]">rrouter</span>
                  <span className="mono text-[10.5px] text-[var(--ink-secondary)]">
                    {reqPerSec}
                  </span>
                </div>

                <div className="relative h-full w-full flex items-center" aria-hidden="true">
                  <svg
                    className="w-full h-full min-h-[210px] block overflow-visible"
                    viewBox="0 0 76 248"
                    preserveAspectRatio="none"
                  >
                    {/* Draw idle/disabled paths first, active/fallback paths on top */}
                    {visibleLanes.map((lane, idx) => {
                      const y = yCoords[idx] ?? 124;
                      const path = `M0,124 C36,124 38,${y} 76,${y}`;
                      return (
                        <g key={lane.id} data-lane-id={lane.id} data-lane-state={lane.visualState}>
                          <path
                            d={path}
                            fill="none"
                            stroke={laneStroke(lane.visualState)}
                            strokeWidth={lane.hitActive ? '1.85' : '1.35'}
                            strokeDasharray={lane.visualState === 'fallback' ? '4 4' : undefined}
                            vectorEffect="non-scaling-stroke"
                          />
                          {lane.hitActive && (
                            <path
                              data-traffic-pulse="true"
                              d={path}
                              fill="none"
                              pathLength={1}
                              className={
                                lane.visualState === 'fallback'
                                  ? 'rr-topo-beam rr-topo-beam-fallback'
                                  : 'rr-topo-beam'
                              }
                              style={{ animationDelay: `${idx * 0.18}s` }}
                              stroke={lane.visualState === 'fallback' ? '#fde68a' : '#fff'}
                              strokeWidth="2.2"
                              strokeLinecap="round"
                              vectorEffect="non-scaling-stroke"
                            />
                          )}
                        </g>
                      );
                    })}
                  </svg>
                  <span
                    className={`topo-anchor-dot left-[-3px] ${
                      hasActiveTraffic ? 'is-active' : 'is-idle'
                    }`}
                  />
                </div>

                <div className="flex flex-col gap-2">
                  {visibleLanes.map((lane) => (
                    <div key={lane.id} className={laneRowClass(lane.visualState)}>
                      <div className="min-w-0">
                        <div className="text-[13px] font-medium text-[var(--ink)] truncate flex items-center gap-1.5">
                          <span
                            aria-hidden="true"
                            className={`topo-status-dot is-${lane.visualState}`}
                          />
                          <span className="truncate">{lane.name}</span>
                        </div>
                        <div className="mono text-[10.5px] text-[var(--ink-muted)] truncate pl-3.5">
                          {lane.endpoint}
                        </div>
                      </div>
                      <div className="text-right mono shrink-0">
                        <div className="text-xs text-[var(--ink)]">{lane.latency}</div>
                        <div
                          className={`text-[10.5px] ${
                            lane.visualState === 'active'
                              ? 'text-[var(--accent)]'
                              : lane.visualState === 'fallback'
                                ? 'text-[var(--warn)]'
                                : 'text-[var(--ink-muted)]'
                          }`}
                        >
                          {lane.state}
                        </div>
                      </div>
                    </div>
                  ))}
                </div>
              </div>

              <div className="topo-mobile-stack">
                {mobileTopoMode === 'flow' ? (
                  <div className="topo-m-tree" aria-label="Mobile routing flow">
                    <div className="topo-m-source">
                      <span className="text-[11.5px] font-medium text-[var(--ink)]">
                        Client Keys
                      </span>
                      <span className="mono text-[10.5px] text-[var(--ink-muted)]">
                        {activeKeys.length} active
                      </span>
                    </div>

                    <div
                      className={`topo-m-trunk ${hasActiveTraffic ? 'is-active' : ''}`}
                      aria-hidden="true"
                    >
                      {hasActiveTraffic && <span className="topo-m-streak" />}
                    </div>

                    <div
                      className={`topo-m-core ${hasActiveTraffic ? 'is-active' : 'is-idle'}`}
                    >
                      <span
                        className={`mono text-[9.5px] tracking-[0.08em] ${
                          hasActiveTraffic ? 'text-[var(--accent)]' : 'text-[var(--ink-muted)]'
                        }`}
                      >
                        {hasActiveTraffic ? 'ROUTING' : 'CORE'}
                      </span>
                      <span className="text-[13px] font-semibold text-[var(--ink)]">rrouter</span>
                      <span className="mono text-[10px] text-[var(--ink-secondary)]">
                        {reqPerSec}
                      </span>
                    </div>

                    <div className="topo-m-branches">
                      {visibleLanes.map((lane, idx) => (
                        <div
                          key={lane.id}
                          className={`topo-m-branch is-${lane.visualState}`}
                          data-mobile-lane-state={lane.visualState}
                        >
                          <div className="topo-m-rail" aria-hidden="true">
                            <span
                              className={`topo-m-elbow is-${lane.visualState} ${
                                idx === visibleLanes.length - 1 ? 'is-last' : ''
                              }`}
                            />
                            {lane.hitActive && (
                              <span
                                className={`topo-m-hstreak is-${lane.visualState}`}
                                style={{ animationDelay: `${idx * 0.16}s` }}
                              />
                            )}
                          </div>
                          <div className={`${laneRowClass(lane.visualState)} flex-1 min-w-0`}>
                            <div className="min-w-0">
                              <div className="text-[12.5px] font-medium text-[var(--ink)] truncate flex items-center gap-1.5">
                                <span
                                  aria-hidden="true"
                                  className={`topo-status-dot is-${lane.visualState}`}
                                />
                                <span className="truncate">{lane.name}</span>
                              </div>
                              <div className="mono text-[10px] text-[var(--ink-muted)] truncate pl-3.5">
                                {lane.endpoint}
                              </div>
                            </div>
                            <div className="text-right mono shrink-0">
                              <div className="text-[11.5px] text-[var(--ink)]">{lane.latency}</div>
                              <div
                                className={`text-[10px] ${
                                  lane.visualState === 'active'
                                    ? 'text-[var(--accent)]'
                                    : lane.visualState === 'fallback'
                                      ? 'text-[var(--warn)]'
                                      : 'text-[var(--ink-muted)]'
                                }`}
                              >
                                {lane.state}
                              </div>
                            </div>
                          </div>
                        </div>
                      ))}
                    </div>
                  </div>
                ) : (
                  visibleLanes.map((lane) => (
                    <div key={lane.id} className={laneRowClass(lane.visualState)}>
                      <div className="min-w-0">
                        <div className="text-[13px] font-medium text-[var(--ink)] truncate flex items-center gap-1.5">
                          <span
                            aria-hidden="true"
                            className={`topo-status-dot is-${lane.visualState}`}
                          />
                          <span className="truncate">{lane.name}</span>
                        </div>
                        <div className="mono text-[10.5px] text-[var(--ink-muted)] truncate pl-3.5">
                          {lane.endpoint}
                        </div>
                      </div>
                      <div className="text-right mono shrink-0">
                        <div className="text-xs text-[var(--ink)]">{lane.latency}</div>
                        <div
                          className={`text-[10.5px] ${
                            lane.visualState === 'active'
                              ? 'text-[var(--accent)]'
                              : lane.visualState === 'fallback'
                                ? 'text-[var(--warn)]'
                                : 'text-[var(--ink-muted)]'
                          }`}
                        >
                          {lane.state}
                        </div>
                      </div>
                    </div>
                  ))
                )}
              </div>
            </>
          )}
        </GlassCard>

        <div className="kpi-rail" aria-label="24-hour gateway metrics summary">
          <div className="kpi-block">
            <span className="text-[11.5px] text-[var(--ink-secondary)]">Success rate (24h)</span>
            <span className="kpi-value">{successRateLabel}</span>
            <span className="text-[11px] text-[var(--ink-muted)]">
              {fmtNum(summary?.error_requests ?? 0)} err · {fmtNum(summary?.fallback_requests ?? 0)}{' '}
              fallback
            </span>
          </div>

          <div className="kpi-block">
            <span className="text-[11.5px] text-[var(--ink-secondary)]">Avg latency (24h)</span>
            <span className="kpi-value">{avgLatencyLabel}</span>
            <span className="text-[11px] text-[var(--ink-muted)]">
              {fmtNum(totalReq)} logged req
            </span>
          </div>

          <div className="kpi-block">
            <span className="text-[11.5px] text-[var(--ink-secondary)]">Est. spend (24h)</span>
            <span className="kpi-value">{fmtUsd(summary?.total_cost_usd ?? 0)}</span>
            <div
              aria-label="Token and latency summary"
              className="grid grid-cols-2 gap-x-5 gap-y-1.5 pt-1.5 mt-1 border-t border-[var(--line)] text-[11px]"
            >
              <div className="flex items-baseline justify-between gap-1.5">
                <span className="text-[var(--ink-muted)]">Input</span>
                <span className="mono text-[var(--ink-secondary)]">{fmtTokens(inputTokens)}</span>
              </div>
              <div className="flex items-baseline justify-between gap-1.5">
                <span className="text-[var(--ink-muted)]">Cache</span>
                <span className="mono text-[var(--ink-secondary)]">{fmtTokens(cachedTokens)}</span>
              </div>
              <div className="flex items-baseline justify-between gap-1.5">
                <span className="text-[var(--ink-muted)]">Output</span>
                <span className="mono text-[var(--ink-secondary)]">{fmtTokens(outputTokens)}</span>
              </div>
              <div className="flex items-baseline justify-between gap-1.5">
                <span className="text-[var(--ink-muted)]">Avg ms</span>
                <span className="mono text-[var(--ink-secondary)]">
                  {totalReq > 0 && summary ? `${Math.round(summary.avg_latency_ms)} ms` : '-'}
                </span>
              </div>
            </div>
          </div>
        </div>
      </div>

      <section className="flex flex-col gap-2.5" aria-label="Recent requests">
        <div className="flex items-center justify-between gap-3 flex-wrap">
          <div>
            <h2 className="text-[14.5px] font-medium text-[var(--ink)] m-0">Recent requests</h2>
            <p className="text-xs text-[var(--ink-muted)] mt-0.5 mb-0">
              Select a row to open the trace drawer, fallback metadata, and cURL repro.
            </p>
          </div>
          <Button size="sm" onClick={() => onNavigate('logs')}>
            All logs
          </Button>
        </div>

        {loadingLogs && recentLogs.length === 0 ? (
          <GlassCard className="p-2">
            <BrandLoader compact label="Loading recent requests..." />
          </GlassCard>
        ) : recentLogs.length === 0 ? (
          <GlassCard className="py-8 px-4 text-center text-xs text-[var(--ink-muted)]">
            <div className="flex flex-col items-center gap-2.5">
              <span>No requests recorded in the last 24 hours.</span>
              <Button size="sm" onClick={() => onNavigate('cli')}>
                Copy CLI snippet to send a test request
              </Button>
            </div>
          </GlassCard>
        ) : (
          <div className="gk-table-wrap">
            <table className="gk-table">
              <thead>
                <tr>
                  <th>Status</th>
                  <th>Route</th>
                  <th>Upstream model</th>
                  <th className="text-right">Latency</th>
                  <th className="text-right">Tokens</th>
                  <th className="text-right">Cost</th>
                  <th className="text-right">Time</th>
                </tr>
              </thead>
              <tbody>
                {recentLogs.map((entry) => (
                  <tr
                    key={entry.id}
                    className="clickable-row"
                    tabIndex={0}
                    onClick={() => onSelectLog(entry)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter' || e.key === ' ') {
                        e.preventDefault();
                        onSelectLog(entry);
                      }
                    }}
                  >
                    <td>{renderOutcomeBadge(entry)}</td>
                    <td className="mono text-[var(--ink)] font-medium">{entry.route}</td>
                    <td className="mono">
                      {entry.provider_id}/{entry.model}
                    </td>
                    <td className="text-right mono">{fmtNum(entry.latency_ms)} ms</td>
                    <td className="text-right mono">
                      {fmtTokens((entry.input_tokens ?? 0) + (entry.output_tokens ?? 0))}
                    </td>
                    <td className="text-right mono">
                      {entry.estimated_cost_usd != null ? fmtUsd(entry.estimated_cost_usd) : '-'}
                    </td>
                    <td className="text-right mono">{fmtTime(entry.timestamp)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </div>
  );
}
