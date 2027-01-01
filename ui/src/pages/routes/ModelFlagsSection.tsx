import { useId, useState } from 'react';
import { Plus } from 'lucide-react';
import { api, type ModelFlags, type ProviderConfig } from '../../api';
import { Badge, Button, CardHeader, GlassCard, Modal } from '../../components/ui';

function defaultFlag(providers: ProviderConfig[]): ModelFlags {
  return {
    provider_id: providers[0]?.id ?? '',
    model: providers[0]?.models[0] ?? '',
    supports_vision: false,
    supports_tools: true,
    supports_reasoning: false,
    free_tier_data_policy: false,
  };
}

export function ModelFlagsSection({
  flags,
  providers,
  busy,
  setBusy,
  onRefresh,
  notify,
}: {
  flags: ModelFlags[];
  providers: ProviderConfig[];
  busy: boolean;
  setBusy: (b: boolean) => void;
  onRefresh: () => Promise<void>;
  notify: (msg: string) => void;
}) {
  const uid = useId();
  const [flagModalOpen, setFlagModalOpen] = useState(false);
  const [flagForm, setFlagForm] = useState<ModelFlags>(() => defaultFlag(providers));

  const handleSaveFlag = async () => {
    if (!flagForm.provider_id.trim() || !flagForm.model.trim()) return;
    setBusy(true);
    try {
      await api.saveFlags({
        ...flagForm,
        provider_id: flagForm.provider_id.trim(),
        model: flagForm.model.trim(),
      });
      setFlagModalOpen(false);
      notify('Model flags saved');
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to save model flags');
    } finally {
      setBusy(false);
    }
  };

  const handleDeleteFlag = async (f: ModelFlags) => {
    setBusy(true);
    try {
      await api.deleteFlags(f.provider_id, f.model);
      notify('Model flags deleted');
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to delete model flags');
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <GlassCard>
        <CardHeader
          title="Model Capability Flags"
          subtitle="Declare native vision, tool calling, reasoning, and free-tier data policy per model"
          action={
            <Button
              size="sm"
              variant="primary"
              onClick={() => {
                setFlagForm(defaultFlag(providers));
                setFlagModalOpen(true);
              }}
            >
              <Plus className="w-3.5 h-3.5" aria-hidden="true" />
              Add Flag
            </Button>
          }
        />

        <div className="gk-table-wrap">
          <table className="gk-table">
            <thead>
              <tr>
                <th>Provider / Model</th>
                <th>Vision</th>
                <th>Tools</th>
                <th>Reasoning</th>
                <th>Free-Tier Policy</th>
                <th className="text-right">Actions</th>
              </tr>
            </thead>
            <tbody>
              {flags.length === 0 ? (
                <tr>
                  <td colSpan={6} className="text-center py-6 text-[var(--ink-muted)]">
                    No custom model flags configured yet.
                  </td>
                </tr>
              ) : (
                flags.map((f) => (
                  <tr key={`${f.provider_id}/${f.model}`}>
                    <td className="mono font-semibold text-[var(--ink)]">
                      {f.provider_id}/{f.model}
                    </td>
                    <td>
                      <Badge tone={f.supports_vision ? 'ok' : 'neu'}>
                        {f.supports_vision ? 'YES' : 'NO'}
                      </Badge>
                    </td>
                    <td>
                      <Badge tone={f.supports_tools ? 'ok' : 'neu'}>
                        {f.supports_tools ? 'YES' : 'NO'}
                      </Badge>
                    </td>
                    <td>
                      <Badge tone={f.supports_reasoning ? 'ok' : 'neu'}>
                        {f.supports_reasoning ? 'YES' : 'NO'}
                      </Badge>
                    </td>
                    <td>
                      <Badge tone={f.free_tier_data_policy ? 'warn' : 'neu'}>
                        {f.free_tier_data_policy ? 'FREE-TIER' : 'PRIVATE'}
                      </Badge>
                    </td>
                    <td className="text-right">
                      <div className="inline-flex gap-1.5">
                        <Button
                          size="sm"
                          onClick={() => {
                            setFlagForm({ ...f });
                            setFlagModalOpen(true);
                          }}
                        >
                          Edit
                        </Button>
                        <Button
                          size="sm"
                          variant="danger"
                          disabled={busy}
                          onClick={() => void handleDeleteFlag(f)}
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
        open={flagModalOpen}
        title="Model Capability Flags"
        onClose={() => setFlagModalOpen(false)}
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
                value={flagForm.provider_id}
                onChange={(e) => setFlagForm({ ...flagForm, provider_id: e.target.value })}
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
                value={flagForm.model}
                onChange={(e) => setFlagForm({ ...flagForm, model: e.target.value })}
              />
            </div>
          </div>
          <div className="grid grid-cols-2 gap-2.5 text-xs pt-1">
            <label className="inline-flex items-center gap-2">
              <input
                type="checkbox"
                checked={flagForm.supports_vision}
                onChange={(e) => setFlagForm({ ...flagForm, supports_vision: e.target.checked })}
              />
              Supports Vision
            </label>
            <label className="inline-flex items-center gap-2">
              <input
                type="checkbox"
                checked={flagForm.supports_tools}
                onChange={(e) => setFlagForm({ ...flagForm, supports_tools: e.target.checked })}
              />
              Supports Tools
            </label>
            <label className="inline-flex items-center gap-2">
              <input
                type="checkbox"
                checked={flagForm.supports_reasoning}
                onChange={(e) => setFlagForm({ ...flagForm, supports_reasoning: e.target.checked })}
              />
              Supports Reasoning
            </label>
            <label className="inline-flex items-center gap-2">
              <input
                type="checkbox"
                checked={flagForm.free_tier_data_policy}
                onChange={(e) =>
                  setFlagForm({ ...flagForm, free_tier_data_policy: e.target.checked })
                }
              />
              Free-Tier Data Policy
            </label>
          </div>
          <div className="flex justify-end gap-2 mt-3">
            <Button onClick={() => setFlagModalOpen(false)}>Cancel</Button>
            <Button variant="primary" disabled={busy} onClick={() => void handleSaveFlag()}>
              Save Flags
            </Button>
          </div>
        </div>
      </Modal>
    </>
  );
}
