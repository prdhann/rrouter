import { useId, useState } from 'react';
import { Plus } from 'lucide-react';
import { api, type ModelPrice, type ProviderConfig } from '../../api';
import { Button, CardHeader, GlassCard, Modal } from '../../components/ui';

function defaultPrice(providers: ProviderConfig[]): ModelPrice {
  return {
    provider_id: providers[0]?.id ?? '',
    model: providers[0]?.models[0] ?? '',
    input_per_million: 0,
    output_per_million: 0,
    cached_input_per_million: 0,
    cache_write_per_million: 0,
    reasoning_per_million: 0,
    image_per_unit: 0,
    audio_per_million_chars: 0,
    audio_per_minute: 0,
    video_per_second: 0,
  };
}

export function PricesSection({
  prices,
  providers,
  busy,
  setBusy,
  onRefresh,
  notify,
}: {
  prices: ModelPrice[];
  providers: ProviderConfig[];
  busy: boolean;
  setBusy: (b: boolean) => void;
  onRefresh: () => Promise<void>;
  notify: (msg: string) => void;
}) {
  const uid = useId();
  const [priceModalOpen, setPriceModalOpen] = useState(false);
  const [priceForm, setPriceForm] = useState<ModelPrice>(() => defaultPrice(providers));

  const handleSavePrice = async () => {
    if (!priceForm.provider_id.trim() || !priceForm.model.trim()) return;
    setBusy(true);
    try {
      await api.savePrice({
        ...priceForm,
        provider_id: priceForm.provider_id.trim(),
        model: priceForm.model.trim(),
      });
      setPriceModalOpen(false);
      notify('Model pricing saved');
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to save pricing');
    } finally {
      setBusy(false);
    }
  };

  const handleDeletePrice = async (p: ModelPrice) => {
    setBusy(true);
    try {
      await api.deletePrice(p.provider_id, p.model);
      notify('Pricing deleted');
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to delete pricing');
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <GlassCard>
        <CardHeader
          title="Model & Media Pricing (USD)"
          subtitle="Used by cheapest routing, log cost estimation, and USD budget enforcement"
          action={
            <Button
              size="sm"
              variant="primary"
              onClick={() => {
                setPriceForm(defaultPrice(providers));
                setPriceModalOpen(true);
              }}
            >
              <Plus className="w-3.5 h-3.5" aria-hidden="true" />
              Add Pricing
            </Button>
          }
        />

        <div className="gk-table-wrap">
          <table className="gk-table">
            <thead>
              <tr>
                <th>Provider / Model</th>
                <th className="text-right">In / 1M</th>
                <th className="text-right">Out / 1M</th>
                <th className="text-right">Cache / 1M</th>
                <th className="text-right">Reason / 1M</th>
                <th className="text-right">Media</th>
                <th className="text-right">Actions</th>
              </tr>
            </thead>
            <tbody>
              {prices.length === 0 ? (
                <tr>
                  <td colSpan={7} className="text-center py-6 text-[var(--ink-muted)]">
                    No model pricing configured yet.
                  </td>
                </tr>
              ) : (
                prices.map((p) => (
                  <tr key={`${p.provider_id}/${p.model}`}>
                    <td className="mono font-semibold text-[var(--ink)]">
                      {p.provider_id}/{p.model}
                    </td>
                    <td className="text-right mono">${p.input_per_million}</td>
                    <td className="text-right mono">${p.output_per_million}</td>
                    <td className="text-right mono">${p.cached_input_per_million}</td>
                    <td className="text-right mono">${p.reasoning_per_million}</td>
                    <td className="text-right mono text-xs">
                      img ${p.image_per_unit} · min ${p.audio_per_minute} · vid ${p.video_per_second}
                    </td>
                    <td className="text-right">
                      <div className="inline-flex gap-1.5">
                        <Button
                          size="sm"
                          onClick={() => {
                            setPriceForm({ ...p });
                            setPriceModalOpen(true);
                          }}
                        >
                          Edit
                        </Button>
                        <Button
                          size="sm"
                          variant="danger"
                          disabled={busy}
                          onClick={() => void handleDeletePrice(p)}
                        >
                          Delete
                        </Button>
                      </div>
                    </td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      </GlassCard>

      <Modal
        open={priceModalOpen}
        title="Model & Media Pricing"
        onClose={() => setPriceModalOpen(false)}
      >
        <div className="flex flex-col gap-3">
          <div className="grid grid-cols-2 gap-3">
            <div>
              <label
                htmlFor={`${uid}-pid`}
                className="block text-xs text-[var(--ink-secondary)] mb-1"
              >
                Provider ID
              </label>
              <input
                id={`${uid}-pid`}
                className="gk-input mono"
                value={priceForm.provider_id}
                onChange={(e) => setPriceForm({ ...priceForm, provider_id: e.target.value })}
              />
            </div>
            <div>
              <label
                htmlFor={`${uid}-model`}
                className="block text-xs text-[var(--ink-secondary)] mb-1"
              >
                Model
              </label>
              <input
                id={`${uid}-model`}
                className="gk-input mono"
                value={priceForm.model}
                onChange={(e) => setPriceForm({ ...priceForm, model: e.target.value })}
              />
            </div>
          </div>
          <div className="grid grid-cols-2 sm:grid-cols-4 gap-2.5">
            <div>
              <label
                htmlFor={`${uid}-in`}
                className="block text-[11px] text-[var(--ink-secondary)] mb-1"
              >
                Input $/1M
              </label>
              <input
                id={`${uid}-in`}
                type="number"
                step="0.01"
                className="gk-input mono"
                value={priceForm.input_per_million}
                onChange={(e) =>
                  setPriceForm({ ...priceForm, input_per_million: Number(e.target.value) || 0 })
                }
              />
            </div>
            <div>
              <label
                htmlFor={`${uid}-out`}
                className="block text-[11px] text-[var(--ink-secondary)] mb-1"
              >
                Output $/1M
              </label>
              <input
                id={`${uid}-out`}
                type="number"
                step="0.01"
                className="gk-input mono"
                value={priceForm.output_per_million}
                onChange={(e) =>
                  setPriceForm({ ...priceForm, output_per_million: Number(e.target.value) || 0 })
                }
              />
            </div>
            <div>
              <label
                htmlFor={`${uid}-cached`}
                className="block text-[11px] text-[var(--ink-secondary)] mb-1"
              >
                Cached $/1M
              </label>
              <input
                id={`${uid}-cached`}
                type="number"
                step="0.01"
                className="gk-input mono"
                value={priceForm.cached_input_per_million}
                onChange={(e) =>
                  setPriceForm({
                    ...priceForm,
                    cached_input_per_million: Number(e.target.value) || 0,
                  })
                }
              />
            </div>
            <div>
              <label
                htmlFor={`${uid}-reason`}
                className="block text-[11px] text-[var(--ink-secondary)] mb-1"
              >
                Reason $/1M
              </label>
              <input
                id={`${uid}-reason`}
                type="number"
                step="0.01"
                className="gk-input mono"
                value={priceForm.reasoning_per_million}
                onChange={(e) =>
                  setPriceForm({
                    ...priceForm,
                    reasoning_per_million: Number(e.target.value) || 0,
                  })
                }
              />
            </div>
          </div>
          <div className="grid grid-cols-3 gap-2.5">
            <div>
              <label
                htmlFor={`${uid}-img`}
                className="block text-[11px] text-[var(--ink-secondary)] mb-1"
              >
                Image $/unit
              </label>
              <input
                id={`${uid}-img`}
                type="number"
                step="0.001"
                className="gk-input mono"
                value={priceForm.image_per_unit}
                onChange={(e) =>
                  setPriceForm({ ...priceForm, image_per_unit: Number(e.target.value) || 0 })
                }
              />
            </div>
            <div>
              <label
                htmlFor={`${uid}-aud`}
                className="block text-[11px] text-[var(--ink-secondary)] mb-1"
              >
                Audio $/min
              </label>
              <input
                id={`${uid}-aud`}
                type="number"
                step="0.001"
                className="gk-input mono"
                value={priceForm.audio_per_minute}
                onChange={(e) =>
                  setPriceForm({ ...priceForm, audio_per_minute: Number(e.target.value) || 0 })
                }
              />
            </div>
            <div>
              <label
                htmlFor={`${uid}-vid`}
                className="block text-[11px] text-[var(--ink-secondary)] mb-1"
              >
                Video $/sec
              </label>
              <input
                id={`${uid}-vid`}
                type="number"
                step="0.001"
                className="gk-input mono"
                value={priceForm.video_per_second}
                onChange={(e) =>
                  setPriceForm({ ...priceForm, video_per_second: Number(e.target.value) || 0 })
                }
              />
            </div>
          </div>
          <div className="flex justify-end gap-2 mt-3">
            <Button onClick={() => setPriceModalOpen(false)}>Cancel</Button>
            <Button variant="primary" disabled={busy} onClick={() => void handleSavePrice()}>
              Save Pricing
            </Button>
          </div>
        </div>
      </Modal>
    </>
  );
}
