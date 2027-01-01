import { useEffect, useMemo, useState } from 'react';
import {
  api,
  type ClientBudgetStatus,
  type TaskGroupSummary,
  type TimeSeriesBucket,
} from '../api';
import { BrandLoader } from '../components/BrandLoader';
import {
  Badge,
  CardHeader,
  GlassCard,
  ProgressBar,
  SegmentedControl,
} from '../components/ui';
import { fmtDateTime, fmtNum, fmtTokens, fmtUsd } from '../utils/format';

function catmullRomPath(pts: Array<{ x: number; y: number }>): string {
  if (pts.length === 0) return '';
  if (pts.length === 1) return `M${pts[0].x},${pts[0].y}`;
  let d = `M${pts[0].x.toFixed(1)},${pts[0].y.toFixed(1)}`;
  for (let i = 0; i < pts.length - 1; i++) {
    const p0 = pts[i === 0 ? i : i - 1];
    const p1 = pts[i];
    const p2 = pts[i + 1];
    const p3 = pts[i + 2 < pts.length ? i + 2 : i + 1];
    const cp1x = p1.x + (p2.x - p0.x) / 6;
    const cp1y = p1.y + (p2.y - p0.y) / 6;
    const cp2x = p2.x - (p3.x - p1.x) / 6;
    const cp2y = p2.y - (p3.y - p1.y) / 6;
    d += ` C${cp1x.toFixed(1)},${cp1y.toFixed(1)} ${cp2x.toFixed(1)},${cp2y.toFixed(1)} ${p2.x.toFixed(1)},${p2.y.toFixed(1)}`;
  }
  return d;
}

export function UsagePage({
  budgets,
  notify,
}: {
  budgets: ClientBudgetStatus[];
  notify: (msg: string) => void;
}) {
  const [range, setRange] = useState<'24' | '168' | '720'>('24');
  const [series, setSeries] = useState<TimeSeriesBucket[]>([]);
  const [tasks, setTasks] = useState<TaskGroupSummary[]>([]);
  const [loadedRange, setLoadedRange] = useState<string | null>(null);
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);

  const loading = loadedRange !== range;

  useEffect(() => {
    let cancelled = false;
    const hours = Number(range);
    void (async () => {
      try {
        const [ts, tg] = await Promise.all([api.timeseries(hours), api.tasks(hours, 50)]);
        if (!cancelled) {
          setSeries(ts);
          setTasks(tg);
        }
      } catch (err) {
        if (!cancelled) {
          notify(err instanceof Error ? err.message : 'Failed to load usage data');
        }
      } finally {
        if (!cancelled) setLoadedRange(range);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [range, notify]);

  const quotaRows = useMemo(() => {
    const out: Array<{ key: string; label: string; used: number; limit: number; text: string }> = [];
    budgets.forEach((b) => {
      if (b.daily_token_limit && b.daily_token_limit > 0) {
        out.push({
          key: `${b.key_id}-dt`,
          label: `${b.key_name} · Daily tokens`,
          used: b.daily_tokens_used,
          limit: b.daily_token_limit,
          text: `${fmtTokens(b.daily_tokens_used)} / ${fmtTokens(b.daily_token_limit)}`,
        });
      }
      if (b.monthly_token_limit && b.monthly_token_limit > 0) {
        out.push({
          key: `${b.key_id}-mt`,
          label: `${b.key_name} · Monthly tokens`,
          used: b.monthly_tokens_used,
          limit: b.monthly_token_limit,
          text: `${fmtTokens(b.monthly_tokens_used)} / ${fmtTokens(b.monthly_token_limit)}`,
        });
      }
      if (b.daily_budget_usd && b.daily_budget_usd > 0) {
        out.push({
          key: `${b.key_id}-du`,
          label: `${b.key_name} · Daily USD`,
          used: b.daily_spent_usd,
          limit: b.daily_budget_usd,
          text: `${fmtUsd(b.daily_spent_usd)} / ${fmtUsd(b.daily_budget_usd)}`,
        });
      }
      if (b.monthly_budget_usd && b.monthly_budget_usd > 0) {
        out.push({
          key: `${b.key_id}-mu`,
          label: `${b.key_name} · Monthly USD`,
          used: b.monthly_spent_usd,
          limit: b.monthly_budget_usd,
          text: `${fmtUsd(b.monthly_spent_usd)} / ${fmtUsd(b.monthly_budget_usd)}`,
        });
      }
    });
    return out;
  }, [budgets]);

  const chartGeom = useMemo(() => {
    const w = 640;
    const h = 210;
    const left = 46;
    const right = 624;
    const top = 22;
    const bottom = 172;
    const maxReq = Math.max(4, ...series.map((s) => s.requests));

    const reqPts = series.map((s, idx) => {
      const x =
        series.length <= 1
          ? (left + right) / 2
          : left + (idx / (series.length - 1)) * (right - left);
      const y = bottom - (s.requests / maxReq) * (bottom - top);
      return { x, y, bucket: s };
    });

    const errPts = series.map((s, idx) => {
      const x =
        series.length <= 1
          ? (left + right) / 2
          : left + (idx / (series.length - 1)) * (right - left);
      const y = bottom - (s.errors / maxReq) * (bottom - top);
      return { x, y };
    });

    return {
      w,
      h,
      left,
      right,
      top,
      bottom,
      maxReq,
      reqPts,
      reqPath: catmullRomPath(reqPts),
      errPath: catmullRomPath(errPts),
    };
  }, [series]);

  const activePoint = hoverIdx != null ? chartGeom.reqPts[hoverIdx] : null;

  return (
    <div className="flex flex-col gap-4">
      <div className="grid grid-cols-1 xl:grid-cols-12 gap-4">
        <GlassCard className="xl:col-span-7">
          <CardHeader
            title="Request Trend"
            subtitle="Total requests and errors per time bucket"
            action={
              <SegmentedControl
                ariaLabel="Time range"
                value={range}
                onChange={setRange}
                options={[
                  { value: '24', label: '24h' },
                  { value: '168', label: '7d' },
                  { value: '720', label: '30d' },
                ]}
              />
            }
          />

          {loading && series.length === 0 ? (
            <BrandLoader compact label="Loading usage trend..." />
          ) : series.length === 0 ? (
            <div className="py-12 text-center text-xs text-[var(--ink-muted)]">
              No request activity recorded in this time range.
            </div>
          ) : (
            <div>
              {activePoint && (
                <div className="mono text-xs text-[#9ca3af] mb-2 flex items-center gap-3 flex-wrap">
                  <span className="text-[#f3f4f6]">{activePoint.bucket.bucket}</span>
                  <span>req: {fmtNum(activePoint.bucket.requests)}</span>
                  <span>err: {fmtNum(activePoint.bucket.errors)}</span>
                  <span>
                    tok:{' '}
                    {fmtTokens(
                      activePoint.bucket.input_tokens + activePoint.bucket.output_tokens,
                    )}
                  </span>
                  <span>cost: {fmtUsd(activePoint.bucket.cost_usd)}</span>
                </div>
              )}
              <svg
                viewBox={`0 0 ${chartGeom.w} ${chartGeom.h}`}
                className="w-full h-auto block"
                role="img"
                aria-label="Request timeseries chart"
                onMouseLeave={() => setHoverIdx(null)}
              >
                {[0, 0.33, 0.66, 1].map((ratio, idx) => {
                  const y = chartGeom.top + ratio * (chartGeom.bottom - chartGeom.top);
                  const val = Math.round(chartGeom.maxReq * (1 - ratio));
                  return (
                    <g key={idx}>
                      <line
                        x1={chartGeom.left}
                        y1={y}
                        x2={chartGeom.right}
                        y2={y}
                        stroke="var(--grid)"
                        strokeWidth="1"
                      />
                      <text
                        x="2"
                        y={y + 4}
                        fill="var(--dim)"
                        fontSize="11"
                        fontFamily="var(--font-mono)"
                      >
                        {val}
                      </text>
                    </g>
                  );
                })}

                {chartGeom.reqPath && (
                  <path
                    d={chartGeom.reqPath}
                    fill="none"
                    stroke="var(--chart-1)"
                    strokeWidth="2"
                    strokeLinecap="round"
                  />
                )}
                {chartGeom.errPath && (
                  <path
                    d={chartGeom.errPath}
                    fill="none"
                    stroke="var(--chart-4)"
                    strokeWidth="1.5"
                    strokeDasharray="4 4"
                    strokeLinecap="round"
                  />
                )}

                {chartGeom.reqPts.map((pt, idx) => (
                  <g key={idx}>
                    <circle
                      cx={pt.x}
                      cy={pt.y}
                      r={hoverIdx === idx ? 4.5 : 2.8}
                      fill="var(--chart-1)"
                    />
                    <rect
                      x={pt.x - 12}
                      y={chartGeom.top}
                      width={24}
                      height={chartGeom.bottom - chartGeom.top}
                      fill="transparent"
                      onMouseEnter={() => setHoverIdx(idx)}
                    />
                  </g>
                ))}

                {chartGeom.reqPts.length > 0 && (
                  <g fill="var(--dim)" fontSize="10.5" fontFamily="var(--font-mono)">
                    <text x={chartGeom.left} y="196">
                      {chartGeom.reqPts[0].bucket.bucket.slice(5, 16)}
                    </text>
                    {chartGeom.reqPts.length > 1 && (
                      <text x={chartGeom.right} y="196" textAnchor="end">
                        {chartGeom.reqPts[chartGeom.reqPts.length - 1].bucket.bucket.slice(5, 16)}
                      </text>
                    )}
                  </g>
                )}
              </svg>
            </div>
          )}
        </GlassCard>

        <GlassCard className="xl:col-span-5">
          <CardHeader
            title="Quota Tracker"
            subtitle="80% warning · HTTP 429 hard stop at 100%"
          />

          {quotaRows.length === 0 ? (
            <div className="py-10 text-center text-xs text-[var(--ink-muted)] leading-relaxed">
              No Client API Keys have USD or token quota limits yet. Configure limits in{' '}
              <strong className="text-[var(--ink-secondary)]">Endpoint Keys</strong>.
            </div>
          ) : (
            <div className="flex flex-col gap-3.5">
              {quotaRows.map((row) => (
                <ProgressBar
                  key={row.key}
                  label={row.label}
                  used={row.used}
                  limit={row.limit}
                  valueText={row.text}
                />
              ))}
            </div>
          )}
        </GlassCard>
      </div>

      <GlassCard>
        <CardHeader
          title="Task Groups"
          subtitle="Groups related agent requests by x-session-id or time window"
        />

        <div className="gk-table-wrap">
          <table className="gk-table">
            <thead>
              <tr>
                <th>Task / Session</th>
                <th>Client Key</th>
                <th>Started</th>
                <th className="text-right">Req</th>
                <th className="text-right">Fallback</th>
                <th className="text-right">Tokens</th>
                <th className="text-right">Cost</th>
                <th>Models</th>
              </tr>
            </thead>
            <tbody>
              {tasks.length === 0 ? (
                <tr>
                  <td colSpan={8} className="text-center py-6 text-[var(--ink-muted)]">
                    No tasks recorded in this time range.
                  </td>
                </tr>
              ) : (
                tasks.map((t) => (
                  <tr key={t.task_id}>
                    <td className="mono text-[#f3f4f6]">
                      {t.task_id.slice(0, 22)}{' '}
                      {t.is_estimated && <Badge tone="neu">est</Badge>}
                    </td>
                    <td>{t.key_name}</td>
                    <td className="mono text-xs">{fmtDateTime(t.started_at)}</td>
                    <td className="text-right mono">{fmtNum(t.request_count)}</td>
                    <td className="text-right mono">{fmtNum(t.fallback_count)}</td>
                    <td className="text-right mono">
                      {fmtTokens(t.input_tokens + t.output_tokens)}
                    </td>
                    <td className="text-right mono">{fmtUsd(t.total_cost_usd)}</td>
                    <td className="mono text-xs truncate max-w-[200px]">
                      {t.models.join(', ')}
                    </td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      </GlassCard>
    </div>
  );
}
