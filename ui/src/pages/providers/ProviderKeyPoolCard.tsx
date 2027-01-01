import type { RefObject } from 'react';
import { RefreshCw, Search, Trash2, Upload } from 'lucide-react';
import type {
  ProviderConfig,
  ProviderHealthStatus,
  ProviderKeyTestResult,
  ProviderKeyView,
} from '../../api';
import { Badge, Button, CardHeader, GlassCard, SegmentedControl } from '../../components/ui';
import { fmtNum, fmtTokens, fmtUsd } from '../../utils/format';

function renderKeyStatusBadge(k: ProviderKeyView) {
  if (k.quota_exceeded || k.effective_status === 'quota_exceeded') {
    return <Badge tone="warn">QUOTA</Badge>;
  }
  if (k.in_cooldown || k.effective_status === 'cooldown') {
    return <Badge tone="warn">429 · {k.cooldown_remaining_secs || 1}s</Badge>;
  }
  if (k.status === 'disabled') {
    const reason = k.disable_reason || 'disabled';
    const isAuth = reason.includes('401') || reason.includes('403');
    return (
      <Badge tone="err" title={reason}>
        {isAuth ? 'AUTH' : 'DISABLED'}
      </Badge>
    );
  }
  return <Badge tone="ok">ACTIVE</Badge>;
}

export function ProviderKeyPoolCard({
  poolRef,
  providers,
  statusById,
  activeProvider,
  keys,
  keysLoading,
  poolFlash,
  filteredKeys,
  visibleSelected,
  allVisibleSelected,
  keySearch,
  setKeySearch,
  keyFilter,
  setKeyFilter,
  setSelectedKeyIds,
  testMap,
  busy,
  onSelectProvider,
  onTestAllKeys,
  onOpenImport,
  onBulkAction,
  onOpenDisableModal,
  onTestSingleKey,
  onEditKey,
  onDeleteSingleKey,
}: {
  poolRef?: RefObject<HTMLDivElement | null>;
  providers: ProviderConfig[];
  statusById: Map<string, ProviderHealthStatus>;
  activeProvider: ProviderConfig;
  keys: ProviderKeyView[];
  keysLoading: boolean;
  poolFlash: boolean;
  filteredKeys: ProviderKeyView[];
  visibleSelected: string[];
  allVisibleSelected: boolean;
  keySearch: string;
  setKeySearch: (v: string) => void;
  keyFilter: 'all' | 'active' | 'issues';
  setKeyFilter: (v: 'all' | 'active' | 'issues') => void;
  setSelectedKeyIds: (updater: string[] | ((prev: string[]) => string[])) => void;
  testMap: Record<string, ProviderKeyTestResult>;
  busy: boolean;
  onSelectProvider: (id: string) => void;
  onTestAllKeys: () => void;
  onOpenImport: () => void;
  onBulkAction: (action: 'enable' | 'disable' | 'delete' | 'clear_cooldown') => void;
  onOpenDisableModal: () => void;
  onTestSingleKey: (keyId: string) => void;
  onEditKey: (k: ProviderKeyView) => void;
  onDeleteSingleKey: (keyId: string) => void;
}) {
  return (
    <div ref={poolRef} data-active-pool={activeProvider.id} className="scroll-mt-4">
      <GlassCard className={`key-pool-card ${poolFlash ? 'key-pool-flash' : ''}`}>
        {providers.length > 1 && (
          <div
            role="tablist"
            aria-label="Switch provider key pool"
            className="flex items-center gap-1.5 overflow-x-auto no-scrollbar pb-3 mb-3 border-b border-[var(--line)]"
          >
            {providers.map((p) => {
              const selected = p.id === activeProvider.id;
              const st = statusById.get(p.id);
              const dotClass = !p.enabled
                ? 'bg-white/20'
                : st?.healthy === false
                  ? 'bg-[var(--err)]'
                  : 'bg-[var(--ok)]';
              return (
                <button
                  key={p.id}
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  onClick={() => onSelectProvider(p.id)}
                  className={`pool-switch-pill ${selected ? 'is-active' : ''}`}
                >
                  <span aria-hidden="true" className={`w-1.5 h-1.5 rounded-full shrink-0 ${dotClass}`} />
                  <span className="truncate">{p.name}</span>
                </button>
              );
            })}
          </div>
        )}

        <div key={activeProvider.id} className="gk-pool-swap">
          <CardHeader
            title={`Key Pool: ${activeProvider.name} (${activeProvider.id})`}
            subtitle={`Rotation: ${activeProvider.rotation} · masked to last 4 characters · encrypted at rest`}
            action={
              <>
                <Button size="sm" disabled={busy || keysLoading || keys.length === 0} onClick={onTestAllKeys}>
                  <RefreshCw className="w-3.5 h-3.5" aria-hidden="true" />
                  Test All Keys
                </Button>
                <Button size="sm" variant="primary" onClick={onOpenImport}>
                  <Upload className="w-3.5 h-3.5" aria-hidden="true" />
                  Bulk Import
                </Button>
              </>
            }
          />

          <div className="flex items-center justify-between gap-3 flex-wrap mb-3">
            <label className="gk-recessed flex items-center gap-2 px-3 h-9 w-full max-w-xs">
              <Search className="w-3.5 h-3.5 text-[var(--ink-muted)]" aria-hidden="true" />
              <span className="sr-only">Search by label or last 4 digits</span>
              <input
                type="search"
                value={keySearch}
                onChange={(e) => setKeySearch(e.target.value)}
                placeholder="Search label or last 4 digits..."
                className="bg-transparent border-none outline-none text-xs w-full text-[var(--ink)]"
              />
            </label>

            <SegmentedControl
              ariaLabel="Filter key status"
              value={keyFilter}
              onChange={setKeyFilter}
              options={[
                { value: 'all', label: `All (${keys.length})` },
                { value: 'active', label: 'Active' },
                { value: 'issues', label: 'Issues' },
              ]}
            />
          </div>

          {visibleSelected.length > 0 && (
            <div className="flex items-center justify-between gap-2 flex-wrap px-3.5 py-2 mb-3 rounded-full border border-[var(--accent-border)] bg-[var(--accent-soft)] text-xs">
              <span className="font-medium text-[var(--ink)]">{visibleSelected.length} selected</span>
              <div className="flex items-center gap-1.5 flex-wrap">
                <Button size="sm" disabled={busy} onClick={() => onBulkAction('clear_cooldown')}>
                  Clear Cooldown
                </Button>
                <Button size="sm" disabled={busy} onClick={() => onBulkAction('enable')}>
                  Enable
                </Button>
                <Button size="sm" disabled={busy} onClick={onOpenDisableModal}>
                  Disable
                </Button>
                <Button
                  size="sm"
                  variant="danger"
                  disabled={busy}
                  onClick={() => onBulkAction('delete')}
                >
                  <Trash2 className="w-3.5 h-3.5" aria-hidden="true" />
                  Delete
                </Button>
              </div>
            </div>
          )}

          {keysLoading ? (
            <div
              role="status"
              aria-live="polite"
              data-pool-loading="true"
              className="flex flex-col gap-2 py-2"
            >
              {[0, 1, 2].map((row) => (
                <div
                  key={row}
                  className="h-11 rounded-xl border border-[var(--line)] bg-white/[0.02] px-3 flex items-center gap-3"
                >
                  <span className="gk-skel-bar h-3 w-28" />
                  <span className="gk-skel-bar h-3 w-20" />
                  <span className="gk-skel-bar h-4 w-16 rounded-full ml-auto" />
                </div>
              ))}
            </div>
          ) : (
            <div className="gk-table-wrap">
              <table className="gk-table">
                <thead>
                  <tr>
                    <th className="w-8">
                      <input
                        type="checkbox"
                        aria-label="Select all visible keys"
                        checked={allVisibleSelected}
                        onChange={(e) => {
                          if (e.target.checked) {
                            setSelectedKeyIds(filteredKeys.map((k) => k.id));
                          } else {
                            setSelectedKeyIds([]);
                          }
                        }}
                      />
                    </th>
                    <th>Label</th>
                    <th>Key</th>
                    <th>Status</th>
                    <th className="text-right">Prio / W</th>
                    <th className="text-right">RPM / TPM</th>
                    <th className="text-right">Picks</th>
                    <th className="text-right">Spend / Quota</th>
                    <th className="text-right">Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredKeys.length === 0 ? (
                    <tr>
                      <td colSpan={9} className="text-center py-6 text-[var(--ink-muted)]">
                        No keys in this pool yet. Use <strong>Bulk Import</strong> to add keys.
                      </td>
                    </tr>
                  ) : (
                    filteredKeys.map((k) => {
                      const tr = testMap[k.id];
                      return (
                        <tr key={k.id}>
                          <td>
                            <input
                              type="checkbox"
                              aria-label={`Select ${k.label}`}
                              checked={visibleSelected.includes(k.id)}
                              onChange={(e) => {
                                setSelectedKeyIds((prev) =>
                                  e.target.checked
                                    ? [...prev, k.id]
                                    : prev.filter((x) => x !== k.id),
                                );
                              }}
                            />
                          </td>
                          <td>
                            <div className="font-semibold text-[var(--ink)]">{k.label}</div>
                            {k.disable_reason && (
                              <div className="text-[11px] text-[var(--err)] truncate max-w-[210px]">
                                {k.disable_reason}
                              </div>
                            )}
                          </td>
                          <td className="mono">****{k.last4}</td>
                          <td>
                            <div className="flex items-center gap-1.5">
                              {renderKeyStatusBadge(k)}
                              {tr && (
                                <Badge tone={tr.ok ? 'ok' : 'err'} title={tr.error ?? undefined}>
                                  {tr.ok ? `${tr.latency_ms}ms` : `HTTP ${tr.status_code}`}
                                </Badge>
                              )}
                            </div>
                          </td>
                          <td className="text-right mono">
                            {k.priority} / {k.weight}
                          </td>
                          <td className="text-right mono">
                            {k.rpm_limit || '∞'} / {k.tpm_limit ? fmtTokens(k.tpm_limit) : '∞'}
                          </td>
                          <td className="text-right mono">{fmtNum(k.total_picks)}</td>
                          <td className="text-right mono">
                            {fmtUsd(k.spent_usd)} /{' '}
                            {k.quota_limit_usd ? fmtUsd(k.quota_limit_usd) : '∞'}
                          </td>
                          <td className="text-right">
                            <div className="inline-flex items-center gap-1.5">
                              <Button size="sm" disabled={busy} onClick={() => onTestSingleKey(k.id)}>
                                Test
                              </Button>
                              <Button size="sm" onClick={() => onEditKey({ ...k })}>
                                Edit
                              </Button>
                              <Button
                                size="sm"
                                variant="danger"
                                disabled={busy}
                                onClick={() => onDeleteSingleKey(k.id)}
                              >
                                Delete
                              </Button>
                            </div>
                          </td>
                        </tr>
                      );
                    })
                  )}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </GlassCard>
    </div>
  );
}
