import { useId, useState } from 'react';
import { Play } from 'lucide-react';
import {
  api,
  type ClientKeyRecord,
  type RouteSimulationResult,
  type RouteWithWarnings,
} from '../../api';
import { Badge, Button, CardHeader, GlassCard, Select } from '../../components/ui';
import { fmtUsd } from '../../utils/format';

export function RouteSimulatorCard({
  routes,
  clientKeys,
  busy,
  setBusy,
  notify,
}: {
  routes: RouteWithWarnings[];
  clientKeys: ClientKeyRecord[];
  busy: boolean;
  setBusy: (b: boolean) => void;
  notify: (msg: string) => void;
}) {
  const uid = useId();
  const [simModel, setSimModel] = useState('');
  const [simKeyId, setSimKeyId] = useState('');
  const [simImages, setSimImages] = useState(false);
  const [simSession, setSimSession] = useState('');
  const [simResult, setSimResult] = useState<RouteSimulationResult | null>(null);

  const handleSimulate = async () => {
    const targetModel = simModel.trim() || routes[0]?.route.name || '';
    if (!targetModel) {
      notify('Enter a route name or provider/model');
      return;
    }
    setBusy(true);
    try {
      const res = await api.simulateRoute({
        model: targetModel,
        key_id: simKeyId || undefined,
        has_images: simImages,
        session_id: simSession.trim() || undefined,
      });
      setSimResult(res);
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Route simulation failed');
    } finally {
      setBusy(false);
    }
  };

  return (
    <GlassCard>
      <CardHeader
        title="Route Simulator"
        subtitle="Preview candidate ranking by tier, price, EWMA TTFB, key availability, and vision adapter"
        action={
          <Button size="sm" variant="primary" disabled={busy} onClick={() => void handleSimulate()}>
            <Play className="w-3.5 h-3.5" aria-hidden="true" />
            Simulate
          </Button>
        }
      />

      <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-12 gap-3 items-end">
        <div className="lg:col-span-4">
          <label
            htmlFor={`${uid}-model`}
            className="block text-xs text-[var(--ink-secondary)] mb-1"
          >
            Model / Route
          </label>
          <input
            id={`${uid}-model`}
            list="route-sim-list"
            className="gk-input mono"
            placeholder={routes[0]?.route.name || 'main'}
            value={simModel}
            onChange={(e) => setSimModel(e.target.value)}
          />
          <datalist id="route-sim-list">
            {routes.map((r) => (
              <option key={r.route.name} value={r.route.name} />
            ))}
          </datalist>
        </div>
        <div className="lg:col-span-3">
          <label htmlFor={`${uid}-key`} className="block text-xs text-[var(--ink-secondary)] mb-1">
            Client Key (optional)
          </label>
          <Select
            id={`${uid}-key`}
            ariaLabel="Client Key (optional)"
            value={simKeyId}
            onChange={setSimKeyId}
            options={[
              { value: '', label: '(No key restriction)' },
              ...clientKeys.map((k) => ({ value: k.id, label: k.profile.name })),
            ]}
          />
        </div>
        <div className="lg:col-span-3">
          <label
            htmlFor={`${uid}-session`}
            className="block text-xs text-[var(--ink-secondary)] mb-1"
          >
            Session ID (sticky)
          </label>
          <input
            id={`${uid}-session`}
            className="gk-input mono"
            placeholder="sess-123"
            value={simSession}
            onChange={(e) => setSimSession(e.target.value)}
          />
        </div>
        <div className="lg:col-span-2 flex items-center min-h-[38px]">
          <label className="inline-flex items-center gap-2 text-xs text-[var(--ink)] whitespace-nowrap">
            <input
              type="checkbox"
              checked={simImages}
              onChange={(e) => setSimImages(e.target.checked)}
            />
            Has images
          </label>
        </div>
      </div>

      {simResult && (
        <div className="mt-4 pt-3 border-t border-[var(--line)]">
          <div className="flex items-center gap-2 flex-wrap text-xs text-[var(--ink-secondary)] mb-2.5">
            <span>
              Match: <strong className="mono text-[var(--ink)]">{simResult.matched_route}</strong> (
              {simResult.match_kind})
            </span>
            <Badge tone="neu">pick: {simResult.pick_strategy}</Badge>
            <Badge tone="neu">tries: {simResult.tries}</Badge>
            {simResult.sticky_applied && <Badge tone="ok">sticky active</Badge>}
          </div>
          <div className="gk-table-wrap">
            <table className="gk-table">
              <thead>
                <tr>
                  <th>Rank</th>
                  <th>Target</th>
                  <th>Tier</th>
                  <th>Status</th>
                  <th className="text-right">Active Keys</th>
                  <th className="text-right">Est $/1M</th>
                  <th className="text-right">EWMA TTFB</th>
                </tr>
              </thead>
              <tbody>
                {simResult.candidates.map((c) => (
                  <tr key={`${c.rank}-${c.provider_id}-${c.model}`}>
                    <td className="mono">#{c.rank}</td>
                    <td className="mono text-[var(--ink)]">
                      {c.provider_id}/{c.model}
                      {c.vision_adapter_would_run && (
                        <span className="ml-2">
                          <Badge tone="warn">+vision adapter</Badge>
                        </span>
                      )}
                    </td>
                    <td className="mono">T{c.tier}</td>
                    <td>
                      {c.in_cooldown ? (
                        <Badge tone="warn">COOLDOWN</Badge>
                      ) : c.healthy ? (
                        <Badge tone="ok">HEALTHY</Badge>
                      ) : (
                        <Badge tone="err">UNHEALTHY</Badge>
                      )}
                    </td>
                    <td className="text-right mono">{c.active_keys_available}</td>
                    <td className="text-right mono">
                      {c.estimated_price_per_1m_usd != null
                        ? fmtUsd(c.estimated_price_per_1m_usd)
                        : '-'}
                    </td>
                    <td className="text-right mono">
                      {c.ewma_ttfb_ms != null ? `${c.ewma_ttfb_ms.toFixed(1)} ms` : '-'}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}
    </GlassCard>
  );
}
