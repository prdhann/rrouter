import { Activity, ArrowDownRight, DownloadCloud, Plus } from 'lucide-react';
import type { ProviderConfig, ProviderHealthStatus } from '../../api';
import { Badge, Button, CardHeader, GlassCard } from '../../components/ui';
import { fmtNum } from '../../utils/format';

export function ProviderListCard({
  providers,
  statusById,
  selectedProviderId,
  busy,
  onSelectProvider,
  onProbeAll,
  onProbeOne,
  onFetchModels,
  onNewProvider,
  onEditProvider,
  onDeleteProvider,
}: {
  providers: ProviderConfig[];
  statusById: Map<string, ProviderHealthStatus>;
  selectedProviderId: string;
  busy: boolean;
  onSelectProvider: (id: string) => void;
  onProbeAll: () => void;
  onProbeOne: (id: string) => void;
  onFetchModels: (id: string) => void;
  onNewProvider: () => void;
  onEditProvider: (p: ProviderConfig) => void;
  onDeleteProvider: (id: string) => void;
}) {
  return (
    <GlassCard>
      <CardHeader
        title="Upstream Providers"
        subtitle="Select a provider to manage its key pool, run health checks, or fetch models"
        action={
          <>
            <Button size="sm" disabled={busy || providers.length === 0} onClick={onProbeAll}>
              <Activity className="w-3.5 h-3.5" aria-hidden="true" />
              Health Check All
            </Button>
            <Button size="sm" variant="primary" onClick={onNewProvider}>
              <Plus className="w-3.5 h-3.5" aria-hidden="true" />
              Add Provider
            </Button>
          </>
        }
      />

      {providers.length === 0 ? (
        <div className="py-10 text-center text-xs text-[var(--ink-muted)]">
          No providers configured yet. Click{' '}
          <strong className="text-[var(--ink-secondary)]">Add Provider</strong> to get started.
        </div>
      ) : (
        <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
          {providers.map((p) => {
            const st = statusById.get(p.id);
            const selected = p.id === selectedProviderId;
            return (
              <div
                key={p.id}
                data-provider-card={p.id}
                data-selected={selected ? 'true' : 'false'}
                className={`gk-recessed p-3.5 transition-all ${
                  selected ? 'provider-card-selected' : 'hover:border-[var(--glass-border-hover)]'
                }`}
              >
                <div className="flex items-start justify-between gap-2">
                  <button
                    type="button"
                    onClick={() => onSelectProvider(p.id)}
                    aria-pressed={selected}
                    className="min-w-0 text-left bg-transparent border-none p-0 flex-1"
                  >
                    <div className="flex items-center gap-2 flex-wrap">
                      <span className="font-semibold text-sm text-[var(--ink)]">{p.name}</span>
                      <span className="mono text-xs text-[var(--ink-muted)]">({p.id})</span>
                      {selected ? (
                        <span className="provider-selected-pill">ACTIVE POOL</span>
                      ) : (
                        <Badge tone="neu">{p.rotation}</Badge>
                      )}
                    </div>
                    <div className="mono text-[11.5px] text-[var(--ink-secondary)] truncate mt-1">
                      {p.base_url}
                    </div>
                  </button>
                  {!p.enabled ? (
                    <Badge tone="neu">OFF</Badge>
                  ) : st?.healthy === false ? (
                    <Badge tone="err" title={st.last_error ?? undefined}>
                      {st.cooldown_remaining_secs > 0
                        ? `CD ${st.cooldown_remaining_secs}s`
                        : 'UNHEALTHY'}
                    </Badge>
                  ) : (
                    <Badge tone="ok">HEALTHY</Badge>
                  )}
                </div>

                <div className="flex items-center justify-between gap-2 flex-wrap mt-3 pt-2.5 border-t border-[var(--line)] text-xs text-[var(--ink-secondary)]">
                  <span className="mono">
                    {p.models.length} {p.models.length === 1 ? 'model' : 'models'} ·{' '}
                    {st?.ewma_ttfb_ms ? `${st.ewma_ttfb_ms.toFixed(0)} ms` : '- ms'} ·{' '}
                    {fmtNum(st?.total_requests ?? 0)} req
                  </span>
                  <div className="flex items-center gap-1.5 flex-wrap">
                    {!selected && (
                      <Button size="sm" onClick={() => onSelectProvider(p.id)}>
                        <ArrowDownRight className="w-3.5 h-3.5" aria-hidden="true" />
                        Keys
                      </Button>
                    )}
                    <Button size="sm" disabled={busy} onClick={() => onProbeOne(p.id)}>
                      Ping
                    </Button>
                    <Button size="sm" disabled={busy} onClick={() => onFetchModels(p.id)}>
                      <DownloadCloud className="w-3.5 h-3.5" aria-hidden="true" />
                      Models
                    </Button>
                    <Button size="sm" onClick={() => onEditProvider(p)}>
                      Edit
                    </Button>
                    <Button
                      size="sm"
                      variant="danger"
                      disabled={busy}
                      onClick={() => onDeleteProvider(p.id)}
                    >
                      Delete
                    </Button>
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      )}
    </GlassCard>
  );
}
