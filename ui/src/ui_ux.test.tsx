import { useState } from 'react';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import axe from 'axe-core';
import { afterEach, describe, expect, it, vi } from 'vitest';
import App, { TAB_SWITCH_SKELETON_MS } from './App';
import { api, setCsrfToken, setUnauthorizedHandler, type ProviderConfig, type RequestLogEntry, type UsageSummary } from './api';
import { BrandLoader, PageSkeleton } from './components/BrandLoader';
import { BrandMark } from './components/BrandMark';
import { OverviewPage } from './pages/OverviewPage';
import { ProvidersPage } from './pages/ProvidersPage';
import { Sidebar } from './components/Sidebar';
import { Modal, Select } from './components/ui';

function SidebarHarness() {
  const [moreOpen, setMoreOpen] = useState(false);
  return (
    <Sidebar
      activeTab="overview"
      onSelect={vi.fn()}
      collapsed={false}
      onToggleCollapsed={vi.fn()}
      onOpenCommandPalette={vi.fn()}
      onManualRefresh={vi.fn()}
      onLogout={vi.fn()}
      refreshing={false}
      lastUpdated={new Date()}
      pollBackoffSecs={null}
      mobileMoreOpen={moreOpen}
      setMobileMoreOpen={setMoreOpen}
      counts={{ providers: 2, degradedProviders: 0, routes: 3, keys: 4 }}
      gatewayStats={{
        reqPerSecLabel: '0.12 req/s',
        okProviders: 2,
        degradedProviders: 0,
        monthlySpentUsd: 1.5,
        monthlyBudgetUsd: 50,
      }}
    />
  );
}

const sampleProvider: ProviderConfig = {
  id: 'openai',
  name: 'OpenAI',
  preset: 'openai',
  format: 'openai_chat',
  base_url: 'https://api.openai.com/v1',
  models: ['gpt-4o'],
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

const sampleSummary: UsageSummary = {
  total_requests: 120,
  ok_requests: 115,
  fallback_requests: 3,
  error_requests: 2,
  hedge_lost_requests: 0,
  total_input_tokens: 45_000,
  total_output_tokens: 18_000,
  total_cached_tokens: 12_500,
  total_reasoning_tokens: 0,
  total_cost_usd: 0.42,
  hedge_estimated_cost_usd: 0,
  avg_latency_ms: 284,
  vision_adapter_requests: 0,
  dropped_logs: 0,
};

describe('UI/UX polish and interactive flows', () => {
  it('shows Providers and Usage in mobile dock and puts Logs & Audit inside categorized More sheet', async () => {
    const user = userEvent.setup();
    const { container } = render(<SidebarHarness />);

    const mobileNav = screen.getByRole('navigation', { name: 'Primary mobile navigation' });
    expect(mobileNav).toHaveTextContent('Home');
    expect(mobileNav).toHaveTextContent('Routes');
    expect(mobileNav).toHaveTextContent('Providers');
    expect(mobileNav).toHaveTextContent('Usage');
    expect(mobileNav).toHaveTextContent('More');
    expect(mobileNav).not.toHaveTextContent('Logs');

    const moreLink = Array.from(mobileNav.querySelectorAll('a')).find((a) =>
      a.textContent?.includes('More'),
    );
    expect(moreLink).toBeTruthy();
    await user.click(moreLink!);

    const sheet = await screen.findByRole('dialog', { name: 'More menu' });
    expect(sheet).toHaveTextContent('More');
    expect(sheet).toHaveTextContent('Access & Logs');
    expect(sheet).toHaveTextContent('System & Tools');
    expect(sheet).toHaveTextContent('Endpoint Keys');
    expect(sheet).toHaveTextContent('Logs & Audit');

    const axeRes = await axe.run(container, { rules: { 'color-contrast': { enabled: false } } });
    const serious = axeRes.violations.filter(
      (v) => v.impact === 'serious' || v.impact === 'critical',
    );
    expect(serious).toHaveLength(0);
  });

  it('splits Overview quick stats into Input, Cache, Output, and Avg ms and only animates routing on active traffic', () => {
    const staleLog: RequestLogEntry = {
      id: 'req-stale',
      timestamp: new Date(Date.now() - 10 * 60_000).toISOString(),
      key_name: 'dev',
      client_format: 'openai_chat',
      endpoint: '/v1/chat/completions',
      route: 'main',
      provider_id: 'openai',
      model: 'gpt-4o',
      status_code: 200,
      outcome: 'ok',
      attempts: 1,
      latency_ms: 200,
      ttfb_ms: 80,
      input_tokens: 100,
      output_tokens: 50,
      estimated_cost_usd: 0.001,
      vision_adapter_used: false,
    };

    const { container, rerender } = render(
      <OverviewPage
        summary={sampleSummary}
        providers={[sampleProvider]}
        statuses={[]}
        clientKeys={[]}
        recentLogs={[staleLog]}
        loadingLogs={false}
        onSelectLog={vi.fn()}
        onNavigate={vi.fn()}
      />,
    );

    // Quick stats strip shows Input, Cache, Output, Avg ms separately
    const stats = screen.getByLabelText('Token and latency summary');
    expect(stats).toHaveTextContent('Input');
    expect(stats).toHaveTextContent('Cache');
    expect(stats).toHaveTextContent('Output');
    expect(stats).toHaveTextContent('Avg ms');

    // Idle state: no animated traffic pulses, lane is idle (gray)
    expect(container.querySelector('[data-traffic-pulse="true"]')).toBeNull();
    expect(container.querySelector('[data-lane-id="openai"]')).toHaveAttribute(
      'data-lane-state',
      'idle',
    );

    // Active traffic hitting ONLY openai while anthropic remains idle
    const anthropicProvider: ProviderConfig = {
      ...sampleProvider,
      id: 'anthropic',
      name: 'Anthropic',
      preset: 'anthropic',
      format: 'anthropic',
      base_url: 'https://api.anthropic.com',
      models: ['claude-sonnet-4-0'],
    };
    const activeLog: RequestLogEntry = {
      ...staleLog,
      id: 'req-live',
      provider_id: 'openai',
      timestamp: new Date().toISOString(),
    };
    rerender(
      <OverviewPage
        summary={sampleSummary}
        providers={[sampleProvider, anthropicProvider]}
        statuses={[]}
        clientKeys={[]}
        recentLogs={[activeLog]}
        loadingLogs={false}
        onSelectLog={vi.fn()}
        onNavigate={vi.fn()}
      />,
    );
    expect(container.querySelector('[data-traffic-pulse="true"]')).not.toBeNull();
    const openaiLane = container.querySelector('[data-lane-id="openai"]')!;
    const anthropicLane = container.querySelector('[data-lane-id="anthropic"]')!;
    expect(openaiLane).toHaveAttribute('data-lane-state', 'active');
    expect(openaiLane.querySelector('[data-traffic-pulse="true"]')).not.toBeNull();
    expect(anthropicLane).toHaveAttribute('data-lane-state', 'idle');
    expect(anthropicLane.querySelector('[data-traffic-pulse="true"]')).toBeNull();

    // Mobile vertical Flow tree reflects the exact same directional state and toggles to List
    const mobileBranches = container.querySelectorAll('[data-mobile-lane-state]');
    expect(mobileBranches).toHaveLength(2);
    expect(mobileBranches[0]).toHaveAttribute('data-mobile-lane-state', 'active');
    expect(mobileBranches[1]).toHaveAttribute('data-mobile-lane-state', 'idle');

    // Fallback outcome lights up branch as fallback
    const fallbackLog: RequestLogEntry = {
      ...activeLog,
      id: 'req-fbk',
      provider_id: 'anthropic',
      outcome: 'fallback_ok',
    };
    rerender(
      <OverviewPage
        summary={sampleSummary}
        providers={[sampleProvider, anthropicProvider]}
        statuses={[]}
        clientKeys={[]}
        recentLogs={[activeLog, fallbackLog]}
        loadingLogs={false}
        onSelectLog={vi.fn()}
        onNavigate={vi.fn()}
      />,
    );
    expect(container.querySelector('[data-lane-id="anthropic"]')).toHaveAttribute(
      'data-lane-state',
      'fallback',
    );
    expect(container.querySelectorAll('[data-mobile-lane-state="fallback"]')).toHaveLength(1);
  });

  it('toggles mobile routing topology between Flow tree and List view', async () => {
    const user = userEvent.setup();
    render(
      <OverviewPage
        summary={sampleSummary}
        providers={[sampleProvider]}
        statuses={[]}
        clientKeys={[]}
        recentLogs={[]}
        loadingLogs={false}
        onSelectLog={vi.fn()}
        onNavigate={vi.fn()}
      />,
    );
    expect(screen.getByLabelText('Mobile routing flow')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'List' }));
    expect(screen.queryByLabelText('Mobile routing flow')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Flow' }));
    expect(screen.getByLabelText('Mobile routing flow')).toBeInTheDocument();
  });

  it('custom Select supports keyboard selection and Escape closes dropdown without closing parent Modal', async () => {
    const user = userEvent.setup();
    function SelectInModal() {
      const [open, setOpen] = useState(true);
      const [val, setVal] = useState('ordered');
      return (
        <Modal open={open} title="Select Modal" onClose={() => setOpen(false)}>
          <Select
            ariaLabel="Strategi"
            value={val}
            onChange={setVal}
            options={[
              { value: 'ordered', label: 'ordered' },
              { value: 'cheapest', label: 'cheapest' },
              { value: 'fastest', label: 'fastest' },
            ]}
          />
          <span data-testid="selected-val">{val}</span>
        </Modal>
      );
    }

    const { container } = render(<SelectInModal />);
    const combo = screen.getByRole('combobox', { name: 'Strategi' });
    await user.click(combo);
    expect(screen.getByRole('listbox')).toBeInTheDocument();

    // Pressing Escape closes the Select listbox without closing the parent Modal
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('listbox')).not.toBeInTheDocument();
    expect(screen.getByRole('dialog', { name: 'Select Modal' })).toBeInTheDocument();

    // Open with ArrowDown and pick cheapest with Enter
    await user.keyboard('{ArrowDown}{ArrowDown}{Enter}');
    expect(screen.getByTestId('selected-val')).toHaveTextContent('cheapest');

    const axeRes = await axe.run(container, { rules: { 'color-contrast': { enabled: false } } });
    const serious = axeRes.violations.filter(
      (v) => v.impact === 'serious' || v.impact === 'critical',
    );
    expect(serious).toHaveLength(0);
  });

  it('simplifies Add/Edit Provider with 2 API types, empty default models, and Fetch /models', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'providerKeys').mockResolvedValue([]);
    const fetchModelsSpy = vi.spyOn(api, 'fetchProviderModels').mockResolvedValue({
      provider_id: 'openai',
      models: ['gpt-4o', 'o3-mini'],
      persisted: false,
    });

    render(
      <ProvidersPage
        providers={[sampleProvider]}
        statuses={[]}
        onRefresh={vi.fn().mockResolvedValue(undefined)}
        notify={vi.fn()}
      />,
    );

    // 1. Add Provider: 2 main API types, empty default models even after quick-fill, Fetch /models disabled
    await user.click(screen.getByRole('button', { name: /Add Provider/i }));
    const addDialog = await screen.findByRole('dialog', { name: 'Add Provider' });
    expect(addDialog).toHaveTextContent('OpenAI-compatible');
    expect(addDialog).toHaveTextContent('Anthropic-compatible');

    const modelsInput = screen.getByLabelText(/Models \(optional/i) as HTMLInputElement;
    expect(modelsInput.value).toBe('');

    // Quick-fill populates Base URL but leaves Models empty
    await user.click(screen.getByRole('button', { name: 'Groq' }));
    expect((screen.getByLabelText('Base URL') as HTMLInputElement).value).toBe(
      'https://api.groq.com/openai',
    );
    expect(modelsInput.value).toBe('');

    const fetchBtnNew = screen.getByRole('button', { name: /Fetch \/models/i });
    expect(fetchBtnNew).toBeDisabled();
    expect(addDialog).toHaveTextContent(/Save provider first to fetch \/models/i);

    await user.click(screen.getByRole('button', { name: 'Cancel' }));

    // 2. Edit Provider: Fetch /models enabled and fills the Models input via persist=false
    await user.click(screen.getByRole('button', { name: 'Edit' }));
    await screen.findByRole('dialog', { name: 'Edit Provider: openai' });
    const fetchBtnEdit = screen.getByRole('button', { name: /Fetch \/models/i });
    expect(fetchBtnEdit).toBeEnabled();
    await user.click(fetchBtnEdit);

    await waitFor(() => {
      expect(fetchModelsSpy).toHaveBeenCalledWith('openai', false);
      expect((screen.getByLabelText(/Models \(optional/i) as HTMLInputElement).value).toBe(
        'gpt-4o, o3-mini',
      );
    });
  });

  it('highlights the active provider card, provides inline Key Pool switcher tabs, and swaps cleanly', async () => {
    const user = userEvent.setup();
    const anthropicProvider: ProviderConfig = {
      ...sampleProvider,
      id: 'anthropic',
      name: 'Anthropic',
      preset: 'anthropic',
      format: 'anthropic',
      base_url: 'https://api.anthropic.com',
    };
    const keysSpy = vi.spyOn(api, 'providerKeys').mockResolvedValue([]);

    const { container } = render(
      <ProvidersPage
        providers={[sampleProvider, anthropicProvider]}
        statuses={[]}
        onRefresh={vi.fn().mockResolvedValue(undefined)}
        notify={vi.fn()}
      />,
    );

    const openaiCard = container.querySelector('[data-provider-card="openai"]')!;
    const anthropicCard = container.querySelector('[data-provider-card="anthropic"]')!;
    expect(openaiCard).toHaveAttribute('data-selected', 'true');
    expect(openaiCard).toHaveTextContent('ACTIVE POOL');
    expect(anthropicCard).toHaveAttribute('data-selected', 'false');
    expect(container.querySelector('[data-active-pool="openai"]')).not.toBeNull();

    // Switch via inline tab pill inside Key Pool card
    const switchTab = screen.getByRole('tab', { name: 'Anthropic' });
    await user.click(switchTab);

    await waitFor(() => {
      expect(container.querySelector('[data-active-pool="anthropic"]')).not.toBeNull();
      expect(keysSpy).toHaveBeenCalledWith('anthropic');
    });
    expect(container.querySelector('[data-provider-card="anthropic"]')).toHaveAttribute(
      'data-selected',
      'true',
    );
    expect(container.querySelector('[data-provider-card="anthropic"]')).toHaveTextContent(
      'ACTIVE POOL',
    );
    expect(container.querySelector('[data-provider-card="openai"]')).toHaveAttribute(
      'data-selected',
      'false',
    );
  });

  it('renders Signal Flow BrandMark when animated, keeps static BrandMark overhead-free, and omits pulsing box border in BrandLoader', () => {
    const { container: staticWrap } = render(<BrandMark size={18} />);
    expect(staticWrap.querySelector('[data-brand-animated="true"]')).toBeNull();
    expect(staticWrap.querySelector('.rr-sig-comet-w')).toBeNull();

    const { container } = render(
      <div>
        <BrandLoader label="Loading rrouter..." />
        <PageSkeleton label="Loading Overview..." />
      </div>,
    );

    // Signal Flow SVG classes present on animated BrandMark inside BrandLoader & PageSkeleton
    const animatedSvgs = container.querySelectorAll('svg[data-brand-animated="true"]');
    expect(animatedSvgs.length).toBe(2);
    expect(container.querySelector('.rr-sig-comet-w')).not.toBeNull();
    expect(container.querySelector('.rr-sig-comet-a')).not.toBeNull();
    expect(container.querySelector('.rr-sig-dot')).not.toBeNull();
    expect(container.querySelector('.rr-sig-dash')).not.toBeNull();
    expect(container.querySelector('.rr-sig-amber')).not.toBeNull();

    // No pulsing box border overlay inside BrandLoader
    const loaderEl = container.querySelector('[data-brand-loader="true"]')!;
    expect(loaderEl.querySelector('.border-\\[var\\(--accent\\)\\]\\/40')).toBeNull();
    expect(loaderEl.querySelectorAll('span[aria-hidden="true"]')).toHaveLength(0);

    // GPU shimmer bars present in PageSkeleton
    const skelEl = container.querySelector('[data-page-skeleton="true"]')!;
    expect(skelEl.querySelectorAll('.gk-skel-bar').length).toBeGreaterThanOrEqual(4);
    expect(screen.getByText('Loading rrouter...')).toBeInTheDocument();
    expect(screen.getByText('Loading Overview...')).toBeInTheDocument();
  });

  it('shows PageSkeleton briefly on tab switch and reveals destination tab after timer completes', async () => {
    vi.useFakeTimers();
    try {
      const jsonRes = (body: unknown) =>
        new Response(JSON.stringify(body), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });

      vi.spyOn(globalThis, 'fetch').mockImplementation(async (input) => {
        const url = String(input);
        if (url.includes('/admin/api/me')) {
          return jsonRes({
            authenticated: true,
            username: 'admin',
            csrf_token: 'tok-tab',
            encryption_enabled: true,
          });
        }
        if (url.includes('/admin/api/summary')) {
          return jsonRes({
            total_requests: 0,
            ok_requests: 0,
            fallback_requests: 0,
            error_requests: 0,
            hedge_lost_requests: 0,
            total_input_tokens: 0,
            total_output_tokens: 0,
            total_cached_tokens: 0,
            total_reasoning_tokens: 0,
            total_cost_usd: 0,
            hedge_estimated_cost_usd: 0,
            avg_latency_ms: 0,
            vision_adapter_requests: 0,
            dropped_logs: 0,
          });
        }
        return jsonRes([]);
      });

      const { container } = render(<App />);

      // Flush initial boot & refreshAll microtasks
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });

      expect(screen.getByRole('heading', { name: 'Gateway Overview' })).toBeInTheDocument();
      expect(container.querySelector('[data-page-skeleton="true"]')).toBeNull();

      // Switch to Routes tab -> immediately shows PageSkeleton with Loading Routes...
      const routesBtn = screen.getByRole('button', { name: /^Routes/i });
      fireEvent.click(routesBtn);

      expect(container.querySelector('[data-page-skeleton="true"]')).not.toBeNull();
      expect(screen.getByText('Loading Routes...')).toBeInTheDocument();
      expect(screen.queryByRole('button', { name: /Create Route/i })).not.toBeInTheDocument();

      // Rapidly switch to Endpoint Keys before first timer finishes (race-safe)
      await act(async () => {
        await vi.advanceTimersByTimeAsync(100);
      });
      const keysBtn = screen.getByRole('button', { name: /^Endpoint Keys/i });
      fireEvent.click(keysBtn);
      expect(screen.getByText('Loading Endpoint Keys...')).toBeInTheDocument();

      // After old timer would have fired (150ms more = 250ms total), new tab still holds skeleton until its own 240ms completes
      await act(async () => {
        await vi.advanceTimersByTimeAsync(150);
      });
      expect(container.querySelector('[data-page-skeleton="true"]')).not.toBeNull();

      // Finish remaining time for second tab switch -> reveals Endpoint Keys content
      await act(async () => {
        await vi.advanceTimersByTimeAsync(TAB_SWITCH_SKELETON_MS);
      });
      expect(container.querySelector('[data-page-skeleton="true"]')).toBeNull();
      expect(screen.getByRole('button', { name: /Create Key/i })).toBeInTheDocument();
    } finally {
      vi.useRealTimers();
      setUnauthorizedHandler(null);
      setCsrfToken('');
      vi.restoreAllMocks();
    }
  });
});

afterEach(() => {
  vi.restoreAllMocks();
});
