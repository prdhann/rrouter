import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  ApiError,
  api,
  type BulkKeyPreview,
  type ProviderConfig,
  type ProviderHealthStatus,
  type ProviderKeyTestResult,
  type ProviderKeyView,
} from '../api';
import { KeyPoolModals } from './providers/KeyPoolModals';
import { ProviderEditorModal } from './providers/ProviderEditorModal';
import { ProviderKeyPoolCard } from './providers/ProviderKeyPoolCard';
import { ProviderListCard } from './providers/ProviderListCard';

function defaultProvider(): ProviderConfig {
  return {
    id: '',
    name: '',
    preset: 'custom_openai',
    format: 'openai_chat',
    base_url: '',
    rotation: 'round_robin',
    auth_header: null,
    auth_prefix: null,
    extra_headers: {},
    timeouts: {
      connect_timeout_secs: 15,
      first_chunk_timeout_secs: 200,
      idle_chunk_timeout_secs: 360,
      keepalive_interval_secs: 25,
    },
    enabled: true,
    free_tier_data_policy: false,
    models: [],
  };
}

export function ProvidersPage({
  providers,
  statuses,
  onRefresh,
  notify,
}: {
  providers: ProviderConfig[];
  statuses: ProviderHealthStatus[];
  onRefresh: () => Promise<void>;
  notify: (msg: string) => void;
}) {
  const [selectedProviderId, setSelectedProviderId] = useState<string>('');
  const [keys, setKeys] = useState<ProviderKeyView[]>([]);
  const [loadedProviderId, setLoadedProviderId] = useState<string>('');
  const [poolFlash, setPoolFlash] = useState(false);
  const keyPoolRef = useRef<HTMLDivElement | null>(null);
  const flashTimerRef = useRef<number | null>(null);
  const [testMap, setTestMap] = useState<Record<string, ProviderKeyTestResult>>({});
  const [keySearch, setKeySearch] = useState('');
  const [keyFilter, setKeyFilter] = useState<'all' | 'active' | 'issues'>('all');
  const [selectedKeyIds, setSelectedKeyIds] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);

  const [provModalOpen, setProvModalOpen] = useState(false);
  const [editingOriginalUrl, setEditingOriginalUrl] = useState<string | null>(null);
  const [provForm, setProvForm] = useState<ProviderConfig>(() => defaultProvider());
  const [provRawSecret, setProvRawSecret] = useState('');
  const [provModelsText, setProvModelsText] = useState('');
  const [provHeadersText, setProvHeadersText] = useState('');
  const [fetchingModalModels, setFetchingModalModels] = useState(false);
  const [confirmClearUrlModal, setConfirmClearUrlModal] = useState(false);

  const [importOpen, setImportOpen] = useState(false);
  const [importInput, setImportInput] = useState('');
  const [importPrio, setImportPrio] = useState(0);
  const [importWeight, setImportWeight] = useState(1);
  const [importRpm, setImportRpm] = useState(0);
  const [importTpm, setImportTpm] = useState(0);
  const [importQuotaUsd, setImportQuotaUsd] = useState('');
  const [preview, setPreview] = useState<BulkKeyPreview | null>(null);

  const [editKeyTarget, setEditKeyTarget] = useState<ProviderKeyView | null>(null);
  const [disableModalOpen, setDisableModalOpen] = useState(false);
  const [disableReason, setDisableReason] = useState('manual disable');

  const effectiveProviderId = useMemo(() => {
    if (selectedProviderId && providers.some((p) => p.id === selectedProviderId)) {
      return selectedProviderId;
    }
    return providers[0]?.id ?? '';
  }, [providers, selectedProviderId]);

  const loadKeys = useCallback(
    async (pid: string) => {
      if (!pid) {
        setKeys([]);
        return;
      }
      try {
        const list = await api.providerKeys(pid);
        setKeys(list);
      } catch (err) {
        notify(err instanceof Error ? err.message : 'Failed to load provider keys');
      }
    },
    [notify],
  );

  useEffect(() => {
    return () => {
      if (flashTimerRef.current != null) {
        window.clearTimeout(flashTimerRef.current);
      }
    };
  }, []);

  const handleSelectProvider = useCallback(
    (id: string, opts?: { scrollOnMobile?: boolean }) => {
      if (id !== effectiveProviderId) {
        setKeys([]);
        setSelectedKeyIds([]);
        setTestMap({});
      }
      setSelectedProviderId(id);
      setPoolFlash(false);
      if (flashTimerRef.current != null) {
        window.clearTimeout(flashTimerRef.current);
      }
      // Restart subtle border pulse on the Key Pool card so switching is unmistakably visible
      requestAnimationFrame(() => {
        setPoolFlash(true);
        flashTimerRef.current = window.setTimeout(() => setPoolFlash(false), 520);
      });
      if (
        opts?.scrollOnMobile !== false &&
        typeof window !== 'undefined' &&
        window.innerWidth <= 860 &&
        keyPoolRef.current &&
        typeof keyPoolRef.current.scrollIntoView === 'function'
      ) {
        const reduced =
          typeof window.matchMedia === 'function' &&
          window.matchMedia('(prefers-reduced-motion: reduce)').matches;
        keyPoolRef.current.scrollIntoView({
          behavior: reduced ? 'auto' : 'smooth',
          block: 'start',
        });
      }
    },
    [effectiveProviderId],
  );

  useEffect(() => {
    let cancelled = false;
    if (!effectiveProviderId) {
      return;
    }
    void (async () => {
      try {
        const list = await api.providerKeys(effectiveProviderId);
        if (!cancelled) {
          setSelectedKeyIds([]);
          setTestMap({});
          setKeys(list);
          setLoadedProviderId(effectiveProviderId);
        }
      } catch (err) {
        if (!cancelled) {
          setLoadedProviderId(effectiveProviderId);
          notify(err instanceof Error ? err.message : 'Failed to load provider keys');
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [effectiveProviderId, notify]);

  const keysLoading = Boolean(effectiveProviderId) && loadedProviderId !== effectiveProviderId;

  const statusById = useMemo(() => {
    const m = new Map<string, ProviderHealthStatus>();
    statuses.forEach((s) => m.set(s.provider_id, s));
    return m;
  }, [statuses]);

  const activeProvider = useMemo(
    () => providers.find((p) => p.id === effectiveProviderId) ?? null,
    [providers, effectiveProviderId],
  );

  const filteredKeys = useMemo(() => {
    const q = keySearch.trim().toLowerCase();
    return keys.filter((k) => {
      const healthy = k.effective_status === 'active' && !k.in_cooldown && !k.quota_exceeded;
      const matchQ =
        !q || k.label.toLowerCase().includes(q) || k.last4.toLowerCase().includes(q);
      const matchF = keyFilter === 'all' || (keyFilter === 'active' ? healthy : !healthy);
      return matchQ && matchF;
    });
  }, [keys, keySearch, keyFilter]);

  const visibleIdSet = useMemo(() => new Set(filteredKeys.map((k) => k.id)), [filteredKeys]);
  const visibleSelected = useMemo(
    () => selectedKeyIds.filter((id) => visibleIdSet.has(id)),
    [selectedKeyIds, visibleIdSet],
  );
  const allVisibleSelected =
    filteredKeys.length > 0 && filteredKeys.every((k) => visibleSelected.includes(k.id));

  const openNewProvider = () => {
    const d = defaultProvider();
    setEditingOriginalUrl(null);
    setProvForm(d);
    setProvRawSecret('');
    setProvModelsText('');
    setProvHeadersText('');
    setProvModalOpen(true);
  };

  const openEditProvider = (p: ProviderConfig) => {
    setEditingOriginalUrl(p.base_url);
    setProvForm({ ...p, timeouts: { ...p.timeouts } });
    setProvRawSecret('');
    setProvModelsText(p.models.join(', '));
    setProvHeadersText(
      Object.entries(p.extra_headers)
        .map(([k, v]) => `${k}: ${v}`)
        .join('\n'),
    );
    setProvModalOpen(true);
  };

  const submitProvider = async (confirmClearKeys = false) => {
    const models = provModelsText
      .split(/[\n,]/)
      .map((m) => m.trim())
      .filter(Boolean);
    const extra_headers: Record<string, string> = {};
    provHeadersText
      .split('\n')
      .map((l) => l.trim())
      .filter(Boolean)
      .forEach((line) => {
        const idx = line.indexOf(':');
        if (idx > 0) {
          extra_headers[line.slice(0, idx).trim()] = line.slice(idx + 1).trim();
        }
      });

    const payload: ProviderConfig = {
      ...provForm,
      id: provForm.id.trim(),
      name: provForm.name.trim() || provForm.id.trim(),
      base_url: provForm.base_url.trim(),
      models,
      extra_headers,
    };

    if (
      editingOriginalUrl &&
      editingOriginalUrl !== payload.base_url &&
      !provRawSecret.trim() &&
      !confirmClearKeys
    ) {
      setConfirmClearUrlModal(true);
      return;
    }

    setBusy(true);
    try {
      await api.saveProvider(payload, provRawSecret, confirmClearKeys);
      setConfirmClearUrlModal(false);
      setProvModalOpen(false);
      setSelectedProviderId(payload.id);
      notify(`Provider ${payload.id} saved`);
      await onRefresh();
      await loadKeys(payload.id);
    } catch (err) {
      if (err instanceof ApiError && err.status === 400 && err.message.includes('base_url')) {
        setConfirmClearUrlModal(true);
      } else {
        notify(err instanceof Error ? err.message : 'Failed to save provider');
      }
    } finally {
      setBusy(false);
    }
  };

  const handleFetchModalModels = async () => {
    if (!editingOriginalUrl || !provForm.id.trim()) return;
    setFetchingModalModels(true);
    try {
      const res = await api.fetchProviderModels(provForm.id.trim(), false);
      setProvModelsText(res.models.join(', '));
      notify(`Fetched ${res.models.length} models from /models`);
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to fetch /models');
    } finally {
      setFetchingModalModels(false);
    }
  };

  const handleDeleteProvider = async (id: string) => {
    setBusy(true);
    try {
      await api.deleteProvider(id);
      notify(`Provider ${id} deleted`);
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to delete provider');
    } finally {
      setBusy(false);
    }
  };

  const handleProbeAll = async () => {
    setBusy(true);
    try {
      await api.probeAllProviders();
      notify('Health check completed for all providers');
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Health check failed');
    } finally {
      setBusy(false);
    }
  };

  const handleProbeOne = async (id: string) => {
    setBusy(true);
    try {
      const st = await api.probeProvider(id);
      notify(`Health ${id}: ${st.healthy ? 'HEALTHY' : st.last_error || 'UNHEALTHY'}`);
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Health check failed');
    } finally {
      setBusy(false);
    }
  };

  const handleFetchModels = async (id: string) => {
    setBusy(true);
    try {
      const res = await api.fetchProviderModels(id, true);
      notify(`Saved ${res.models.length} models to ${id}`);
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to fetch models');
    } finally {
      setBusy(false);
    }
  };

  const handlePreviewKeys = async () => {
    if (!effectiveProviderId || !importInput.trim()) return;
    setBusy(true);
    try {
      const prev = await api.previewProviderKeys(effectiveProviderId, importInput);
      setPreview(prev);
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to preview bulk keys');
    } finally {
      setBusy(false);
    }
  };

  const handleImportKeys = async () => {
    if (!effectiveProviderId || !importInput.trim()) return;
    setBusy(true);
    try {
      const res = await api.importProviderKeys(effectiveProviderId, {
        input: importInput,
        priority: importPrio,
        weight: Math.max(1, importWeight),
        rpm_limit: Math.max(0, importRpm),
        tpm_limit: Math.max(0, importTpm),
        quota_limit_usd: importQuotaUsd.trim() ? Number(importQuotaUsd) : null,
      });
      setImportOpen(false);
      setImportInput('');
      setPreview(null);
      notify(`Imported ${res.imported} keys (${res.skipped_existing} already existed)`);
      await onRefresh();
      await loadKeys(effectiveProviderId);
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to import keys');
    } finally {
      setBusy(false);
    }
  };

  const handleBulkAction = async (
    action: 'enable' | 'disable' | 'delete' | 'clear_cooldown',
    reason?: string,
  ) => {
    if (!effectiveProviderId || visibleSelected.length === 0) return;
    setBusy(true);
    try {
      const res = await api.bulkProviderKeys(effectiveProviderId, visibleSelected, action, reason);
      setSelectedKeyIds([]);
      setDisableModalOpen(false);
      notify(`Action ${action}: ${res.affected} keys updated`);
      await onRefresh();
      await loadKeys(effectiveProviderId);
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Bulk action failed');
    } finally {
      setBusy(false);
    }
  };

  const handleTestAllKeys = async () => {
    if (!effectiveProviderId) return;
    setBusy(true);
    try {
      const results = await api.testAllProviderKeys(effectiveProviderId);
      const next: Record<string, ProviderKeyTestResult> = {};
      let okCount = 0;
      results.forEach((r) => {
        next[r.key_id] = r;
        if (r.ok) okCount++;
      });
      setTestMap(next);
      notify(`Test complete: ${okCount}/${results.length} keys OK`);
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to test all keys');
    } finally {
      setBusy(false);
    }
  };

  const handleTestSingleKey = async (keyId: string) => {
    if (!effectiveProviderId) return;
    setBusy(true);
    try {
      const r = await api.testSingleProviderKey(effectiveProviderId, keyId);
      setTestMap((prev) => ({ ...prev, [r.key_id]: r }));
      notify(r.ok ? `${r.label}: OK (${r.latency_ms} ms)` : `${r.label}: HTTP ${r.status_code}`);
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Connection test failed');
    } finally {
      setBusy(false);
    }
  };

  const handleSaveKeyPatch = async () => {
    if (!effectiveProviderId || !editKeyTarget) return;
    setBusy(true);
    try {
      await api.updateProviderKey(effectiveProviderId, editKeyTarget.id, {
        label: editKeyTarget.label,
        priority: editKeyTarget.priority,
        weight: Math.max(1, editKeyTarget.weight),
        rpm_limit: Math.max(0, editKeyTarget.rpm_limit),
        tpm_limit: Math.max(0, editKeyTarget.tpm_limit),
        quota_limit_usd: editKeyTarget.quota_limit_usd ?? null,
        status: editKeyTarget.status,
      });
      setEditKeyTarget(null);
      notify('Provider key updated');
      await onRefresh();
      await loadKeys(effectiveProviderId);
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to update key');
    } finally {
      setBusy(false);
    }
  };

  const handleDeleteSingleKey = async (keyId: string) => {
    if (!effectiveProviderId) return;
    setBusy(true);
    try {
      await api.deleteProviderKey(effectiveProviderId, keyId);
      notify('Provider key deleted');
      await onRefresh();
      await loadKeys(effectiveProviderId);
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to delete key');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex flex-col gap-4">
      <ProviderListCard
        providers={providers}
        statusById={statusById}
        selectedProviderId={effectiveProviderId}
        busy={busy}
        onSelectProvider={(id) => handleSelectProvider(id, { scrollOnMobile: true })}
        onProbeAll={() => void handleProbeAll()}
        onProbeOne={(id) => void handleProbeOne(id)}
        onFetchModels={(id) => void handleFetchModels(id)}
        onNewProvider={openNewProvider}
        onEditProvider={openEditProvider}
        onDeleteProvider={(id) => void handleDeleteProvider(id)}
      />

      {activeProvider && (
        <ProviderKeyPoolCard
          poolRef={keyPoolRef}
          providers={providers}
          statusById={statusById}
          activeProvider={activeProvider}
          keys={keys}
          keysLoading={keysLoading}
          poolFlash={poolFlash}
          filteredKeys={filteredKeys}
          visibleSelected={visibleSelected}
          allVisibleSelected={allVisibleSelected}
          keySearch={keySearch}
          setKeySearch={setKeySearch}
          keyFilter={keyFilter}
          setKeyFilter={setKeyFilter}
          setSelectedKeyIds={setSelectedKeyIds}
          testMap={testMap}
          busy={busy}
          onSelectProvider={(id) => handleSelectProvider(id, { scrollOnMobile: false })}
          onTestAllKeys={() => void handleTestAllKeys()}
          onOpenImport={() => {
            setPreview(null);
            setImportOpen(true);
          }}
          onBulkAction={(action) => void handleBulkAction(action)}
          onOpenDisableModal={() => setDisableModalOpen(true)}
          onTestSingleKey={(id) => void handleTestSingleKey(id)}
          onEditKey={setEditKeyTarget}
          onDeleteSingleKey={(id) => void handleDeleteSingleKey(id)}
        />
      )}

      <ProviderEditorModal
        open={provModalOpen}
        confirmClearUrlOpen={confirmClearUrlModal}
        editingOriginalUrl={editingOriginalUrl}
        busy={busy}
        fetchingModels={fetchingModalModels}
        provForm={provForm}
        setProvForm={setProvForm}
        provRawSecret={provRawSecret}
        setProvRawSecret={setProvRawSecret}
        provModelsText={provModelsText}
        setProvModelsText={setProvModelsText}
        provHeadersText={provHeadersText}
        setProvHeadersText={setProvHeadersText}
        onFetchModels={() => void handleFetchModalModels()}
        onClose={() => setProvModalOpen(false)}
        onCloseConfirmClear={() => setConfirmClearUrlModal(false)}
        onSubmit={(confirmClear) => void submitProvider(confirmClear)}
      />

      <KeyPoolModals
        providerId={effectiveProviderId}
        busy={busy}
        importOpen={importOpen}
        onCloseImport={() => setImportOpen(false)}
        importInput={importInput}
        setImportInput={setImportInput}
        importPrio={importPrio}
        setImportPrio={setImportPrio}
        importWeight={importWeight}
        setImportWeight={setImportWeight}
        importRpm={importRpm}
        setImportRpm={setImportRpm}
        importTpm={importTpm}
        setImportTpm={setImportTpm}
        importQuotaUsd={importQuotaUsd}
        setImportQuotaUsd={setImportQuotaUsd}
        preview={preview}
        onResetPreview={() => setPreview(null)}
        onPreviewKeys={() => void handlePreviewKeys()}
        onImportKeys={() => void handleImportKeys()}
        editKeyTarget={editKeyTarget}
        setEditKeyTarget={setEditKeyTarget}
        onSaveKeyPatch={() => void handleSaveKeyPatch()}
        disableModalOpen={disableModalOpen}
        onCloseDisableModal={() => setDisableModalOpen(false)}
        disableReason={disableReason}
        setDisableReason={setDisableReason}
        selectedCount={visibleSelected.length}
        onConfirmDisable={() => void handleBulkAction('disable', disableReason)}
      />
    </div>
  );
}
