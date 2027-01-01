import { useId } from 'react';
import { Plus, Save, Trash2 } from 'lucide-react';
import type { PickStrategy, ProviderConfig, RouteConfig } from '../../api';
import { Button, Modal, Select } from '../../components/ui';

export function RouteEditorModal({
  open,
  busy,
  providers,
  routeForm,
  setRouteForm,
  onOpenProviders,
  onClose,
  onSave,
}: {
  open: boolean;
  busy: boolean;
  providers: ProviderConfig[];
  routeForm: RouteConfig;
  setRouteForm: (next: RouteConfig) => void;
  onOpenProviders?: () => void;
  onClose: () => void;
  onSave: () => void;
}) {
  const uid = useId();

  return (
    <Modal open={open} title="Configure Route" onClose={onClose} maxWidth="max-w-2xl">
      <div className="flex flex-col gap-3">
        <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
          <div>
            <label
              htmlFor={`${uid}-name`}
              className="block text-xs text-[var(--ink-secondary)] mb-1"
            >
              Route Name
            </label>
            <input
              id={`${uid}-name`}
              className="gk-input mono"
              placeholder="coding-main"
              value={routeForm.name}
              onChange={(e) => setRouteForm({ ...routeForm, name: e.target.value })}
            />
          </div>
          <div>
            <label
              htmlFor={`${uid}-pick`}
              className="block text-xs text-[var(--ink-secondary)] mb-1"
            >
              Pick Strategy
            </label>
            <Select
              id={`${uid}-pick`}
              ariaLabel="Pick Strategy"
              value={routeForm.pick}
              onChange={(val) => setRouteForm({ ...routeForm, pick: val as PickStrategy })}
              options={[
                { value: 'ordered', label: 'ordered' },
                { value: 'cheapest', label: 'cheapest' },
                { value: 'fastest', label: 'fastest' },
              ]}
            />
          </div>
          <div>
            <label
              htmlFor={`${uid}-desc`}
              className="block text-xs text-[var(--ink-secondary)] mb-1"
            >
              Description
            </label>
            <input
              id={`${uid}-desc`}
              className="gk-input"
              value={routeForm.description}
              onChange={(e) => setRouteForm({ ...routeForm, description: e.target.value })}
            />
          </div>
        </div>

        <div>
          <div className="flex flex-wrap items-center justify-between gap-2 mb-1.5">
            <span className="text-xs font-medium text-[var(--ink-secondary)]">
              Targets (lowest tier first)
            </span>
            {providers.length > 0 && (
              <Button
                size="sm"
                onClick={() =>
                  setRouteForm({
                    ...routeForm,
                    targets: [
                      ...routeForm.targets,
                      {
                        provider_id: providers[0]?.id ?? '',
                        model: providers[0]?.models[0] ?? '',
                        tier: 1,
                        weight: 1,
                      },
                    ],
                  })
                }
              >
                <Plus className="w-3 h-3" aria-hidden="true" />
                Add Target
              </Button>
            )}
          </div>

          {providers.length === 0 ? (
            <div className="px-3.5 py-3 rounded-xl border border-[var(--warn-border)] bg-[var(--warn-bg)] text-xs text-[var(--warn)] flex items-center justify-between gap-3 flex-wrap">
              <span>
                No upstream providers configured yet. Add at least one provider before creating
                route targets.
              </span>
              {onOpenProviders && (
                <Button size="sm" onClick={onOpenProviders}>
                  Open Providers
                </Button>
              )}
            </div>
          ) : (
            <div className="flex flex-col gap-2">
              <div className="grid grid-cols-12 gap-2 px-0.5 text-[11px] font-medium text-[var(--ink-muted)]">
                <span className="col-span-4">Provider</span>
                <span className="col-span-4">Model</span>
                <span className="col-span-2">Tier</span>
                <span className="col-span-2 text-right">Remove</span>
              </div>
              {routeForm.targets.map((t, idx) => (
                <div key={idx} className="grid grid-cols-12 gap-2 items-center">
                  <div className="col-span-4">
                    <Select
                      ariaLabel={`Target ${idx + 1} provider`}
                      value={t.provider_id}
                      onChange={(pid) => {
                        const prov = providers.find((p) => p.id === pid);
                        const next = [...routeForm.targets];
                        next[idx] = {
                          ...t,
                          provider_id: pid,
                          model: prov?.models[0] ?? t.model,
                        };
                        setRouteForm({ ...routeForm, targets: next });
                      }}
                      options={[
                        { value: '', label: 'Select provider...' },
                        ...providers.map((p) => ({ value: p.id, label: p.id })),
                      ]}
                    />
                  </div>
                  <input
                    aria-label={`Target ${idx + 1} model`}
                    className="gk-input mono col-span-4"
                    placeholder="model"
                    value={t.model}
                    onChange={(e) => {
                      const next = [...routeForm.targets];
                      next[idx] = { ...t, model: e.target.value };
                      setRouteForm({ ...routeForm, targets: next });
                    }}
                  />
                  <input
                    aria-label={`Target ${idx + 1} tier`}
                    type="number"
                    min={0}
                    max={9}
                    title="Priority tier (lower values are tried first)"
                    className="gk-input mono col-span-2"
                    placeholder="1"
                    value={t.tier}
                    onChange={(e) => {
                      const next = [...routeForm.targets];
                      next[idx] = { ...t, tier: Number(e.target.value) || 0 };
                      setRouteForm({ ...routeForm, targets: next });
                    }}
                  />
                  <div className="col-span-2 flex justify-end">
                    <button
                      type="button"
                      aria-label={`Remove target ${idx + 1}`}
                      disabled={routeForm.targets.length <= 1}
                      onClick={() =>
                        setRouteForm({
                          ...routeForm,
                          targets: routeForm.targets.filter((_, i) => i !== idx),
                        })
                      }
                      className="gk-btn gk-btn-danger gk-btn-icon !w-9 !h-9 !min-h-9"
                    >
                      <Trash2 className="w-3.5 h-3.5" aria-hidden="true" />
                    </button>
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>

        <div className="flex items-center gap-5 pt-0.5 text-xs text-[var(--ink)] flex-wrap">
          <label className="inline-flex items-center gap-2 cursor-pointer">
            <input
              type="checkbox"
              checked={routeForm.enabled}
              onChange={(e) => setRouteForm({ ...routeForm, enabled: e.target.checked })}
            />
            Route Enabled
          </label>
          <label className="inline-flex items-center gap-2 cursor-pointer">
            <input
              type="checkbox"
              checked={routeForm.sticky_session}
              onChange={(e) => setRouteForm({ ...routeForm, sticky_session: e.target.checked })}
            />
            Sticky Session
          </label>
        </div>

        <details className="gk-disclosure">
          <summary>Advanced (Retry, Hedge, Cache, Sticky TTL, Compression &amp; Vision Adapter)</summary>
          <div className="gk-disclosure-body">
            <div className="grid grid-cols-2 sm:grid-cols-4 gap-2.5">
              <div>
                <label
                  htmlFor={`${uid}-tries`}
                  className="block text-[11px] text-[var(--ink-secondary)] mb-1"
                >
                  Max Tries
                </label>
                <input
                  id={`${uid}-tries`}
                  type="number"
                  min={1}
                  className="gk-input mono"
                  value={routeForm.tries}
                  onChange={(e) =>
                    setRouteForm({ ...routeForm, tries: Number(e.target.value) || 1 })
                  }
                />
              </div>
              <div>
                <label
                  htmlFor={`${uid}-retry`}
                  className="block text-[11px] text-[var(--ink-secondary)] mb-1"
                >
                  Retry / Target
                </label>
                <input
                  id={`${uid}-retry`}
                  type="number"
                  min={0}
                  className="gk-input mono"
                  value={routeForm.retry_count}
                  onChange={(e) =>
                    setRouteForm({ ...routeForm, retry_count: Number(e.target.value) || 0 })
                  }
                />
              </div>
              <div>
                <label
                  htmlFor={`${uid}-hedge`}
                  className="block text-[11px] text-[var(--ink-secondary)] mb-1"
                >
                  Hedge Delay (ms)
                </label>
                <input
                  id={`${uid}-hedge`}
                  type="number"
                  min={0}
                  className="gk-input mono"
                  placeholder="off"
                  value={routeForm.hedge_delay_ms ?? ''}
                  onChange={(e) =>
                    setRouteForm({
                      ...routeForm,
                      hedge_delay_ms: e.target.value ? Number(e.target.value) : null,
                    })
                  }
                />
              </div>
              <div>
                <label
                  htmlFor={`${uid}-cache`}
                  className="block text-[11px] text-[var(--ink-secondary)] mb-1"
                >
                  Exact Cache TTL (s)
                </label>
                <input
                  id={`${uid}-cache`}
                  type="number"
                  min={0}
                  className="gk-input mono"
                  placeholder="off"
                  value={routeForm.exact_cache_ttl_secs ?? ''}
                  onChange={(e) =>
                    setRouteForm({
                      ...routeForm,
                      exact_cache_ttl_secs: e.target.value ? Number(e.target.value) : null,
                    })
                  }
                />
              </div>
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <div>
                <label
                  htmlFor={`${uid}-sticky`}
                  className="block text-[11px] text-[var(--ink-secondary)] mb-1"
                >
                  Sticky TTL (seconds)
                </label>
                <input
                  id={`${uid}-sticky`}
                  type="number"
                  min={10}
                  className="gk-input mono"
                  value={routeForm.sticky_ttl_secs}
                  onChange={(e) =>
                    setRouteForm({ ...routeForm, sticky_ttl_secs: Number(e.target.value) || 300 })
                  }
                />
              </div>
              <div>
                <label
                  htmlFor={`${uid}-compress`}
                  className="block text-[11px] text-[var(--ink-secondary)] mb-1"
                >
                  Tool Output Compression
                </label>
                <Select
                  id={`${uid}-compress`}
                  ariaLabel="Tool Output Compression"
                  value={
                    routeForm.compress_tool_output == null
                      ? 'default'
                      : routeForm.compress_tool_output
                        ? 'true'
                        : 'false'
                  }
                  onChange={(v) => {
                    setRouteForm({
                      ...routeForm,
                      compress_tool_output: v === 'default' ? null : v === 'true',
                    });
                  }}
                  options={[
                    { value: 'default', label: 'Use Default (Off)' },
                    { value: 'true', label: 'Enabled' },
                    { value: 'false', label: 'Disabled' },
                  ]}
                />
              </div>
            </div>

            <div className="pt-2 border-t border-[var(--line)] flex flex-col gap-2.5">
              <label className="inline-flex items-center gap-2 text-xs font-medium text-[var(--ink)] cursor-pointer">
                <input
                  type="checkbox"
                  checked={routeForm.vision_adapter.enabled}
                  onChange={(e) => {
                    const checked = e.target.checked;
                    const existing = routeForm.vision_adapter.vision_targets;
                    const nextTargets =
                      checked && existing.length === 0 && providers.length > 0
                        ? [
                            {
                              provider_id: providers[0].id,
                              model: providers[0].models[0] ?? '',
                              tier: 1,
                              weight: 1,
                            },
                          ]
                        : existing;
                    setRouteForm({
                      ...routeForm,
                      vision_adapter: {
                        ...routeForm.vision_adapter,
                        enabled: checked,
                        vision_targets: nextTargets,
                      },
                    });
                  }}
                />
                Vision Adapter (auto-describe images for non-vision models)
              </label>
              {routeForm.vision_adapter.enabled && (
                <div className="flex flex-col gap-2.5">
                  <div className="flex items-center justify-between gap-2 flex-wrap">
                    <div className="w-40">
                      <Select
                        ariaLabel="Vision adapter mode"
                        value={routeForm.vision_adapter.mode}
                        onChange={(val) =>
                          setRouteForm({
                            ...routeForm,
                            vision_adapter: {
                              ...routeForm.vision_adapter,
                              mode: val as 'describe' | 'ocr',
                            },
                          })
                        }
                        options={[
                          { value: 'describe', label: 'describe' },
                          { value: 'ocr', label: 'ocr' },
                        ]}
                      />
                    </div>
                    <Button
                      size="sm"
                      onClick={() =>
                        setRouteForm({
                          ...routeForm,
                          vision_adapter: {
                            ...routeForm.vision_adapter,
                            vision_targets: [
                              ...routeForm.vision_adapter.vision_targets,
                              {
                                provider_id: providers[0]?.id ?? '',
                                model: providers[0]?.models[0] ?? '',
                                tier: routeForm.vision_adapter.vision_targets.length + 1,
                                weight: 1,
                              },
                            ],
                          },
                        })
                      }
                    >
                      <Plus className="w-3 h-3" aria-hidden="true" />
                      Add Vision Target
                    </Button>
                  </div>

                  {routeForm.vision_adapter.vision_targets.length > 0 && (
                    <div className="flex flex-col gap-2">
                      <div className="grid grid-cols-12 gap-2 px-0.5 text-[11px] font-medium text-[var(--ink-muted)]">
                        <span className="col-span-4">Provider</span>
                        <span className="col-span-4">Model</span>
                        <span className="col-span-2">Tier</span>
                        <span className="col-span-2 text-right">Remove</span>
                      </div>
                      {routeForm.vision_adapter.vision_targets.map((vt, vIdx) => (
                        <div key={vIdx} className="grid grid-cols-12 gap-2 items-center">
                          <input
                            aria-label={`Vision provider ${vIdx + 1}`}
                            className="gk-input mono col-span-4"
                            placeholder="provider_id"
                            value={vt.provider_id}
                            onChange={(e) => {
                              const next = [...routeForm.vision_adapter.vision_targets];
                              next[vIdx] = { ...vt, provider_id: e.target.value };
                              setRouteForm({
                                ...routeForm,
                                vision_adapter: {
                                  ...routeForm.vision_adapter,
                                  vision_targets: next,
                                },
                              });
                            }}
                          />
                          <input
                            aria-label={`Vision model ${vIdx + 1}`}
                            className="gk-input mono col-span-4"
                            placeholder="vision model"
                            value={vt.model}
                            onChange={(e) => {
                              const next = [...routeForm.vision_adapter.vision_targets];
                              next[vIdx] = { ...vt, model: e.target.value };
                              setRouteForm({
                                ...routeForm,
                                vision_adapter: {
                                  ...routeForm.vision_adapter,
                                  vision_targets: next,
                                },
                              });
                            }}
                          />
                          <input
                            aria-label={`Vision tier ${vIdx + 1}`}
                            type="number"
                            min={0}
                            max={9}
                            className="gk-input mono col-span-2"
                            value={vt.tier}
                            onChange={(e) => {
                              const next = [...routeForm.vision_adapter.vision_targets];
                              next[vIdx] = { ...vt, tier: Number(e.target.value) || 0 };
                              setRouteForm({
                                ...routeForm,
                                vision_adapter: {
                                  ...routeForm.vision_adapter,
                                  vision_targets: next,
                                },
                              });
                            }}
                          />
                          <div className="col-span-2 flex justify-end">
                            <button
                              type="button"
                              aria-label={`Remove vision target ${vIdx + 1}`}
                              onClick={() =>
                                setRouteForm({
                                  ...routeForm,
                                  vision_adapter: {
                                    ...routeForm.vision_adapter,
                                    vision_targets:
                                      routeForm.vision_adapter.vision_targets.filter(
                                        (_, i) => i !== vIdx,
                                      ),
                                  },
                                })
                              }
                              className="gk-btn gk-btn-danger gk-btn-icon !w-9 !h-9 !min-h-9"
                            >
                              <Trash2 className="w-3.5 h-3.5" aria-hidden="true" />
                            </button>
                          </div>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              )}
            </div>
          </div>
        </details>

        <div className="flex justify-end gap-2 mt-2">
          <Button onClick={onClose}>Cancel</Button>
          <Button variant="primary" disabled={busy || providers.length === 0} onClick={onSave}>
            <Save className="w-3.5 h-3.5" aria-hidden="true" />
            {busy ? 'Saving...' : 'Save Route'}
          </Button>
        </div>
      </div>
    </Modal>
  );
}
