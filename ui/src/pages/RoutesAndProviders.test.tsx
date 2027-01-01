import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import axe from 'axe-core';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ProviderConfig, RouteWithWarnings } from '../api';
import { ProvidersPage } from './ProvidersPage';
import { RoutesPage } from './RoutesPage';

const sampleProvider: ProviderConfig = {
  id: 'openai',
  name: 'OpenAI',
  preset: 'openai',
  format: 'openai_chat',
  base_url: 'https://api.openai.com',
  rotation: 'round_robin',
  extra_headers: {},
  timeouts: {
    connect_timeout_secs: 15,
    first_chunk_timeout_secs: 200,
    idle_chunk_timeout_secs: 360,
    keepalive_interval_secs: 25,
  },
  enabled: true,
  free_tier_data_policy: false,
  models: ['gpt-4o'],
};

const sampleRoute: RouteWithWarnings = {
  route: {
    name: 'coding-main',
    description: 'Primary coding alias',
    targets: [{ provider_id: 'openai', model: 'gpt-4o', tier: 1, weight: 1 }],
    pick: 'ordered',
    tries: 2,
    retry_count: 1,
    retry_backoff_ms: 200,
    vision_adapter: {
      enabled: false,
      mode: 'describe',
      vision_targets: [],
      cache_ttl_secs: 3600,
    },
    sticky_session: false,
    sticky_ttl_secs: 300,
    enabled: true,
  },
  vision_warnings: [],
};

afterEach(() => {
  vi.restoreAllMocks();
});

describe('U-09 Modular RoutesPage and ProvidersPage behavior + a11y', () => {
  it('switches sub-tabs and opens modals cleanly in modular RoutesPage with zero serious axe violations', async () => {
    const user = userEvent.setup();
    const { container } = render(
      <main>
        <h1>Routes</h1>
        <RoutesPage
          routes={[sampleRoute]}
          providers={[sampleProvider]}
          clientKeys={[]}
          prices={[]}
          flags={[]}
          onRefresh={vi.fn().mockResolvedValue(undefined)}
          notify={vi.fn()}
        />
      </main>,
    );

    expect(screen.getByText('coding-main')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: /Prices \(0\)/i }));
    expect(screen.getByText('Model & Media Pricing (USD)')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /Model Flags \(0\)/i }));
    expect(screen.getByText('Model Capability Flags')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /Routes \(1\)/i }));
    await user.click(screen.getByRole('button', { name: /Create Route/i }));
    expect(await screen.findByRole('dialog', { name: 'Configure Route' })).toBeInTheDocument();

    const audit = await axe.run(container, { rules: { 'color-contrast': { enabled: false } } });
    const serious = audit.violations.filter(
      (v) => v.impact === 'serious' || v.impact === 'critical',
    );
    expect(serious).toHaveLength(0);
  });

  it('loads key pool for the first provider and opens bulk import modal cleanly in modular ProvidersPage', async () => {
    vi.spyOn(globalThis, 'fetch').mockResolvedValue(
      new Response(
        JSON.stringify([
          {
            id: 'pk-1',
            provider_id: 'openai',
            label: 'prod-1',
            last4: '9a8b',
            priority: 0,
            weight: 1,
            rpm_limit: 60,
            tpm_limit: 0,
            status: 'active',
            created_at: new Date().toISOString(),
            updated_at: new Date().toISOString(),
            effective_status: 'active',
            in_cooldown: false,
            cooldown_remaining_secs: 0,
            total_picks: 4,
            spent_usd: 0.12,
            quota_exceeded: false,
          },
        ]),
        { status: 200, headers: { 'content-type': 'application/json' } },
      ),
    );

    const user = userEvent.setup();
    const { container } = render(
      <main>
        <h1>Providers</h1>
        <ProvidersPage
          providers={[sampleProvider]}
          statuses={[]}
          onRefresh={vi.fn().mockResolvedValue(undefined)}
          notify={vi.fn()}
        />
      </main>,
    );

    await waitFor(() => {
      expect(screen.getByText('prod-1')).toBeInTheDocument();
    });
    expect(screen.getByText('****9a8b')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /Bulk Import/i }));
    expect(await screen.findByRole('dialog', { name: 'Bulk Import Keys (openai)' })).toBeInTheDocument();

    const audit = await axe.run(container, { rules: { 'color-contrast': { enabled: false } } });
    const serious = audit.violations.filter(
      (v) => v.impact === 'serious' || v.impact === 'critical',
    );
    expect(serious).toHaveLength(0);
  });
});
