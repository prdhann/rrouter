import { useId, useMemo, useState } from 'react';
import { Layers, Plus, Search, Trash2 } from 'lucide-react';
import {
  api,
  type ClientBudgetStatus,
  type ClientKeyRecord,
  type CreatedClientKey,
  type KeyProfile,
  type RouteWithWarnings,
} from '../api';
import {
  Badge,
  Button,
  CardHeader,
  CopyButton,
  GlassCard,
  Modal,
} from '../components/ui';
import { fmtTokens, fmtUsd } from '../utils/format';

function emptyProfile(): KeyProfile {
  return {
    key_id: '',
    name: '',
    allowed_routes: [],
    default_route: null,
    rpm_limit: 0,
    tpm_limit: 0,
    max_concurrency: 0,
    daily_budget_usd: null,
    monthly_budget_usd: null,
    daily_token_limit: null,
    monthly_token_limit: null,
    expires_at: null,
    allowed_tools: [],
  };
}

export function EndpointKeysPage({
  keys,
  budgets,
  routes,
  onRefresh,
  onKeyCreated,
  notify,
}: {
  keys: ClientKeyRecord[];
  budgets: ClientBudgetStatus[];
  routes: RouteWithWarnings[];
  onRefresh: () => Promise<void>;
  onKeyCreated?: (created: CreatedClientKey) => void;
  notify: (msg: string) => void;
}) {
  const [search, setSearch] = useState('');
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [modalOpen, setModalOpen] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [form, setForm] = useState<KeyProfile>(emptyProfile());
  const [routesText, setRoutesText] = useState('');
  const [expireDays, setExpireDays] = useState('');
  const [clearExpiry, setClearExpiry] = useState(false);

  const [bulkOpen, setBulkOpen] = useState(false);
  const [bulkPrefix, setBulkPrefix] = useState('team');
  const [bulkCount, setBulkCount] = useState(5);

  const [createdKeys, setCreatedKeys] = useState<CreatedClientKey[]>([]);
  const [busy, setBusy] = useState(false);

  const baseUrl = `${window.location.origin}/v1`;

  const budgetById = useMemo(() => {
    const map = new Map<string, ClientBudgetStatus>();
    budgets.forEach((b) => map.set(b.key_id, b));
    return map;
  }, [budgets]);

  const filteredKeys = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return keys;
    return keys.filter(
      (k) =>
        k.profile.name.toLowerCase().includes(q) ||
        k.key_prefix.toLowerCase().includes(q) ||
        k.profile.allowed_routes.some((r) => r.toLowerCase().includes(q)),
    );
  }, [keys, search]);

  const visibleIdSet = useMemo(() => new Set(filteredKeys.map((k) => k.id)), [filteredKeys]);
  const visibleSelected = useMemo(
    () => selectedIds.filter((id) => visibleIdSet.has(id)),
    [selectedIds, visibleIdSet],
  );
  const allVisibleSelected =
    filteredKeys.length > 0 && filteredKeys.every((k) => visibleSelected.includes(k.id));

  const openCreate = () => {
    setEditingId(null);
    setForm(emptyProfile());
    setRoutesText('');
    setExpireDays('');
    setClearExpiry(false);
    setModalOpen(true);
  };

  const openEdit = (rec: ClientKeyRecord) => {
    setEditingId(rec.id);
    setForm({ ...rec.profile });
    setRoutesText(rec.profile.allowed_routes.join(', '));
    setExpireDays('');
    setClearExpiry(false);
    setModalOpen(true);
  };

  const buildPayload = (): KeyProfile => {
    const allowed_routes = routesText
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    let expires_at = clearExpiry ? null : (form.expires_at ?? null);
    if (!clearExpiry && expireDays.trim()) {
      const days = Number(expireDays);
      if (Number.isFinite(days) && days > 0) {
        expires_at = new Date(Date.now() + days * 86400_000).toISOString();
      }
    }
    return {
      ...form,
      name: form.name.trim() || 'client-key',
      allowed_routes,
      default_route: form.default_route?.trim() ? form.default_route.trim() : null,
      daily_budget_usd:
        form.daily_budget_usd && form.daily_budget_usd > 0 ? form.daily_budget_usd : null,
      monthly_budget_usd:
        form.monthly_budget_usd && form.monthly_budget_usd > 0 ? form.monthly_budget_usd : null,
      daily_token_limit:
        form.daily_token_limit && form.daily_token_limit > 0
          ? Math.round(form.daily_token_limit)
          : null,
      monthly_token_limit:
        form.monthly_token_limit && form.monthly_token_limit > 0
          ? Math.round(form.monthly_token_limit)
          : null,
      expires_at,
    };
  };

  const handleSaveKey = async () => {
    setBusy(true);
    try {
      const payload = buildPayload();
      if (editingId) {
        await api.updateKeyProfile(editingId, { ...payload, key_id: editingId });
        notify('Client key profile updated');
      } else {
        const created = await api.createKey(payload);
        setCreatedKeys([created]);
        onKeyCreated?.(created);
        notify('Client key created');
      }
      setModalOpen(false);
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to save client key');
    } finally {
      setBusy(false);
    }
  };

  const handleBulkCreate = async () => {
    setBusy(true);
    try {
      const template = buildPayload();
      const list = await api.bulkCreateKeys({
        count: Math.max(1, Math.min(500, bulkCount)),
        name_prefix: bulkPrefix.trim() || 'client',
        template,
      });
      setBulkOpen(false);
      setCreatedKeys(list);
      notify(`Created ${list.length} client keys`);
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Bulk create failed');
    } finally {
      setBusy(false);
    }
  };

  const handleRevokeSingle = async (id: string) => {
    setBusy(true);
    try {
      await api.revokeKey(id);
      notify('Client key revoked');
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to revoke key');
    } finally {
      setBusy(false);
    }
  };

  const handleBulkRevoke = async () => {
    if (visibleSelected.length === 0) return;
    setBusy(true);
    try {
      const res = await api.bulkRevokeKeys(visibleSelected);
      setSelectedIds([]);
      notify(`Revoked ${res.revoked} client keys`);
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Bulk revoke failed');
    } finally {
      setBusy(false);
    }
  };

  const renderKeyStatus = (rec: ClientKeyRecord, b?: ClientBudgetStatus) => {
    if (!rec.active) return <Badge tone="err">REVOKED</Badge>;
    if (b?.expired) return <Badge tone="err">EXPIRED</Badge>;

    const ratios: number[] = [];
    if (b?.daily_budget_usd && b.daily_budget_usd > 0) {
      ratios.push(b.daily_spent_usd / b.daily_budget_usd);
    }
    if (b?.monthly_budget_usd && b.monthly_budget_usd > 0) {
      ratios.push(b.monthly_spent_usd / b.monthly_budget_usd);
    }
    if (b?.daily_token_limit && b.daily_token_limit > 0) {
      ratios.push(b.daily_tokens_used / b.daily_token_limit);
    }
    if (b?.monthly_token_limit && b.monthly_token_limit > 0) {
      ratios.push(b.monthly_tokens_used / b.monthly_token_limit);
    }
    const maxRatio = ratios.length ? Math.max(...ratios) : 0;
    if (maxRatio >= 1) return <Badge tone="err">LIMIT 429</Badge>;
    if (maxRatio >= 0.8) {
      return <Badge tone="warn">{Math.round(maxRatio * 100)}% WARN</Badge>;
    }
    return <Badge tone="ok">ACTIVE</Badge>;
  };

  const formatQuotaCell = (
    spentUsd: number,
    limitUsd?: number | null,
    usedTok = 0,
    limitTok?: number | null,
  ) => {
    const parts: string[] = [];
    if (limitUsd && limitUsd > 0) {
      parts.push(`${fmtUsd(spentUsd)} / ${fmtUsd(limitUsd)}`);
    }
    if (limitTok && limitTok > 0) {
      parts.push(`${fmtTokens(usedTok)} / ${fmtTokens(limitTok)} tok`);
    }
    if (parts.length === 0) return '∞';
    return parts.join(' · ');
  };

  return (
    <div className="flex flex-col gap-4">
      <GlassCard className="py-3.5 px-4 flex items-center justify-between gap-3 flex-wrap">
        <div className="flex items-center gap-2.5 flex-wrap">
          <Badge tone="ok">
            <span className="w-1.5 h-1.5 rounded-full bg-[var(--ok)] inline-block" />
            LIVE
          </Badge>
          <code className="mono text-[13px] text-[var(--ink)] gk-recessed px-3 py-1.5">{baseUrl}</code>
          <CopyButton text={baseUrl} label="Copy Base URL" onCopied={notify} />
        </div>
        <div className="flex items-center gap-1.5 flex-wrap">
          <Badge tone="neu">OpenAI</Badge>
          <Badge tone="neu">Anthropic</Badge>
          <Badge tone="neu">Responses</Badge>
          <Badge tone="neu">Gemini</Badge>
        </div>
      </GlassCard>

      <GlassCard>
        <CardHeader
          title="Client API Keys"
          subtitle="Supports daily & monthly USD and/or token quotas (80% warning, 100% HTTP 429 hard stop)"
          action={
            <>
              <Button
                size="sm"
                onClick={() => {
                  setForm(emptyProfile());
                  setRoutesText('');
                  setExpireDays('');
                  setClearExpiry(false);
                  setBulkOpen(true);
                }}
              >
                <Layers className="w-3.5 h-3.5" />
                Bulk Create
              </Button>
              <Button size="sm" variant="primary" onClick={openCreate}>
                <Plus className="w-3.5 h-3.5" />
                Create Key
              </Button>
            </>
          }
        />

        <div className="flex items-center justify-between gap-3 flex-wrap mb-3">
          <label className="gk-recessed flex items-center gap-2 px-3 h-9 w-full max-w-xs">
            <Search className="w-3.5 h-3.5 text-[var(--ink-muted)]" aria-hidden="true" />
            <span className="sr-only">Search key name or prefix</span>
            <input
              type="search"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Search key name or prefix..."
              className="bg-transparent border-none outline-none text-xs w-full text-[var(--ink)]"
            />
          </label>

          {visibleSelected.length > 0 && (
            <div className="flex items-center gap-2 px-3 py-1.5 rounded-full border border-[var(--accent-border)] bg-[var(--accent-soft)] text-xs">
              <span>{visibleSelected.length} selected</span>
              <Button size="sm" variant="danger" disabled={busy} onClick={handleBulkRevoke}>
                <Trash2 className="w-3.5 h-3.5" />
                Revoke Selected
              </Button>
            </div>
          )}
        </div>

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
                        setSelectedIds(filteredKeys.filter((k) => k.active).map((k) => k.id));
                      } else {
                        setSelectedIds([]);
                      }
                    }}
                  />
                </th>
                <th>Name</th>
                <th>Prefix</th>
                <th>RPM / TPM</th>
                <th>Daily Quota</th>
                <th>Monthly Quota</th>
                <th>Status</th>
                <th className="text-right">Actions</th>
              </tr>
            </thead>
            <tbody>
              {filteredKeys.length === 0 ? (
                <tr>
                  <td colSpan={8} className="text-center py-6 text-[var(--ink-muted)]">
                    No matching client keys found.
                  </td>
                </tr>
              ) : (
                filteredKeys.map((rec) => {
                  const b = budgetById.get(rec.id);
                  return (
                    <tr key={rec.id}>
                      <td>
                        <input
                          type="checkbox"
                          disabled={!rec.active}
                          aria-label={`Select ${rec.profile.name}`}
                          checked={visibleSelected.includes(rec.id)}
                          onChange={(e) => {
                            setSelectedIds((prev) =>
                              e.target.checked
                                ? [...prev, rec.id]
                                : prev.filter((x) => x !== rec.id),
                            );
                          }}
                        />
                      </td>
                      <td>
                        <div className="font-semibold text-[#f3f4f6]">{rec.profile.name}</div>
                        {rec.profile.allowed_routes.length > 0 && (
                          <div className="mono text-[11px] text-[var(--ink-muted)]">
                            routes: {rec.profile.allowed_routes.join(', ')}
                          </div>
                        )}
                      </td>
                      <td className="mono">{rec.key_prefix}…</td>
                      <td className="mono">
                        {rec.profile.rpm_limit || '∞'} /{' '}
                        {rec.profile.tpm_limit ? fmtTokens(rec.profile.tpm_limit) : '∞'}
                      </td>
                      <td className="mono">
                        {formatQuotaCell(
                          b?.daily_spent_usd ?? 0,
                          rec.profile.daily_budget_usd,
                          b?.daily_tokens_used ?? 0,
                          rec.profile.daily_token_limit,
                        )}
                      </td>
                      <td className="mono">
                        {formatQuotaCell(
                          b?.monthly_spent_usd ?? 0,
                          rec.profile.monthly_budget_usd,
                          b?.monthly_tokens_used ?? 0,
                          rec.profile.monthly_token_limit,
                        )}
                      </td>
                      <td>{renderKeyStatus(rec, b)}</td>
                      <td className="text-right">
                        <div className="inline-flex items-center gap-1.5">
                          <Button size="sm" onClick={() => openEdit(rec)}>
                            Edit
                          </Button>
                          {rec.active && (
                            <Button
                              size="sm"
                              variant="danger"
                              disabled={busy}
                              onClick={() => handleRevokeSingle(rec.id)}
                            >
                              Revoke
                            </Button>
                          )}
                        </div>
                      </td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </GlassCard>

      <Modal
        open={modalOpen}
        title={editingId ? 'Edit Client Key Profile' : 'Create Client Key'}
        onClose={() => setModalOpen(false)}
      >
        <KeyProfileFields
          form={form}
          setForm={setForm}
          routesText={routesText}
          setRoutesText={setRoutesText}
          expireDays={expireDays}
          setExpireDays={setExpireDays}
          clearExpiry={clearExpiry}
          setClearExpiry={setClearExpiry}
          routeNames={routes.map((r) => r.route.name)}
        />
        <div className="flex justify-end gap-2 mt-5">
          <Button onClick={() => setModalOpen(false)}>Cancel</Button>
          <Button variant="primary" disabled={busy || !form.name.trim()} onClick={handleSaveKey}>
            {busy ? 'Saving...' : editingId ? 'Save Changes' : 'Create Client Key'}
          </Button>
        </div>
      </Modal>

      <Modal
        open={bulkOpen}
        title="Bulk Create Client Keys"
        onClose={() => setBulkOpen(false)}
      >
        <div className="grid grid-cols-2 gap-3 mb-3">
          <div>
            <label
              htmlFor="bulk-key-prefix"
              className="block text-xs text-[var(--ink-secondary)] mb-1"
            >
              Name Prefix
            </label>
            <input
              id="bulk-key-prefix"
              className="gk-input"
              value={bulkPrefix}
              onChange={(e) => setBulkPrefix(e.target.value)}
              placeholder="team"
            />
          </div>
          <div>
            <label
              htmlFor="bulk-key-count"
              className="block text-xs text-[var(--ink-secondary)] mb-1"
            >
              Key Count (1-500)
            </label>
            <input
              id="bulk-key-count"
              type="number"
              inputMode="numeric"
              min={1}
              max={500}
              className="gk-input mono"
              value={bulkCount}
              onChange={(e) => setBulkCount(Number(e.target.value) || 1)}
            />
          </div>
        </div>
        <KeyProfileFields
          form={form}
          setForm={setForm}
          routesText={routesText}
          setRoutesText={setRoutesText}
          expireDays={expireDays}
          setExpireDays={setExpireDays}
          routeNames={routes.map((r) => r.route.name)}
          hideName
        />
        <div className="flex justify-end gap-2 mt-5">
          <Button onClick={() => setBulkOpen(false)}>Cancel</Button>
          <Button variant="primary" disabled={busy} onClick={handleBulkCreate}>
            {busy ? 'Creating...' : `Create ${bulkCount} Keys`}
          </Button>
        </div>
      </Modal>

      <Modal
        open={createdKeys.length > 0}
        title="Save Client Key Now (Shown Once)"
        onClose={() => setCreatedKeys([])}
        maxWidth="max-w-2xl"
      >
        <div className="px-3 py-2.5 rounded-xl bg-[#f59e0b]/15 border border-[#fbbf24]/35 text-[#fbbf24] text-xs mb-3">
          The raw key below is SHA-256 hashed in the database and cannot be viewed again after
          closing this dialog.
        </div>
        <div className="flex flex-col gap-2 max-h-72 overflow-y-auto">
          {createdKeys.map((ck) => (
            <div
              key={ck.record.id}
              className="gk-recessed px-3 py-2.5 flex items-center justify-between gap-2 flex-wrap"
            >
              <div className="min-w-0">
                <div className="text-xs font-semibold text-[#f3f4f6]">{ck.record.profile.name}</div>
                <code className="mono text-xs text-[#34d399] break-all">{ck.raw_key}</code>
              </div>
              <CopyButton text={ck.raw_key} onCopied={notify} />
            </div>
          ))}
        </div>
        <div className="flex justify-between items-center mt-4">
          {createdKeys.length > 1 ? (
            <CopyButton
              text={createdKeys.map((c) => `${c.record.profile.name},${c.raw_key}`).join('\n')}
              label="Copy All (CSV)"
              onCopied={notify}
            />
          ) : (
            <span />
          )}
          <Button variant="primary" onClick={() => setCreatedKeys([])}>
            Done
          </Button>
        </div>
      </Modal>
    </div>
  );
}

function KeyProfileFields({
  form,
  setForm,
  routesText,
  setRoutesText,
  expireDays,
  setExpireDays,
  clearExpiry = false,
  setClearExpiry,
  routeNames,
  hideName = false,
}: {
  form: KeyProfile;
  setForm: (next: KeyProfile) => void;
  routesText: string;
  setRoutesText: (v: string) => void;
  expireDays: string;
  setExpireDays: (v: string) => void;
  clearExpiry?: boolean;
  setClearExpiry?: (v: boolean) => void;
  routeNames: string[];
  hideName?: boolean;
}) {
  const uid = useId();
  const hasUsdBudget =
    (form.daily_budget_usd ?? 0) > 0 || (form.monthly_budget_usd ?? 0) > 0;

  return (
    <div className="flex flex-col gap-3">
      {!hideName && (
        <div>
          <label
            htmlFor={`${uid}-name`}
            className="block text-xs text-[var(--ink-secondary)] mb-1"
          >
            Key Name
          </label>
          <input
            id={`${uid}-name`}
            className="gk-input"
            value={form.name}
            onChange={(e) => setForm({ ...form, name: e.target.value })}
            placeholder="codex-dev"
          />
        </div>
      )}

      <div className="grid grid-cols-1 sm:grid-cols-3 gap-3 items-end">
        <div>
          <label
            htmlFor={`${uid}-rpm`}
            className="block text-xs text-[var(--ink-secondary)] mb-1"
          >
            RPM Limit (0 = unlimited)
          </label>
          <input
            id={`${uid}-rpm`}
            type="number"
            inputMode="numeric"
            min={0}
            className="gk-input mono"
            value={form.rpm_limit}
            onChange={(e) => setForm({ ...form, rpm_limit: Number(e.target.value) || 0 })}
          />
        </div>
        <div>
          <label
            htmlFor={`${uid}-tpm`}
            className="block text-xs text-[var(--ink-secondary)] mb-1"
          >
            TPM Limit (0 = unlimited)
          </label>
          <input
            id={`${uid}-tpm`}
            type="number"
            inputMode="numeric"
            min={0}
            className="gk-input mono"
            value={form.tpm_limit}
            onChange={(e) => setForm({ ...form, tpm_limit: Number(e.target.value) || 0 })}
          />
        </div>
        <div>
          <label
            htmlFor={`${uid}-conc`}
            className="block text-xs text-[var(--ink-secondary)] mb-1"
          >
            Max Concurrency (0 = unlimited)
          </label>
          <input
            id={`${uid}-conc`}
            type="number"
            inputMode="numeric"
            min={0}
            className="gk-input mono"
            value={form.max_concurrency}
            onChange={(e) => setForm({ ...form, max_concurrency: Number(e.target.value) || 0 })}
          />
        </div>
      </div>

      <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
        <div>
          <label
            htmlFor={`${uid}-dtok`}
            className="block text-xs text-[var(--ink-secondary)] mb-1"
          >
            Daily Token Quota (optional)
          </label>
          <input
            id={`${uid}-dtok`}
            type="number"
            inputMode="numeric"
            min={0}
            className="gk-input mono"
            placeholder="2000000 (2M)"
            value={form.daily_token_limit ?? ''}
            onChange={(e) =>
              setForm({
                ...form,
                daily_token_limit: e.target.value ? Number(e.target.value) : null,
              })
            }
          />
        </div>
        <div>
          <label
            htmlFor={`${uid}-mtok`}
            className="block text-xs text-[var(--ink-secondary)] mb-1"
          >
            Monthly Token Quota (optional)
          </label>
          <input
            id={`${uid}-mtok`}
            type="number"
            inputMode="numeric"
            min={0}
            className="gk-input mono"
            placeholder="50000000 (50M)"
            value={form.monthly_token_limit ?? ''}
            onChange={(e) =>
              setForm({
                ...form,
                monthly_token_limit: e.target.value ? Number(e.target.value) : null,
              })
            }
          />
        </div>
      </div>

      <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
        <div>
          <label
            htmlFor={`${uid}-dusd`}
            className="block text-xs text-[var(--ink-secondary)] mb-1"
          >
            Daily Budget USD (optional)
          </label>
          <input
            id={`${uid}-dusd`}
            type="number"
            inputMode="decimal"
            step="0.01"
            min={0}
            className="gk-input mono"
            placeholder="e.g. 5.00"
            value={form.daily_budget_usd ?? ''}
            onChange={(e) =>
              setForm({
                ...form,
                daily_budget_usd: e.target.value ? Number(e.target.value) : null,
              })
            }
          />
        </div>
        <div>
          <label
            htmlFor={`${uid}-musd`}
            className="block text-xs text-[var(--ink-secondary)] mb-1"
          >
            Monthly Budget USD (optional)
          </label>
          <input
            id={`${uid}-musd`}
            type="number"
            inputMode="decimal"
            step="0.01"
            min={0}
            className="gk-input mono"
            placeholder="e.g. 100.00"
            value={form.monthly_budget_usd ?? ''}
            onChange={(e) =>
              setForm({
                ...form,
                monthly_budget_usd: e.target.value ? Number(e.target.value) : null,
              })
            }
          />
        </div>
      </div>

      {hasUsdBudget && (
        <div className="px-3 py-2 rounded-xl bg-[var(--warn-bg)] border border-[var(--warn-border)] text-[var(--warn)] text-xs">
          USD budgets require model pricing under Routes &gt; Prices. Token quotas track upstream
          usage automatically.
        </div>
      )}

      <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 items-start">
        <div>
          <label
            htmlFor={`${uid}-routes`}
            className="block text-xs text-[var(--ink-secondary)] mb-1"
          >
            Allowed Routes
          </label>
          <input
            id={`${uid}-routes`}
            className="gk-input mono"
            value={routesText}
            onChange={(e) => setRoutesText(e.target.value)}
            placeholder={routeNames.slice(0, 2).join(', ') || 'coding, fast*'}
          />
          <p className="text-[11px] text-[var(--ink-muted)] mt-1 mb-0">
            Comma-separated; empty allows all routes.
          </p>
        </div>
        <div>
          <label
            htmlFor={`${uid}-def-route`}
            className="block text-xs text-[var(--ink-secondary)] mb-1"
          >
            Default Route (optional)
          </label>
          <input
            id={`${uid}-def-route`}
            className="gk-input mono"
            value={form.default_route ?? ''}
            onChange={(e) => setForm({ ...form, default_route: e.target.value || null })}
            placeholder={routeNames[0] || 'main'}
          />
        </div>
      </div>

      <div>
        <label
          htmlFor={`${uid}-expire`}
          className="block text-xs text-[var(--ink-secondary)] mb-1"
        >
          Expires in N Days (empty = unchanged / never)
        </label>
        <input
          id={`${uid}-expire`}
          type="number"
          inputMode="numeric"
          min={1}
          disabled={clearExpiry}
          className="gk-input mono"
          placeholder="e.g. 30"
          value={expireDays}
          onChange={(e) => setExpireDays(e.target.value)}
        />
        {form.expires_at && setClearExpiry && (
          <div className="mt-2 flex items-center justify-between gap-2 flex-wrap text-xs text-[var(--ink-secondary)]">
            <span className="mono text-[11px] text-[var(--ink-muted)]">
              Expires on: {form.expires_at.slice(0, 10)}
            </span>
            <label className="inline-flex items-center gap-2 cursor-pointer text-[var(--ink)]">
              <input
                type="checkbox"
                checked={clearExpiry}
                onChange={(e) => {
                  setClearExpiry(e.target.checked);
                  if (e.target.checked) setExpireDays('');
                }}
              />
              Remove expiration (never expires)
            </label>
          </div>
        )}
      </div>
    </div>
  );
}
