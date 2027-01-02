import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import App from './App';
import { setCsrfToken, setUnauthorizedHandler } from './api';

function jsonRes(body: unknown, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

afterEach(() => {
  setUnauthorizedHandler(null);
  setCsrfToken('');
  vi.restoreAllMocks();
});

describe('U-08 Promise.allSettled partial refresh resilience', () => {
  it('populates succeeded queries and displays non-destructive warning when one refresh query fails', async () => {
    vi.spyOn(globalThis, 'fetch').mockImplementation(async (input) => {
      const url = String(input);
      if (url.includes('/admin/api/me')) {
        return jsonRes({
          authenticated: true,
          username: 'admin',
          csrf_token: 'tok-u08',
          encryption_enabled: true,
        });
      }
      if (url.includes('/admin/api/summary')) {
        return jsonRes({ error: { code: 'internal_error', message: 'summary timeout' } }, 500);
      }
      if (url.includes('/admin/api/providers/status')) {
        return jsonRes([
          {
            provider_id: 'openai',
            healthy: true,
            misconfigured: false,
            cooldown_remaining_secs: 0,
            consecutive_failures: 0,
            total_requests: 5,
            total_failures: 0,
            ewma_ttfb_ms: 240,
          },
        ]);
      }
      if (url.includes('/admin/api/providers')) {
        return jsonRes([
          {
            id: 'openai',
            name: 'OpenAI Primary',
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
          },
        ]);
      }
      return jsonRes([]);
    });

    render(<App />);

    await screen.findByRole('heading', { name: 'Gateway Overview' });
    // Provider data still renders even though /admin/api/summary failed
    expect(screen.getAllByText('OpenAI Primary').length).toBeGreaterThan(0);
    // Partial refresh warning is shown clearly
    expect(screen.getByRole('alert')).toHaveTextContent(/Partial refresh failed.*summary/i);
  });

  it('never reports a saved client key creation as failed when post-save refresh partially fails', async () => {
    let summaryShouldFail = false;

    vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? 'GET';
      if (url.includes('/admin/api/me')) {
        return jsonRes({
          authenticated: true,
          username: 'admin',
          csrf_token: 'tok-u08',
          encryption_enabled: true,
        });
      }
      if (url.includes('/admin/api/keys') && method === 'POST') {
        summaryShouldFail = true;
        return jsonRes({
          record: {
            id: 'key-1',
            key_prefix: 'rr_live_abcd',
            active: true,
            created_at: new Date().toISOString(),
            profile: {
              key_id: 'key-1',
              name: 'prod-cli',
              allowed_routes: [],
              rpm_limit: 0,
              tpm_limit: 0,
              max_concurrency: 0,
              allowed_tools: [],
            },
          },
          raw_key: 'rr_live_abcd_secret_raw_value_999',
        });
      }
      if (url.includes('/admin/api/summary') && summaryShouldFail) {
        return jsonRes({ error: { code: 'internal_error', message: 'analytics slow' } }, 503);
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

    const user = userEvent.setup();
    render(<App />);
    await screen.findByRole('heading', { name: 'Gateway Overview' });

    await user.click(screen.getByRole('button', { name: /Endpoint Keys/i }));
    await screen.findByRole('heading', { name: 'Endpoint Keys' });

    await user.click(await screen.findByRole('button', { name: /Create Key/i }));
    const nameInput = screen.getByPlaceholderText('codex-dev');
    await user.type(nameInput, 'prod-cli');
    await user.click(screen.getByRole('button', { name: 'Create Client Key' }));

    // The newly created raw key modal MUST appear and toast must NOT claim save failed
    await waitFor(() => {
      expect(screen.getByText('rr_live_abcd_secret_raw_value_999')).toBeInTheDocument();
    });
    expect(screen.getByRole('status')).toHaveTextContent('Client key created');
    expect(screen.queryByText(/Failed to save client key/i)).not.toBeInTheDocument();
    expect(screen.getByRole('alert')).toHaveTextContent(/Partial refresh failed.*summary/i);
  });
});
