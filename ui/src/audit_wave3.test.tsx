import { useState } from 'react';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  ApiError,
  api,
  setUnauthorizedHandler,
  type ClientKeyRecord,
  type ProviderConfig,
  type RequestLogEntry,
  type RouteWithWarnings,
} from './api';
import { TraceDrawer } from './components/TraceDrawer';
import { Modal } from './components/ui';
import { EndpointKeysPage } from './pages/EndpointKeysPage';
import { OverviewPage } from './pages/OverviewPage';
import { RoutesPage } from './pages/RoutesPage';
import { SettingsPage } from './pages/SettingsPage';

function StackedModalsHarness() {
  const [outerOpen, setOuterOpen] = useState(true);
  const [innerOpen, setInnerOpen] = useState(true);
  return (
    <div>
      <Modal open={outerOpen} title="Outer Modal" onClose={() => setOuterOpen(false)}>
        <p>Outer body</p>
        <Modal open={innerOpen} title="Inner Modal" onClose={() => setInnerOpen(false)}>
          <p>Inner body</p>
        </Modal>
      </Modal>
    </div>
  );
}

const sampleProvider: ProviderConfig = {
  id: 'openai',
  name: 'OpenAI',
  preset: 'openai',
  format: 'openai_chat',
  base_url: 'https://api.openai.com/v1',
  models: ['gpt-4o', 'gpt-4o-mini'],
  extra_headers: {},
  rotation: 'round_robin',
  timeouts: {
    connect_timeout_secs: 10,
    first_chunk_timeout_secs: 30,
    idle_chunk_timeout_secs: 30,
    keepalive_interval_secs: 15,
  },
  enabled: true,
  free_tier_data_policy: false,
};

const sampleRouteWithMultiVision: RouteWithWarnings = {
  route: {
    name: 'vision-route',
    description: 'route with 2 vision targets',
    targets: [{ provider_id: 'openai', model: 'gpt-4o-mini', tier: 1, weight: 1 }],
    pick: 'ordered',
    tries: 2,
    retry_count: 1,
    retry_backoff_ms: 200,
    hedge_delay_ms: null,
    vision_adapter: {
      enabled: true,
      mode: 'describe',
      vision_targets: [
        { provider_id: 'openai', model: 'gpt-4o', tier: 1, weight: 2 },
        { provider_id: 'gemini', model: 'gemini-2.5-flash', tier: 2, weight: 3 },
      ],
      custom_prompt: null,
      cache_ttl_secs: 3600,
    },
    sticky_session: false,
    sticky_ttl_secs: 300,
    compress_tool_output: null,
    exact_cache_ttl_secs: null,
    enabled: true,
  },
  vision_warnings: [],
};

const sampleExpiringKey: ClientKeyRecord = {
  id: 'ck-1',
  key_prefix: 'rr_live_abcd',
  active: true,
  created_at: '2026-01-01T00:00:00Z',
  profile: {
    key_id: 'ck-1',
    name: 'expiring-key',
    allowed_routes: ['vision-route'],
    default_route: null,
    rpm_limit: 60,
    tpm_limit: 0,
    max_concurrency: 0,
    daily_budget_usd: null,
    monthly_budget_usd: null,
    daily_token_limit: null,
    monthly_token_limit: null,
    expires_at: '2030-01-01T00:00:00Z',
    allowed_tools: [],
  },
};

afterEach(() => {
  setUnauthorizedHandler(null);
  vi.restoreAllMocks();
});

describe('Wave 3 UI fixes: Claude #3, Carbon F-16 & F-17', () => {
  it('Claude #3: renders OverviewPage empty state outside <table> so 390px mobile does not break', () => {
    render(
      <OverviewPage
        summary={null}
        providers={[]}
        statuses={[]}
        clientKeys={[]}
        recentLogs={[]}
        loadingLogs={false}
        onSelectLog={vi.fn()}
        onNavigate={vi.fn()}
      />,
    );

    const cta = screen.getByRole('button', { name: /Copy CLI snippet/i });
    expect(cta.closest('table')).toBeNull();
  });

  it('F-16: Escape on stacked modals only closes the topmost modal first', async () => {
    const user = userEvent.setup();
    render(<StackedModalsHarness />);

    expect(screen.getByRole('dialog', { name: 'Outer Modal' })).toBeInTheDocument();
    expect(screen.getByRole('dialog', { name: 'Inner Modal' })).toBeInTheDocument();

    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByRole('dialog', { name: 'Inner Modal' })).not.toBeInTheDocument();
    });
    expect(screen.getByRole('dialog', { name: 'Outer Modal' })).toBeInTheDocument();

    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByRole('dialog', { name: 'Outer Modal' })).not.toBeInTheDocument();
    });
  });

  it('F-16: downloadBackup and exportLogsCsv use fetch() and surface 401/5xx errors instead of silent downloads', async () => {
    const onUnauthorized = vi.fn();
    setUnauthorizedHandler(onUnauthorized);

    vi.spyOn(globalThis, 'fetch').mockResolvedValueOnce(
      new Response(JSON.stringify({ error: { message: 'session expired' } }), {
        status: 401,
        headers: { 'content-type': 'application/json' },
      }),
    );
    await expect(api.downloadBackup()).rejects.toThrow(ApiError);
    expect(onUnauthorized).toHaveBeenCalledTimes(1);

    vi.spyOn(globalThis, 'fetch').mockResolvedValueOnce(
      new Response(JSON.stringify({ error: { message: 'disk full' } }), {
        status: 500,
        headers: { 'content-type': 'application/json', 'x-request-id': 'req-csv-500' },
      }),
    );
    await expect(api.exportLogsCsv({ since_hours: 24 })).rejects.toThrow('req-csv-500');
  });

  it('F-16: editing a route preserves all vision_targets including tier and weight', async () => {
    const user = userEvent.setup();
    const saveSpy = vi.spyOn(api, 'saveRoute').mockResolvedValue(sampleRouteWithMultiVision);

    render(
      <RoutesPage
        routes={[sampleRouteWithMultiVision]}
        providers={[sampleProvider]}
        clientKeys={[]}
        prices={[]}
        flags={[]}
        onRefresh={vi.fn().mockResolvedValue(undefined)}
        notify={vi.fn()}
      />,
    );

    await user.click(screen.getByRole('button', { name: 'Edit' }));
    await screen.findByRole('dialog', { name: 'Configure Route' });
    await user.click(screen.getByRole('button', { name: 'Save Route' }));

    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledTimes(1);
    });
    const saved = saveSpy.mock.calls[0][0];
    expect(saved.vision_adapter.vision_targets).toEqual([
      { provider_id: 'openai', model: 'gpt-4o', tier: 1, weight: 2 },
      { provider_id: 'gemini', model: 'gemini-2.5-flash', tier: 2, weight: 3 },
    ]);
  });

  it('F-16: SettingsPage allows explicitly clearing a configured telegram_bot_token', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'getAlerts').mockResolvedValue({
      webhook_url: null,
      telegram_bot_token_configured: true,
      telegram_chat_id: '-100123',
      on_key_disabled: true,
      on_budget_warning: true,
      on_provider_unhealthy: true,
    });
    const putSpy = vi.spyOn(api, 'putAlerts').mockResolvedValue({
      webhook_url: null,
      telegram_bot_token_configured: false,
      telegram_chat_id: '-100123',
      on_key_disabled: true,
      on_budget_warning: true,
      on_provider_unhealthy: true,
    });

    render(
      <SettingsPage
        username="admin"
        encryptionEnabled={true}
        snapshotVersion={1}
        activeKeyCount={1}
        onRefresh={vi.fn().mockResolvedValue(undefined)}
        onLogout={vi.fn()}
        notify={vi.fn()}
      />,
    );

    const clearBtn = await screen.findByRole('button', { name: /Remove Token/i });
    await user.click(clearBtn);

    await waitFor(() => {
      expect(putSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          telegram_bot_token: '',
        }),
      );
    });
  });

  it('F-16: EndpointKeysPage allows explicitly clearing expires_at when editing a key', async () => {
    const user = userEvent.setup();
    const updateSpy = vi
      .spyOn(api, 'updateKeyProfile')
      .mockResolvedValue({ ...sampleExpiringKey.profile, expires_at: null });

    render(
      <EndpointKeysPage
        keys={[sampleExpiringKey]}
        budgets={[]}
        routes={[]}
        onRefresh={vi.fn().mockResolvedValue(undefined)}
        notify={vi.fn()}
      />,
    );

    await user.click(screen.getByRole('button', { name: 'Edit' }));
    await screen.findByRole('dialog', { name: 'Edit Client Key Profile' });
    const clearCheckbox = screen.getByLabelText(/Remove expiration/i);
    await user.click(clearCheckbox);
    await user.click(screen.getByRole('button', { name: 'Save Changes' }));

    await waitFor(() => {
      expect(updateSpy).toHaveBeenCalledWith(
        'ck-1',
        expect.objectContaining({
          expires_at: null,
        }),
      );
    });
  });

  it('F-17: TraceDrawer generates format-specific cURL repro for Anthropic and Gemini', () => {
    const anthropicEntry: RequestLogEntry = {
      id: 'req-anth',
      timestamp: '2026-01-01T12:00:00Z',
      key_name: 'claude-cli',
      client_format: 'anthropic',
      endpoint: '/v1/messages',
      route: 'coding',
      provider_id: 'anthropic',
      model: 'claude-sonnet-4-5',
      status_code: 200,
      outcome: 'ok',
      attempts: 1,
      latency_ms: 210,
      ttfb_ms: 90,
      input_tokens: 100,
      output_tokens: 50,
      estimated_cost_usd: 0.001,
      vision_adapter_used: false,
    };

    const { rerender } = render(
      <TraceDrawer entry={anthropicEntry} onClose={vi.fn()} notify={vi.fn()} />,
    );
    expect(screen.getByText(/x-api-key: <YOUR_RROUTER_KEY>/i)).toBeInTheDocument();
    expect(screen.getByText(/anthropic-version:/i)).toBeInTheDocument();

    const geminiEntry: RequestLogEntry = {
      ...anthropicEntry,
      id: 'req-gem',
      client_format: 'gemini',
      endpoint: '/v1beta/models/coding:generateContent',
      provider_id: 'gemini',
      model: 'gemini-2.5-pro',
    };
    rerender(<TraceDrawer entry={geminiEntry} onClose={vi.fn()} notify={vi.fn()} />);
    expect(screen.getByText(/x-goog-api-key: <YOUR_RROUTER_KEY>/i)).toBeInTheDocument();
    expect(screen.getByText(/"contents":/i)).toBeInTheDocument();
  });

  it('F-17: deletePrice and deleteFlags use query parameters for models containing slashes', async () => {
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(
      async () =>
        new Response(JSON.stringify({ deleted: true }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        }),
    );

    await api.deletePrice('openrouter', 'openai/gpt-4o');
    await api.deleteFlags('openrouter', 'openai/gpt-4o');

    expect(fetchSpy).toHaveBeenNthCalledWith(
      1,
      '/admin/api/prices?provider_id=openrouter&model=openai%2Fgpt-4o',
      expect.objectContaining({ method: 'DELETE' }),
    );
    expect(fetchSpy).toHaveBeenNthCalledWith(
      2,
      '/admin/api/model-flags?provider_id=openrouter&model=openai%2Fgpt-4o',
      expect.objectContaining({ method: 'DELETE' }),
    );
  });
});
