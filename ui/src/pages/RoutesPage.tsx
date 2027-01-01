import { useMemo, useState } from 'react';
import { AlertTriangle, Eraser, Plus, Search } from 'lucide-react';
import {
  api,
  type ClientKeyRecord,
  type ModelFlags,
  type ModelPrice,
  type ProviderConfig,
  type RouteConfig,
  type RouteTarget,
  type RouteWithWarnings,
} from '../api';
import {
  Badge,
  Button,
  CardHeader,
  CopyButton,
  GlassCard,
  SegmentedControl,
} from '../components/ui';
import { ModelFlagsSection } from './routes/ModelFlagsSection';
import { PricesSection } from './routes/PricesSection';
import { RouteEditorModal } from './routes/RouteEditorModal';
import { RouteSimulatorCard } from './routes/RouteSimulatorCard';

function defaultRoute(providers: ProviderConfig[]): RouteConfig {
  const firstProv = providers[0];
  return {
    name: '',
    description: '',
    targets: [
      {
        provider_id: firstProv?.id ?? '',
        model: firstProv?.models[0] ?? '',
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
  };
}

export function RoutesPage({
  routes,
  providers,
  clientKeys,
  prices,
  flags,
  onRefresh,
  onOpenProviders,
  notify,
}: {
  routes: RouteWithWarnings[];
  providers: ProviderConfig[];
  clientKeys: ClientKeyRecord[];
  prices: ModelPrice[];
  flags: ModelFlags[];
  onRefresh: () => Promise<void>;
  onOpenProviders?: () => void;
  notify: (msg: string) => void;
}) {
  const [subTab, setSubTab] = useState<'routes' | 'prices' | 'flags'>('routes');
  const [search, setSearch] = useState('');
  const [busy, setBusy] = useState(false);

  const [routeModalOpen, setRouteModalOpen] = useState(false);
  const [routeForm, setRouteForm] = useState<RouteConfig>(() => defaultRoute(providers));

  const filteredRoutes = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return routes;
    return routes.filter(
      (rw) =>
        rw.route.name.toLowerCase().includes(q) ||
        rw.route.targets.some(
          (t) => t.provider_id.toLowerCase().includes(q) || t.model.toLowerCase().includes(q),
        ),
    );
  }, [routes, search]);

  const openNewRoute = () => {
    setRouteForm(defaultRoute(providers));
    setRouteModalOpen(true);
  };

  const openEditRoute = (r: RouteConfig) => {
    setRouteForm(JSON.parse(JSON.stringify(r)) as RouteConfig);
    setRouteModalOpen(true);
  };

  const handleSaveRoute = async () => {
    const cleanTargets: RouteTarget[] = routeForm.targets
      .map((t) => ({
        provider_id: t.provider_id.trim(),
        model: t.model.trim(),
        tier: Math.max(0, Number(t.tier) || 0),
        weight: Math.max(1, Number(t.weight) || 1),
      }))
      .filter((t) => t.provider_id && t.model);

    if (!routeForm.name.trim() || cleanTargets.length === 0) {
      notify('Enter a route name and at least 1 valid target');
      return;
    }

    const visionTargets: RouteTarget[] = routeForm.vision_adapter.enabled
      ? routeForm.vision_adapter.vision_targets
          .map((t) => ({
            provider_id: t.provider_id.trim(),
            model: t.model.trim(),
            tier: Math.max(0, Number(t.tier) || 0),
            weight: Math.max(1, Number(t.weight) || 1),
          }))
          .filter((t) => t.provider_id && t.model)
      : [];

    setBusy(true);
    try {
      await api.saveRoute({
        ...routeForm,
        name: routeForm.name.trim(),
        targets: cleanTargets,
        vision_adapter: {
          ...routeForm.vision_adapter,
          vision_targets: visionTargets,
        },
      });
      setRouteModalOpen(false);
      notify(`Route ${routeForm.name.trim()} saved`);
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to save route');
    } finally {
      setBusy(false);
    }
  };

  const handleDeleteRoute = async (name: string) => {
    setBusy(true);
    try {
      await api.deleteRoute(name);
      notify(`Route ${name} deleted`);
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to delete route');
    } finally {
      setBusy(false);
    }
  };

  const handleClearCache = async () => {
    setBusy(true);
    try {
      await api.clearCache();
      notify('Exact-match cache cleared');
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to clear cache');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-center justify-between gap-3 flex-wrap">
        <SegmentedControl
          ariaLabel="Routes sub-tabs"
          value={subTab}
          onChange={setSubTab}
          options={[
            { value: 'routes', label: `Routes (${routes.length})` },
            { value: 'prices', label: `Prices (${prices.length})` },
            { value: 'flags', label: `Model Flags (${flags.length})` },
          ]}
        />
      </div>

      {subTab === 'routes' && (
        <>
          <GlassCard>
            <CardHeader
              title="Routes & Vision Adapter"
              subtitle="Ordered fallback tiers, pick strategies, sticky sessions, tool output compression, and exact-match cache"
              action={
                <>
                  <Button size="sm" disabled={busy} onClick={() => void handleClearCache()}>
                    <Eraser className="w-3.5 h-3.5" aria-hidden="true" />
                    Clear Cache
                  </Button>
                  <Button size="sm" variant="primary" onClick={openNewRoute}>
                    <Plus className="w-3.5 h-3.5" aria-hidden="true" />
                    Create Route
                  </Button>
                </>
              }
            />

            <div className="mb-3">
              <label className="gk-recessed flex items-center gap-2 px-3 h-9 w-full max-w-xs">
                <Search className="w-3.5 h-3.5 text-[var(--ink-muted)]" aria-hidden="true" />
                <span className="sr-only">Search route or model</span>
                <input
                  type="search"
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  placeholder="Search route or model..."
                  className="bg-transparent border-none outline-none text-xs w-full text-[var(--ink)]"
                />
              </label>
            </div>

            <div className="gk-table-wrap">
              <table className="gk-table">
                <thead>
                  <tr>
                    <th>Route</th>
                    <th>Pick</th>
                    <th>Tier Chain</th>
                    <th>Options</th>
                    <th className="text-right">Tries</th>
                    <th className="text-right">Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredRoutes.length === 0 ? (
                    <tr>
                      <td colSpan={6} className="text-center py-6 text-[var(--ink-muted)]">
                        No routes configured yet. Click <strong>Create Route</strong> to build a
                        fallback chain.
                      </td>
                    </tr>
                  ) : (
                    filteredRoutes.map(({ route, vision_warnings }) => (
                      <tr key={route.name}>
                        <td>
                          <div className="mono font-semibold text-[var(--ink)]">{route.name}</div>
                          {route.description && (
                            <div className="text-[11px] text-[var(--ink-muted)]">
                              {route.description}
                            </div>
                          )}
                          {vision_warnings.length > 0 && (
                            <div className="flex items-center gap-1 text-[11px] text-[var(--warn)] mt-0.5">
                              <AlertTriangle className="w-3 h-3" aria-hidden="true" />
                              {vision_warnings[0].message}
                            </div>
                          )}
                        </td>
                        <td className="mono">{route.pick}</td>
                        <td className="mono text-xs !whitespace-normal leading-snug">
                          <div className="flex flex-col gap-0.5">
                            {route.targets.map((t, i) => (
                              <span key={`${t.provider_id}-${t.model}-${i}`} className="break-words">
                                T{t.tier}:{t.provider_id}/{t.model}
                              </span>
                            ))}
                          </div>
                        </td>
                        <td className="!whitespace-normal">
                          <div className="flex items-center gap-1 flex-wrap max-w-[200px]">
                            {!route.enabled && <Badge tone="err">OFF</Badge>}
                            {route.sticky_session && (
                              <Badge tone="neu">sticky {route.sticky_ttl_secs}s</Badge>
                            )}
                            {route.hedge_delay_ms ? (
                              <Badge tone="neu">hedge {route.hedge_delay_ms}ms</Badge>
                            ) : null}
                            {route.compress_tool_output && <Badge tone="ok">compress</Badge>}
                            {route.exact_cache_ttl_secs ? (
                              <Badge tone="ok">cache {route.exact_cache_ttl_secs}s</Badge>
                            ) : null}
                            {route.vision_adapter.enabled && (
                              <Badge tone="warn">vision:{route.vision_adapter.mode}</Badge>
                            )}
                          </div>
                        </td>
                        <td className="text-right mono">{route.tries}</td>
                        <td className="text-right whitespace-nowrap">
                          <div className="inline-flex items-center gap-1.5">
                            <CopyButton text={route.name} label="ID" onCopied={notify} />
                            <Button size="sm" onClick={() => openEditRoute(route)}>
                              Edit
                            </Button>
                            <Button
                              size="sm"
                              variant="danger"
                              disabled={busy}
                              onClick={() => void handleDeleteRoute(route.name)}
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

          <RouteSimulatorCard
            routes={routes}
            clientKeys={clientKeys}
            busy={busy}
            setBusy={setBusy}
            notify={notify}
          />
        </>
      )}

      {subTab === 'prices' && (
        <PricesSection
          prices={prices}
          providers={providers}
          busy={busy}
          setBusy={setBusy}
          onRefresh={onRefresh}
          notify={notify}
        />
      )}

      {subTab === 'flags' && (
        <ModelFlagsSection
          flags={flags}
          providers={providers}
          busy={busy}
          setBusy={setBusy}
          onRefresh={onRefresh}
          notify={notify}
        />
      )}

      <RouteEditorModal
        open={routeModalOpen}
        busy={busy}
        providers={providers}
        routeForm={routeForm}
        setRouteForm={setRouteForm}
        onOpenProviders={
          onOpenProviders
            ? () => {
                setRouteModalOpen(false);
                onOpenProviders();
              }
            : undefined
        }
        onClose={() => setRouteModalOpen(false)}
        onSave={() => void handleSaveRoute()}
      />
    </div>
  );
}
