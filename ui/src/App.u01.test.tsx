import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import App from './App';
import { setCsrfToken, setUnauthorizedHandler } from './api';

function jsonRes(body: unknown, status = 200, headers: Record<string, string> = {}) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json', ...headers },
  });
}

function mockAuthenticatedBoot() {
  return vi.spyOn(globalThis, 'fetch').mockImplementation(async (input) => {
    const url = String(input);
    if (url.includes('/admin/api/me')) {
      return jsonRes({
        authenticated: true,
        username: 'admin',
        csrf_token: 'tok-1',
        encryption_enabled: true,
        snapshot_version: 2,
      });
    }
    if (url.includes('/admin/api/summary')) {
      return jsonRes({
        total_requests: 12,
        ok_requests: 12,
        fallback_requests: 0,
        error_requests: 0,
        hedge_lost_requests: 0,
        total_input_tokens: 1000,
        total_output_tokens: 500,
        total_cached_tokens: 0,
        total_reasoning_tokens: 0,
        total_cost_usd: 0.12,
        hedge_estimated_cost_usd: 0,
        avg_latency_ms: 210,
        vision_adapter_requests: 0,
        dropped_logs: 0,
      });
    }
    return jsonRes([]);
  });
}

afterEach(() => {
  setUnauthorizedHandler(null);
  setCsrfToken('');
  vi.restoreAllMocks();
});

describe('U-01 App session expiry and 5xx request_id', () => {
  it('logs out and shows LoginPage with notice when an API call returns 401', async () => {
    const fetchSpy = mockAuthenticatedBoot();
    const user = userEvent.setup();
    render(<App />);

    await screen.findByRole('heading', { name: 'Gateway Overview' });

    fetchSpy.mockImplementation(async () =>
      jsonRes({ error: { code: 'unauthorized', message: 'expired' } }, 401),
    );

    const refreshBtn = screen.getByRole('button', { name: 'Refresh data now' });
    await user.click(refreshBtn);

    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'rrouter Admin' })).toBeInTheDocument();
    });
    expect(screen.getByText(/Admin session expired/i)).toBeInTheDocument();
  });

  it('displays server request_id in notification when refresh fails with 5xx', async () => {
    const fetchSpy = mockAuthenticatedBoot();
    const user = userEvent.setup();
    render(<App />);

    await screen.findByRole('heading', { name: 'Gateway Overview' });

    fetchSpy.mockImplementation(async () =>
      jsonRes(
        { error: { code: 'internal_error', message: 'database unavailable' } },
        500,
        { 'x-request-id': 'req-500-xyz' },
      ),
    );

    const refreshBtn = screen.getByRole('button', { name: 'Refresh data now' });
    await user.click(refreshBtn);

    await waitFor(() => {
      expect(screen.getByRole('status')).toHaveTextContent('req-500-xyz');
    });
  });
});
