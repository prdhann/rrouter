import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useReducedMotion } from 'motion/react';
import { GitBranch, RefreshCw, Search, X } from 'lucide-react';
import {
  api,
  PRESET_META,
  setCsrfToken,
  setUnauthorizedHandler,
  type ClientBudgetStatus,
  type ClientKeyRecord,
  type CreatedClientKey,
  type MeResponse,
  type ModelFlags,
  type ModelPrice,
  type ProviderConfig,
  type ProviderHealthStatus,
  type RequestLogEntry,
  type RouteWithWarnings,
  type UsageSummary,
  type VendorPreset,
} from './api';
import { AmbientStage } from './components/AmbientStage';
import { BrandLoader, PageSkeleton } from './components/BrandLoader';
import { BrandMark } from './components/BrandMark';
import { CommandPalette } from './components/CommandPalette';
import { TAB_HEADER, type NavTab } from './components/navConfig';
import { Sidebar, type GatewayRailStats } from './components/Sidebar';
import { TraceDrawer } from './components/TraceDrawer';
import { Button, CopyButton, GlassCard, Modal, Select, Toast } from './components/ui';
import { useControlledPolling } from './hooks/useControlledPolling';
import { CliToolsPage, type RecentRawKey } from './pages/CliToolsPage';
import { EndpointKeysPage } from './pages/EndpointKeysPage';
import { LoginPage } from './pages/LoginPage';
import { LogsPage } from './pages/LogsPage';
import { OverviewPage } from './pages/OverviewPage';
import { ProvidersPage } from './pages/ProvidersPage';
import { RoutesPage } from './pages/RoutesPage';
import { SettingsPage } from './pages/SettingsPage';
import { UsagePage } from './pages/UsagePage';

export const TAB_SWITCH_SKELETON_MS = 240;

export default function App() {
  const prefersReducedMotion = useReducedMotion();
  const [booting, setBooting] = useState(true);
  const [me, setMe] = useState<MeResponse | null>(null);
  const [authNotice, setAuthNotice] = useState<string | null>(null);
  const [activeTab, setActiveTab] = useState<NavTab>('overview');
  const [tabSwitching, setTabSwitching] = useState(false);
  const tabSwitchTimerRef = useRef<number>(0);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [mobileMoreOpen, setMobileMoreOpen] = useState(false);
  const [cmdOpen, setCmdOpen] = useState(false);
  const [selectedTrace, setSelectedTrace] = useState<RequestLogEntry | null>(null);

  const [summary, setSummary] = useState<UsageSummary | null>(null);
  const [providers, setProviders] = useState<ProviderConfig[]>([]);
  const [providerStatuses, setProviderStatuses] = useState<ProviderHealthStatus[]>([]);
  const [routes, setRoutes] = useState<RouteWithWarnings[]>([]);
  const [clientKeys, setClientKeys] = useState<ClientKeyRecord[]>([]);
  const [budgets, setBudgets] = useState<ClientBudgetStatus[]>([]);
  const [prices, setPrices] = useState<ModelPrice[]>([]);
  const [flags, setFlags] = useState<ModelFlags[]>([]);
  const [recentLogs, setRecentLogs] = useState<RequestLogEntry[]>([]);
  const [loadingLogs, setLoadingLogs] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [lastUpdated, setLastUpdated] = useState<Date | null>(null);
  const [refreshWarning, setRefreshWarning] = useState<string | null>(null);

  const [wizardOpen, setWizardOpen] = useState(false);
  const [wizardDismissed, setWizardDismissed] = useState(false);
  const [recentRawKey, setRecentRawKey] = useState<RecentRawKey | null>(null);
  const [toastMsg, setToastMsg] = useState<string | null>(null);
  const toastTimerRef = useRef<number>(0);

  const notify = useCallback((msg: string) => {
    setToastMsg(msg);
    window.clearTimeout(toastTimerRef.current);
    toastTimerRef.current = window.setTimeout(() => setToastMsg(null), 2600);
  }, []);

  const refreshAll = useCallback(async (): Promise<{
    ok: boolean;
    failed: string[];
    errorMessage?: string;
  }> => {
    setRefreshing(true);
    setLoadingLogs(true);
    try {
      const results = await Promise.allSettled([
        api.me(),
        api.summary(24),
        api.providers(),
        api.providerStatus(),
        api.routes(),
        api.keys(),
        api.keyBudgets(),
        api.prices(),
        api.flags(),
        api.logs({ limit: 8 }),
      ]);

      const labels = [
        'session',
        'summary',
        'providers',
        'provider status',
        'routes',
        'client keys',
        'budgets',
        'prices',
        'model flags',
        'recent logs',
      ];

      const [
        meRes,
        sumRes,
        provsRes,
        pStatRes,
        rtsRes,
        cKeysRes,
        bStatRes,
        prcRes,
        flgRes,
        rLogsRes,
      ] = results;

      if (meRes.status === 'fulfilled') {
        if (meRes.value.csrf_token) setCsrfToken(meRes.value.csrf_token);
        setMe(meRes.value);
      }
      if (sumRes.status === 'fulfilled') setSummary(sumRes.value);
      if (provsRes.status === 'fulfilled') setProviders(provsRes.value);
      if (pStatRes.status === 'fulfilled') setProviderStatuses(pStatRes.value);
      if (rtsRes.status === 'fulfilled') setRoutes(rtsRes.value);
      if (cKeysRes.status === 'fulfilled') setClientKeys(cKeysRes.value);
      if (bStatRes.status === 'fulfilled') setBudgets(bStatRes.value);
      if (prcRes.status === 'fulfilled') setPrices(prcRes.value);
      if (flgRes.status === 'fulfilled') setFlags(flgRes.value);
      if (rLogsRes.status === 'fulfilled') setRecentLogs(rLogsRes.value);

      const failed: string[] = [];
      let firstError: string | undefined;
      results.forEach((r, idx) => {
        if (r.status === 'rejected') {
          failed.push(labels[idx]);
          if (!firstError) {
            firstError = r.reason instanceof Error ? r.reason.message : 'Failed to load data';
          }
        }
      });

      if (failed.length < results.length) {
        setLastUpdated(new Date());
      }

      if (failed.length > 0) {
        const msg = `Partial refresh failed (${failed.join(', ')}): ${firstError}`;
        setRefreshWarning(msg);
        return { ok: false, failed, errorMessage: msg };
      }

      setRefreshWarning(null);
      return { ok: true, failed: [] };
    } finally {
      setRefreshing(false);
      setLoadingLogs(false);
    }
  }, []);

  const refreshAfterMutation = useCallback(async () => {
    await refreshAll();
  }, [refreshAll]);

  const pollLiveMetrics = useCallback(async (): Promise<boolean> => {
    const results = await Promise.allSettled([
      api.summary(24),
      api.providerStatus(),
      api.keyBudgets(),
      api.logs({ limit: 8 }),
    ]);

    const [sumRes, pStatRes, bStatRes, rLogsRes] = results;
    if (sumRes.status === 'fulfilled') setSummary(sumRes.value);
    if (pStatRes.status === 'fulfilled') setProviderStatuses(pStatRes.value);
    if (bStatRes.status === 'fulfilled') setBudgets(bStatRes.value);
    if (rLogsRes.status === 'fulfilled') setRecentLogs(rLogsRes.value);

    const failures = results.filter((r) => r.status === 'rejected');
    if (failures.length < results.length) {
      setLastUpdated(new Date());
    }
    if (failures.length === 0) {
      setRefreshWarning(null);
      return true;
    }
    return false;
  }, []);

  const polling = useControlledPolling({
    enabled: Boolean(me?.authenticated),
    baseIntervalMs: 15_000,
    maxIntervalMs: 120_000,
    onPoll: pollLiveMetrics,
  });

  useEffect(() => {
    return () => {
      window.clearTimeout(tabSwitchTimerRef.current);
      window.clearTimeout(toastTimerRef.current);
    };
  }, []);

  useEffect(() => {
    setUnauthorizedHandler(() => {
      window.clearTimeout(tabSwitchTimerRef.current);
      setTabSwitching(false);
      setSelectedTrace(null);
      setCmdOpen(false);
      setMobileMoreOpen(false);
      setWizardOpen(false);
      setRecentRawKey(null);
      setAuthNotice('Admin session expired. Please sign in again.');
      setMe((prev) => ({
        authenticated: false,
        encryption_enabled: prev?.encryption_enabled ?? false,
      }));
    });
    return () => setUnauthorizedHandler(null);
  }, []);

  useEffect(() => {
    void (async () => {
      try {
        const res = await api.me();
        if (res.csrf_token) setCsrfToken(res.csrf_token);
        setMe(res);
        if (res.authenticated) {
          await refreshAll();
        }
      } catch {
        setMe({ authenticated: false, encryption_enabled: false });
      } finally {
        setBooting(false);
      }
    })();
  }, [refreshAll]);

  useEffect(() => {
    if (!me?.authenticated) return;
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setCmdOpen((prev) => !prev);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [me?.authenticated]);

  const handleLoginSuccess = async (loggedIn: MeResponse) => {
    if (loggedIn.csrf_token) setCsrfToken(loggedIn.csrf_token);
    setAuthNotice(null);
    setMe(loggedIn);
    await refreshAll();
  };

  const handleLogout = async () => {
    try {
      await api.logout();
    } catch {
      void 0;
    }
    setCsrfToken('');
    window.clearTimeout(tabSwitchTimerRef.current);
    setTabSwitching(false);
    setSelectedTrace(null);
    setCmdOpen(false);
    setMobileMoreOpen(false);
    setRecentRawKey(null);
    setAuthNotice(null);
    setMe((prev) => ({
      authenticated: false,
      encryption_enabled: prev?.encryption_enabled ?? false,
    }));
  };

  const degradedProviders = useMemo(() => {
    const statusById = new Map<string, ProviderHealthStatus>();
    providerStatuses.forEach((s) => statusById.set(s.provider_id, s));
    return providers.filter((p) => {
      if (!p.enabled) return false;
      const st = statusById.get(p.id);
      return Boolean(st && (!st.healthy || st.cooldown_remaining_secs > 0 || st.misconfigured));
    }).length;
  }, [providers, providerStatuses]);

  const gatewayStats: GatewayRailStats = useMemo(() => {
    const totalReq = summary?.total_requests ?? 0;
    const reqPerSecLabel = totalReq > 0 ? `${(totalReq / 86400).toFixed(2)} req/s` : '0 req/s';
    const enabledCount = providers.filter((p) => p.enabled).length;
    const okProviders = Math.max(0, enabledCount - degradedProviders);
    const monthlySpentUsd = budgets.reduce((acc, b) => acc + (b.monthly_spent_usd ?? 0), 0);
    const monthlyBudgetUsd = budgets.reduce((acc, b) => acc + (b.monthly_budget_usd ?? 0), 0);
    return {
      reqPerSecLabel,
      okProviders,
      degradedProviders,
      monthlySpentUsd,
      monthlyBudgetUsd,
    };
  }, [summary, providers, degradedProviders, budgets]);

  if (booting) {
    return (
      <div className="min-h-screen flex items-center justify-center relative">
        <AmbientStage />
        <div className="relative z-10">
          <BrandLoader label="Loading rrouter..." />
        </div>
      </div>
    );
  }

  if (!me?.authenticated) {
    return (
      <LoginPage
        encryptionEnabled={me?.encryption_enabled ?? false}
        notice={authNotice}
        onSuccess={(res) => void handleLoginSuccess(res)}
      />
    );
  }

  const header = TAB_HEADER[activeTab];
  const activeKeyCount = clientKeys.filter((k) => k.active).length;

  const selectTab = (tab: NavTab) => {
    if (tab === activeTab) {
      window.scrollTo({ top: 0, behavior: prefersReducedMotion ? 'auto' : 'smooth' });
      return;
    }
    window.clearTimeout(tabSwitchTimerRef.current);
    setActiveTab(tab);
    if (prefersReducedMotion) {
      setTabSwitching(false);
    } else {
      setTabSwitching(true);
      tabSwitchTimerRef.current = window.setTimeout(() => {
        setTabSwitching(false);
      }, TAB_SWITCH_SKELETON_MS);
    }
    window.scrollTo({ top: 0, behavior: prefersReducedMotion ? 'auto' : 'smooth' });
  };

  const handleManualRefresh = () => {
    void refreshAll().then((res) => {
      if (res.ok) {
        notify('Gateway data refreshed');
      } else if (res.errorMessage) {
        notify(res.errorMessage);
      }
    });
  };

  return (
    <>
      <AmbientStage />

      <div className={`app-shell ${sidebarCollapsed ? 'collapsed' : ''}`}>
        <Sidebar
          activeTab={activeTab}
          onSelect={selectTab}
          collapsed={sidebarCollapsed}
          onToggleCollapsed={() => setSidebarCollapsed((c) => !c)}
          counts={{
            keys: activeKeyCount,
            providers: providers.length,
            routes: routes.length,
            degradedProviders,
          }}
          gatewayStats={gatewayStats}
          lastUpdated={lastUpdated}
          pollBackoffSecs={
            polling.consecutiveErrors > 0 ? Math.round(polling.nextDelayMs / 1000) : null
          }
          refreshing={refreshing}
          onManualRefresh={handleManualRefresh}
          onOpenCommandPalette={() => setCmdOpen(true)}
          encryptionEnabled={me.encryption_enabled}
          onLogout={() => void handleLogout()}
          mobileMoreOpen={mobileMoreOpen}
          setMobileMoreOpen={setMobileMoreOpen}
        />

        <main className="flex flex-col gap-5 min-w-0">
          <div className="mobile-header">
            <button
              type="button"
              onClick={() => selectTab('overview')}
              className="inline-flex items-center gap-2.5 bg-transparent border-none p-0 text-[var(--ink)] font-semibold text-[15px] tracking-tight"
            >
              <span className="brand-mark-tile w-7 h-7">
                <BrandMark size={16} />
              </span>
              <span>rrouter</span>
            </button>
            <div className="inline-flex items-center gap-1.5">
              <button
                type="button"
                onClick={() => setCmdOpen(true)}
                aria-label="Open quick jump"
                className="gk-btn gk-btn-icon"
              >
                <Search className="w-4 h-4" aria-hidden="true" />
              </button>
              <button
                type="button"
                onClick={handleManualRefresh}
                disabled={refreshing}
                aria-label="Refresh data"
                className="gk-btn gk-btn-icon"
              >
                <RefreshCw
                  className={`w-4 h-4 ${refreshing ? 'animate-spin' : ''}`}
                  aria-hidden="true"
                />
              </button>
            </div>
          </div>

          <header className="pb-3.5 border-b border-[var(--line)] flex items-end justify-between gap-3 flex-wrap">
            <div className="min-w-0">
              <h1 className="text-[24px] font-semibold tracking-tight text-[var(--ink)] m-0 leading-tight">
                {header.title}
              </h1>
              <p className="text-[13px] text-[var(--ink-secondary)] mt-1.5 mb-0">
                {header.subtitle}
              </p>
            </div>
            {activeTab === 'overview' && (
              <div className="flex items-center gap-2">
                <Button size="sm" onClick={() => selectTab('cli')}>
                  CLI Snippets
                </Button>
                <Button
                  size="sm"
                  variant={providers.length === 0 && !wizardDismissed ? 'default' : 'primary'}
                  onClick={() => selectTab('endpoint')}
                >
                  Manage Keys
                </Button>
              </div>
            )}
          </header>

          {refreshWarning && (
            <div
              role="alert"
              className="px-4 py-2.5 rounded-2xl border border-[var(--warn-border)] bg-[var(--warn-bg)] text-[var(--warn)] text-xs flex items-center justify-between gap-3 flex-wrap"
            >
              <span>{refreshWarning}</span>
              <div className="flex items-center gap-2">
                <Button size="sm" onClick={handleManualRefresh} disabled={refreshing}>
                  Retry
                </Button>
                <button
                  type="button"
                  aria-label="Dismiss refresh warning"
                  onClick={() => setRefreshWarning(null)}
                  className="gk-btn gk-btn-sm"
                >
                  Dismiss
                </button>
              </div>
            </div>
          )}

          {activeTab === 'overview' && providers.length === 0 && !wizardDismissed && (
            <GlassCard className="relative py-3.5 px-4 border-[var(--accent-border)]">
              <div className="flex flex-col sm:flex-row sm:items-center sm:justify-between gap-3 pr-10 sm:pr-0">
                <div className="flex items-start sm:items-center gap-2.5 text-xs text-[var(--ink)] leading-relaxed">
                  <GitBranch
                    className="w-4 h-4 text-[var(--accent)] shrink-0 mt-0.5 sm:mt-0"
                    aria-hidden="true"
                  />
                  <span>
                    No upstream providers configured yet. Run <strong>Quick Setup</strong> to create
                    your first provider, default route, and Client API Key.
                  </span>
                </div>
                <div className="flex items-center gap-2 shrink-0">
                  <Button size="sm" variant="primary" onClick={() => setWizardOpen(true)}>
                    Start Quick Setup
                  </Button>
                  <button
                    type="button"
                    aria-label="Dismiss quick setup banner"
                    onClick={() => setWizardDismissed(true)}
                    className="gk-btn gk-btn-icon !w-8 !h-8 !min-h-8 absolute top-3 right-3 sm:static"
                  >
                    <X className="w-4 h-4" aria-hidden="true" />
                  </button>
                </div>
              </div>
            </GlassCard>
          )}

          {(!lastUpdated && refreshing) || tabSwitching ? (
            <PageSkeleton label={`Loading ${header.title}...`} />
          ) : (
            <div key={activeTab} className="min-w-0 gk-tab-enter">
                {activeTab === 'overview' && (
                  <OverviewPage
                    summary={summary}
                    providers={providers}
                    statuses={providerStatuses}
                    clientKeys={clientKeys}
                    recentLogs={recentLogs}
                    loadingLogs={loadingLogs}
                    onSelectLog={setSelectedTrace}
                    onNavigate={selectTab}
                  />
                )}

                {activeTab === 'endpoint' && (
                  <EndpointKeysPage
                    keys={clientKeys}
                    budgets={budgets}
                    routes={routes}
                    onRefresh={refreshAfterMutation}
                    onKeyCreated={(created) =>
                      setRecentRawKey({
                        name: created.record.profile.name,
                        rawKey: created.raw_key,
                      })
                    }
                    notify={notify}
                  />
                )}

                {activeTab === 'providers' && (
                  <ProvidersPage
                    providers={providers}
                    statuses={providerStatuses}
                    onRefresh={refreshAfterMutation}
                    notify={notify}
                  />
                )}

                {activeTab === 'routes' && (
                  <RoutesPage
                    routes={routes}
                    providers={providers}
                    clientKeys={clientKeys}
                    prices={prices}
                    flags={flags}
                    onRefresh={refreshAfterMutation}
                    onOpenProviders={() => selectTab('providers')}
                    notify={notify}
                  />
                )}

                {activeTab === 'usage' && <UsagePage budgets={budgets} notify={notify} />}

                {activeTab === 'cli' && (
                  <CliToolsPage
                    routes={routes}
                    recentRawKey={recentRawKey}
                    onClearRecentRawKey={() => setRecentRawKey(null)}
                    notify={notify}
                  />
                )}

                {activeTab === 'logs' && (
                  <LogsPage notify={notify} onSelectLog={setSelectedTrace} />
                )}

                {activeTab === 'settings' && (
                  <SettingsPage
                    username={me.username}
                    encryptionEnabled={me.encryption_enabled}
                    snapshotVersion={me.snapshot_version}
                    activeKeyCount={activeKeyCount}
                    onRefresh={refreshAfterMutation}
                    onLogout={() => void handleLogout()}
                    notify={notify}
                  />
                )}
            </div>
          )}
        </main>
      </div>

      <CommandPalette
        open={cmdOpen}
        routes={routes}
        onClose={() => setCmdOpen(false)}
        onSelectTab={selectTab}
        onRefresh={handleManualRefresh}
      />

      <TraceDrawer
        entry={selectedTrace}
        onClose={() => setSelectedTrace(null)}
        notify={notify}
      />

      <QuickSetupWizard
        open={wizardOpen}
        onClose={() => setWizardOpen(false)}
        onComplete={refreshAfterMutation}
        onKeyCreated={(created) =>
          setRecentRawKey({
            name: created.record.profile.name,
            rawKey: created.raw_key,
          })
        }
        notify={notify}
      />

      <Toast message={toastMsg} />
    </>
  );
}

function QuickSetupWizard({
  open,
  onClose,
  onComplete,
  onKeyCreated,
  notify,
}: {
  open: boolean;
  onClose: () => void;
  onComplete: () => Promise<void>;
  onKeyCreated?: (created: CreatedClientKey) => void;
  notify: (msg: string) => void;
}) {
  const [preset, setPreset] = useState<VendorPreset>('openai');
  const [providerId, setProviderId] = useState('openai');
  const [baseUrl, setBaseUrl] = useState(PRESET_META.openai.base_url);
  const [model, setModel] = useState(PRESET_META.openai.sample_models[0]);
  const [apiKey, setApiKey] = useState('');
  const [routeName, setRouteName] = useState('main');
  const [clientName, setClientName] = useState('local-dev');
  const [dailyTok, setDailyTok] = useState('');
  const [createdKey, setCreatedKey] = useState<CreatedClientKey | null>(null);
  const [busy, setBusy] = useState(false);

  const handleRunWizard = async () => {
    const meta = PRESET_META[preset];
    setBusy(true);
    try {
      await api.saveProvider(
        {
          id: providerId.trim() || preset,
          name: meta.label,
          preset,
          format: meta.format,
          base_url: baseUrl.trim(),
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
          models: [model.trim()],
        },
        apiKey.trim() || undefined,
      );

      await api.saveRoute({
        name: routeName.trim() || 'main',
        description: 'Default route',
        targets: [
          {
            provider_id: providerId.trim() || preset,
            model: model.trim(),
            tier: 1,
            weight: 1,
          },
        ],
        pick: 'ordered',
        tries: 2,
        retry_count: 1,
        retry_backoff_ms: 200,
        hedge_delay_ms: null,
        vision_adapter: {
          enabled: false,
          mode: 'describe',
          vision_targets: [],
          custom_prompt: null,
          cache_ttl_secs: 3600,
        },
        sticky_session: false,
        sticky_ttl_secs: 300,
        compress_tool_output: null,
        exact_cache_ttl_secs: null,
        enabled: true,
      });

      const created = await api.createKey({
        key_id: '',
        name: clientName.trim() || 'local-dev',
        allowed_routes: [],
        default_route: routeName.trim() || 'main',
        rpm_limit: 0,
        tpm_limit: 0,
        max_concurrency: 0,
        daily_budget_usd: null,
        monthly_budget_usd: null,
        daily_token_limit: dailyTok.trim() ? Number(dailyTok) : null,
        monthly_token_limit: null,
        expires_at: null,
        allowed_tools: [],
      });

      setCreatedKey(created);
      onKeyCreated?.(created);
      await onComplete();
      notify('Quick setup completed');
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Quick setup failed');
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal open={open} title="Quick Setup — rrouter v0.7" onClose={onClose} maxWidth="max-w-xl">
      {createdKey ? (
        <div className="flex flex-col gap-3">
          <div className="px-3.5 py-2.5 rounded-xl bg-[var(--ok-bg)] border border-[var(--ok-border)] text-[var(--ok)] text-xs">
            Provider, route <strong>{routeName}</strong>, and client key have been created. Save
            your client key now:
          </div>
          <div className="gk-recessed p-3.5 flex items-center justify-between gap-2 flex-wrap">
            <code className="mono text-xs text-[var(--ink)] break-all">{createdKey.raw_key}</code>
            <CopyButton text={createdKey.raw_key} onCopied={notify} />
          </div>
          <div className="flex justify-end mt-2">
            <Button
              variant="primary"
              onClick={() => {
                setCreatedKey(null);
                onClose();
              }}
            >
              Done
            </Button>
          </div>
        </div>
      ) : (
        <div className="flex flex-col gap-3.5">
          <div className="flex flex-col gap-2.5">
            <div className="text-[11px] font-semibold uppercase tracking-wider text-[var(--ink-muted)]">
              1. Upstream Provider
            </div>
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <div>
                <label
                  htmlFor="wiz-preset"
                  className="block text-xs text-[var(--ink-secondary)] mb-1"
                >
                  Provider Preset
                </label>
                <Select
                  id="wiz-preset"
                  ariaLabel="Provider Preset"
                  value={preset}
                  onChange={(val) => {
                    const p = val as VendorPreset;
                    const meta = PRESET_META[p];
                    setPreset(p);
                    setProviderId(p === 'custom_openai' ? 'custom-1' : p);
                    setBaseUrl(meta.base_url);
                    setModel(meta.sample_models[0]);
                  }}
                  options={(Object.keys(PRESET_META) as VendorPreset[]).map((k) => ({
                    value: k,
                    label: PRESET_META[k].label,
                  }))}
                />
              </div>
              <div>
                <label
                  htmlFor="wiz-provider-id"
                  className="block text-xs text-[var(--ink-secondary)] mb-1"
                >
                  Provider ID
                </label>
                <input
                  id="wiz-provider-id"
                  className="gk-input mono"
                  value={providerId}
                  onChange={(e) => setProviderId(e.target.value)}
                />
              </div>
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <div>
                <label
                  htmlFor="wiz-base-url"
                  className="block text-xs text-[var(--ink-secondary)] mb-1"
                >
                  Base URL
                </label>
                <input
                  id="wiz-base-url"
                  type="url"
                  className="gk-input mono"
                  value={baseUrl}
                  onChange={(e) => setBaseUrl(e.target.value)}
                />
              </div>
              <div>
                <label
                  htmlFor="wiz-model"
                  className="block text-xs text-[var(--ink-secondary)] mb-1"
                >
                  Primary Model
                </label>
                <input
                  id="wiz-model"
                  className="gk-input mono"
                  value={model}
                  onChange={(e) => setModel(e.target.value)}
                />
              </div>
            </div>
          </div>

          <div className="flex flex-col gap-1.5 pt-2 border-t border-[var(--line)]">
            <label htmlFor="wiz-api-key" className="block text-xs text-[var(--ink-secondary)]">
              2. Upstream API Key (optional for local Ollama)
            </label>
            <input
              id="wiz-api-key"
              type="password"
              className="gk-input mono"
              placeholder="sk-..."
              value={apiKey}
              onChange={(e) => setApiKey(e.target.value)}
            />
            <p className="text-[11px] text-[var(--ink-muted)] m-0 leading-relaxed">
              For local/plaintext <code className="mono text-[var(--ink-secondary)]">http://</code>{' '}
              endpoints (such as Ollama), start the server with{' '}
              <code className="mono text-[var(--ink-secondary)]">
                RROUTER_ALLOWED_BASE_URL_HOSTS=127.0.0.1,localhost
              </code>
              .
            </p>
          </div>

          <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 pt-2 border-t border-[var(--line)]">
            <div>
              <label htmlFor="wiz-route" className="block text-xs text-[var(--ink-secondary)] mb-1">
                3. Primary Route Name
              </label>
              <input
                id="wiz-route"
                className="gk-input mono"
                value={routeName}
                onChange={(e) => setRouteName(e.target.value)}
              />
            </div>
            <div>
              <label
                htmlFor="wiz-client"
                className="block text-xs text-[var(--ink-secondary)] mb-1"
              >
                4. Client API Key Name
              </label>
              <input
                id="wiz-client"
                className="gk-input"
                value={clientName}
                onChange={(e) => setClientName(e.target.value)}
              />
            </div>
          </div>

          <div>
            <label
              htmlFor="wiz-daily-tok"
              className="block text-xs text-[var(--ink-secondary)] mb-1"
            >
              Daily Token Quota (optional)
            </label>
            <input
              id="wiz-daily-tok"
              type="number"
              inputMode="numeric"
              min={0}
              className="gk-input mono"
              placeholder="2000000 (2M tokens)"
              value={dailyTok}
              onChange={(e) => setDailyTok(e.target.value)}
            />
          </div>

          <div className="flex justify-end gap-2 mt-2">
            <Button onClick={onClose}>Cancel</Button>
            <Button
              variant="primary"
              disabled={busy || !baseUrl.trim() || !model.trim()}
              onClick={() => void handleRunWizard()}
            >
              {busy ? 'Setting up...' : 'Create Provider, Route & Key'}
            </Button>
          </div>
        </div>
      )}
    </Modal>
  );
}
