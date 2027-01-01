import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  ApiError,
  api,
  buildLogQueryString,
  setCsrfToken,
  setUnauthorizedHandler,
} from './api';

afterEach(() => {
  setUnauthorizedHandler(null);
  setCsrfToken('');
  vi.restoreAllMocks();
});

describe('U-04 & U-01 API wrapper', () => {
  it('builds clean query string for log filters', () => {
    expect(
      buildLogQueryString({
        limit: 50,
        key_name: ' dev-key ',
        route: 'coding',
        since_hours: 24,
      }),
    ).toBe('limit=50&key_name=dev-key&route=coding&since_hours=24');
  });

  it('invokes global unauthorized handler on 401 for authenticated endpoints', async () => {
    const onUnauthorized = vi.fn();
    setUnauthorizedHandler(onUnauthorized);
    setCsrfToken('csrf-live');

    vi.spyOn(globalThis, 'fetch').mockResolvedValueOnce(
      new Response(JSON.stringify({ error: { code: 'unauthorized', message: 'session expired' } }), {
        status: 401,
        headers: { 'content-type': 'application/json' },
      }),
    );

    await expect(api.providers()).rejects.toThrow(ApiError);
    expect(onUnauthorized).toHaveBeenCalledTimes(1);
  });

  it('does not trigger global logout handler when /admin/api/login returns 401', async () => {
    const onUnauthorized = vi.fn();
    setUnauthorizedHandler(onUnauthorized);

    vi.spyOn(globalThis, 'fetch').mockResolvedValueOnce(
      new Response(JSON.stringify({ error: { code: 'unauthorized', message: 'bad password' } }), {
        status: 401,
        headers: { 'content-type': 'application/json' },
      }),
    );

    await expect(api.login('admin', 'wrong')).rejects.toThrow('bad password');
    expect(onUnauthorized).not.toHaveBeenCalled();
  });

  it('surfaces server request_id on 5xx errors from header or body', async () => {
    vi.spyOn(globalThis, 'fetch').mockResolvedValueOnce(
      new Response(
        JSON.stringify({ error: { code: 'internal_error', message: 'sqlite busy' } }),
        {
          status: 503,
          headers: {
            'content-type': 'application/json',
            'x-request-id': 'req-srv-9988',
          },
        },
      ),
    );

    try {
      await api.routes();
      expect.unreachable('should throw');
    } catch (err) {
      expect(err).toBeInstanceOf(ApiError);
      const apiErr = err as ApiError;
      expect(apiErr.status).toBe(503);
      expect(apiErr.requestId).toBe('req-srv-9988');
      expect(apiErr.message).toContain('req-srv-9988');
    }
  });

  it('falls back to client correlation request_id when 5xx omits server header', async () => {
    vi.spyOn(globalThis, 'fetch').mockResolvedValueOnce(
      new Response('Bad Gateway', {
        status: 502,
        headers: { 'content-type': 'text/plain' },
      }),
    );

    try {
      await api.providers();
      expect.unreachable('should throw');
    } catch (err) {
      expect(err).toBeInstanceOf(ApiError);
      const apiErr = err as ApiError;
      expect(apiErr.status).toBe(502);
      expect(apiErr.requestId).toMatch(/^ui-/);
      expect(apiErr.message).toContain(apiErr.requestId!);
    }
  });
});
