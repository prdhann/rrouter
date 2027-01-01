import { useId } from 'react';
import { DownloadCloud, Save } from 'lucide-react';
import {
  PRESET_META,
  type ApiFormat,
  type ProviderConfig,
  type Rotation,
  type VendorPreset,
} from '../../api';
import { Badge, Button, Modal, SegmentedControl, Select } from '../../components/ui';

const QUICK_FILL_PRESETS: VendorPreset[] = [
  'openai',
  'anthropic',
  'openrouter',
  'groq',
  'deepseek',
  'together',
  'xai',
  'gemini',
  'ollama',
];

export function ProviderEditorModal({
  open,
  confirmClearUrlOpen,
  editingOriginalUrl,
  busy,
  fetchingModels = false,
  provForm,
  setProvForm,
  provRawSecret,
  setProvRawSecret,
  provModelsText,
  setProvModelsText,
  provHeadersText,
  setProvHeadersText,
  onFetchModels,
  onClose,
  onCloseConfirmClear,
  onSubmit,
}: {
  open: boolean;
  confirmClearUrlOpen: boolean;
  editingOriginalUrl: string | null;
  busy: boolean;
  fetchingModels?: boolean;
  provForm: ProviderConfig;
  setProvForm: (next: ProviderConfig) => void;
  provRawSecret: string;
  setProvRawSecret: (v: string) => void;
  provModelsText: string;
  setProvModelsText: (v: string) => void;
  provHeadersText: string;
  setProvHeadersText: (v: string) => void;
  onFetchModels?: () => void;
  onClose: () => void;
  onCloseConfirmClear: () => void;
  onSubmit: (confirmClearKeys: boolean) => void;
}) {
  const uid = useId();
  const isEditing = Boolean(editingOriginalUrl);
  const isAdvancedFormat =
    provForm.format !== 'openai_chat' && provForm.format !== 'anthropic';
  const primaryApiType: 'openai_chat' | 'anthropic' =
    provForm.format === 'anthropic' ? 'anthropic' : 'openai_chat';

  const applyQuickFill = (preset: VendorPreset) => {
    const meta = PRESET_META[preset];
    setProvForm({
      ...provForm,
      preset,
      id: preset,
      name: meta.label,
      format: meta.format,
      base_url: meta.base_url,
    });
  };

  return (
    <>
      <Modal
        open={open}
        title={isEditing ? `Edit Provider: ${provForm.id}` : 'Add Provider'}
        onClose={onClose}
        maxWidth="max-w-2xl"
      >
        <div className="flex flex-col gap-3.5">
          <div>
            <div className="flex items-center justify-between gap-2 flex-wrap mb-1.5">
              <span className="text-xs text-[var(--ink-secondary)]">API Type</span>
              {isAdvancedFormat && (
                <Badge tone="warn">Advanced wire format: {provForm.format}</Badge>
              )}
            </div>
            <SegmentedControl
              ariaLabel="API Type"
              value={primaryApiType}
              onChange={(next) =>
                setProvForm({
                  ...provForm,
                  format: next,
                  preset:
                    next === 'anthropic'
                      ? 'anthropic'
                      : provForm.preset === 'anthropic' || provForm.preset === 'gemini'
                        ? 'custom_openai'
                        : provForm.preset,
                })
              }
              options={[
                { value: 'openai_chat', label: 'OpenAI-compatible' },
                { value: 'anthropic', label: 'Anthropic-compatible' },
              ]}
            />
          </div>

          {!isEditing && (
            <div>
              <span className="block text-[11px] text-[var(--ink-muted)] mb-1.5">
                Quick-fill endpoint (optional)
              </span>
              <div className="flex items-center gap-1.5 flex-wrap">
                {QUICK_FILL_PRESETS.map((k) => {
                  const active = provForm.preset === k && provForm.base_url === PRESET_META[k].base_url;
                  return (
                    <button
                      key={k}
                      type="button"
                      onClick={() => applyQuickFill(k)}
                      className={`px-2.5 py-1 rounded-full text-[11.5px] border transition-colors ${
                        active
                          ? 'border-[var(--accent-border)] bg-[var(--accent-soft)] text-[var(--ink)] font-medium'
                          : 'border-[var(--line-strong)] bg-white/[0.03] text-[var(--ink-secondary)] hover:text-[var(--ink)] hover:border-[var(--glass-border-hover)]'
                      }`}
                    >
                      {PRESET_META[k].label}
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
            <div>
              <label
                htmlFor={`${uid}-id`}
                className="block text-xs text-[var(--ink-secondary)] mb-1"
              >
                Provider ID
              </label>
              <input
                id={`${uid}-id`}
                className="gk-input mono"
                disabled={isEditing}
                placeholder="e.g. openai, groq, local-vllm"
                value={provForm.id}
                onChange={(e) => setProvForm({ ...provForm, id: e.target.value })}
              />
            </div>
            <div>
              <label
                htmlFor={`${uid}-name`}
                className="block text-xs text-[var(--ink-secondary)] mb-1"
              >
                Display Name
              </label>
              <input
                id={`${uid}-name`}
                className="gk-input"
                placeholder="e.g. OpenAI Production"
                value={provForm.name}
                onChange={(e) => setProvForm({ ...provForm, name: e.target.value })}
              />
            </div>
          </div>

          <div>
            <label
              htmlFor={`${uid}-url`}
              className="block text-xs text-[var(--ink-secondary)] mb-1"
            >
              Base URL
            </label>
            <input
              id={`${uid}-url`}
              type="url"
              className="gk-input mono"
              placeholder={
                primaryApiType === 'anthropic'
                  ? 'https://api.anthropic.com'
                  : 'https://api.openai.com/v1'
              }
              value={provForm.base_url}
              onChange={(e) => setProvForm({ ...provForm, base_url: e.target.value })}
            />
          </div>

          <div>
            <label
              htmlFor={`${uid}-secret`}
              className="block text-xs text-[var(--ink-secondary)] mb-1"
            >
              Initial API Key (optional, stored encrypted)
            </label>
            <input
              id={`${uid}-secret`}
              type="password"
              className="gk-input mono"
              placeholder="sk-... or env:OPENAI_API_KEY"
              value={provRawSecret}
              onChange={(e) => setProvRawSecret(e.target.value)}
            />
          </div>

          <div>
            <label
              htmlFor={`${uid}-models`}
              className="block text-xs text-[var(--ink-secondary)] mb-1"
            >
              Models (optional, comma-separated)
            </label>
            <div className="flex items-center gap-2">
              <input
                id={`${uid}-models`}
                className="gk-input mono flex-1"
                placeholder="Leave empty or enter manually (e.g. gpt-4o, claude-sonnet-4-5)"
                value={provModelsText}
                onChange={(e) => setProvModelsText(e.target.value)}
              />
              <Button
                size="sm"
                disabled={!isEditing || busy || fetchingModels || !onFetchModels}
                title={
                  isEditing
                    ? 'Fetch available models from upstream /models endpoint'
                    : 'Save provider first to fetch /models'
                }
                onClick={onFetchModels}
                className="shrink-0"
              >
                <DownloadCloud
                  className={`w-3.5 h-3.5 ${fetchingModels ? 'animate-pulse' : ''}`}
                  aria-hidden="true"
                />
                {fetchingModels ? 'Fetching...' : 'Fetch /models'}
              </Button>
            </div>
            <p className="text-[11px] text-[var(--ink-muted)] mt-1 mb-0">
              {isEditing
                ? 'Click Fetch /models to populate from upstream, or edit manually for endpoints without /models.'
                : 'Save provider first to fetch /models, or enter model IDs manually.'}
            </p>
          </div>

          <div className="flex items-center gap-5 pt-0.5 text-xs text-[var(--ink)] flex-wrap">
            <label className="inline-flex items-center gap-2 cursor-pointer">
              <input
                type="checkbox"
                checked={provForm.enabled}
                onChange={(e) => setProvForm({ ...provForm, enabled: e.target.checked })}
              />
              Provider enabled
            </label>
          </div>

          <details className="gk-disclosure" open={isAdvancedFormat}>
            <summary>Advanced (Wire Format, Key Rotation, Timeouts, Headers &amp; Policy)</summary>
            <div className="gk-disclosure-body">
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div>
                  <label
                    htmlFor={`${uid}-fmt`}
                    className="block text-xs text-[var(--ink-secondary)] mb-1"
                  >
                    Wire Format (Advanced)
                  </label>
                  <Select
                    id={`${uid}-fmt`}
                    ariaLabel="Wire Format"
                    value={provForm.format}
                    onChange={(val) => setProvForm({ ...provForm, format: val as ApiFormat })}
                    options={[
                      { value: 'openai_chat', label: 'OpenAI-compatible (openai_chat)' },
                      { value: 'anthropic', label: 'Anthropic-compatible (anthropic)' },
                      { value: 'openai_responses', label: 'OpenAI Responses (openai_responses)' },
                      { value: 'gemini', label: 'Google Gemini (gemini)' },
                    ]}
                  />
                </div>
                <div>
                  <label
                    htmlFor={`${uid}-rot`}
                    className="block text-xs text-[var(--ink-secondary)] mb-1"
                  >
                    Key Rotation Strategy
                  </label>
                  <Select
                    id={`${uid}-rot`}
                    ariaLabel="Key Rotation Strategy"
                    value={provForm.rotation}
                    onChange={(val) => setProvForm({ ...provForm, rotation: val as Rotation })}
                    options={[
                      { value: 'round_robin', label: 'round_robin' },
                      { value: 'fill_first', label: 'fill_first' },
                      { value: 'weighted', label: 'weighted' },
                      { value: 'least_used', label: 'least_used' },
                    ]}
                  />
                </div>
              </div>

              <div className="grid grid-cols-2 sm:grid-cols-4 gap-2.5">
                <div>
                  <label
                    htmlFor={`${uid}-tconn`}
                    className="block text-[11px] text-[var(--ink-secondary)] mb-1"
                  >
                    Connect (s)
                  </label>
                  <input
                    id={`${uid}-tconn`}
                    type="number"
                    min={1}
                    className="gk-input mono"
                    value={provForm.timeouts.connect_timeout_secs}
                    onChange={(e) =>
                      setProvForm({
                        ...provForm,
                        timeouts: {
                          ...provForm.timeouts,
                          connect_timeout_secs: Number(e.target.value) || 15,
                        },
                      })
                    }
                  />
                </div>
                <div>
                  <label
                    htmlFor={`${uid}-tfirst`}
                    className="block text-[11px] text-[var(--ink-secondary)] mb-1"
                  >
                    First Chunk (s)
                  </label>
                  <input
                    id={`${uid}-tfirst`}
                    type="number"
                    min={1}
                    className="gk-input mono"
                    value={provForm.timeouts.first_chunk_timeout_secs}
                    onChange={(e) =>
                      setProvForm({
                        ...provForm,
                        timeouts: {
                          ...provForm.timeouts,
                          first_chunk_timeout_secs: Number(e.target.value) || 200,
                        },
                      })
                    }
                  />
                </div>
                <div>
                  <label
                    htmlFor={`${uid}-tidle`}
                    className="block text-[11px] text-[var(--ink-secondary)] mb-1"
                  >
                    Idle Stream (s)
                  </label>
                  <input
                    id={`${uid}-tidle`}
                    type="number"
                    min={1}
                    className="gk-input mono"
                    value={provForm.timeouts.idle_chunk_timeout_secs}
                    onChange={(e) =>
                      setProvForm({
                        ...provForm,
                        timeouts: {
                          ...provForm.timeouts,
                          idle_chunk_timeout_secs: Number(e.target.value) || 360,
                        },
                      })
                    }
                  />
                </div>
                <div>
                  <label
                    htmlFor={`${uid}-tka`}
                    className="block text-[11px] text-[var(--ink-secondary)] mb-1"
                  >
                    Keepalive (s)
                  </label>
                  <input
                    id={`${uid}-tka`}
                    type="number"
                    min={1}
                    className="gk-input mono"
                    value={provForm.timeouts.keepalive_interval_secs}
                    onChange={(e) =>
                      setProvForm({
                        ...provForm,
                        timeouts: {
                          ...provForm.timeouts,
                          keepalive_interval_secs: Number(e.target.value) || 25,
                        },
                      })
                    }
                  />
                </div>
              </div>

              <div>
                <label
                  htmlFor={`${uid}-headers`}
                  className="block text-xs text-[var(--ink-secondary)] mb-1"
                >
                  Extra Headers (optional, one Header: Value per line)
                </label>
                <textarea
                  id={`${uid}-headers`}
                  rows={2}
                  className="gk-input mono"
                  value={provHeadersText}
                  onChange={(e) => setProvHeadersText(e.target.value)}
                  placeholder="HTTP-Referer: https://example.com"
                />
              </div>

              <label className="inline-flex items-center gap-2 text-xs text-[var(--ink)] cursor-pointer">
                <input
                  type="checkbox"
                  checked={provForm.free_tier_data_policy}
                  onChange={(e) =>
                    setProvForm({ ...provForm, free_tier_data_policy: e.target.checked })
                  }
                />
                Free-tier data policy (enables vision privacy warning)
              </label>
            </div>
          </details>

          <div className="flex justify-end gap-2 mt-2">
            <Button onClick={onClose}>Cancel</Button>
            <Button
              variant="primary"
              disabled={busy || !provForm.id.trim() || !provForm.base_url.trim()}
              onClick={() => onSubmit(false)}
            >
              <Save className="w-3.5 h-3.5" aria-hidden="true" />
              {busy ? 'Saving...' : 'Save Provider'}
            </Button>
          </div>
        </div>
      </Modal>

      <Modal
        open={confirmClearUrlOpen}
        title="Confirm Base URL Change"
        onClose={onCloseConfirmClear}
      >
        <p className="text-xs text-[var(--ink-secondary)] leading-relaxed mt-0">
          For credential safety, changing <code className="mono text-[var(--ink)]">base_url</code>{' '}
          on a provider with stored API keys requires clearing existing keys so secrets are never
          sent to a different endpoint.
        </p>
        <div className="flex justify-end gap-2 mt-4">
          <Button onClick={onCloseConfirmClear}>Cancel</Button>
          <Button variant="danger" disabled={busy} onClick={() => onSubmit(true)}>
            Clear Old Keys &amp; Save URL
          </Button>
        </div>
      </Modal>
    </>
  );
}
