import { act, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { computeSseBackoffMs } from '../utils/sseBackoff';
import { LogsPage } from './LogsPage';

class FakeEventSource {
  static instances: FakeEventSource[] = [];
  url: string;
  closed = false;
  onopen: ((ev: Event) => void) | null = null;
  onerror: ((ev: Event) => void) | null = null;
  listeners: Record<string, Array<(ev: MessageEvent) => void>> = {};

  constructor(url: string) {
    this.url = url;
    FakeEventSource.instances.push(this);
  }

  addEventListener(type: string, cb: (ev: MessageEvent) => void) {
    this.listeners[type] = this.listeners[type] ?? [];
    this.listeners[type].push(cb);
  }

  close() {
    this.closed = true;
  }

  emitOpen() {
    this.onopen?.(new Event('open'));
  }

  emitError() {
    this.onerror?.(new Event('error'));
  }

  emitLog(payload: unknown) {
    const ev = { data: JSON.stringify(payload) } as MessageEvent;
    (this.listeners.log ?? []).forEach((cb) => cb(ev));
  }
}

describe('U-06 LogsPage SSE exponential backoff and disconnect reason', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    FakeEventSource.instances = [];
    vi.stubGlobal('EventSource', FakeEventSource);
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it('computes exponential SSE backoff capped at 30s', () => {
    expect(computeSseBackoffMs(0)).toBe(1000);
    expect(computeSseBackoffMs(1)).toBe(2000);
    expect(computeSseBackoffMs(2)).toBe(4000);
    expect(computeSseBackoffMs(3)).toBe(8000);
    expect(computeSseBackoffMs(6)).toBe(30000);
  });

  it('reconnects with exponential backoff and displays disconnect reason on 5xx/server drop', async () => {
    vi.spyOn(globalThis, 'fetch').mockResolvedValue(
      new Response(
        JSON.stringify({ error: { code: 'internal_error', message: 'gateway restarting' } }),
        {
          status: 503,
          headers: { 'content-type': 'application/json', 'x-request-id': 'req-sse-503' },
        },
      ),
    );

    render(<LogsPage notify={vi.fn()} />);
    expect(FakeEventSource.instances).toHaveLength(1);

    // 1st disconnect -> closes source, shows reason, schedules retry at 1s
    await act(async () => {
      FakeEventSource.instances[0].emitError();
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(FakeEventSource.instances[0].closed).toBe(true);
    expect(screen.getByRole('alert')).toHaveTextContent(/Disconnected.*gateway restarting/i);
    expect(screen.getByText(/backoff 1s/i)).toBeInTheDocument();

    // Advance 999ms -> not reconnected yet
    await act(async () => {
      await vi.advanceTimersByTimeAsync(999);
    });
    expect(FakeEventSource.instances).toHaveLength(1);

    // Advance 1ms (total 1s) -> 2nd EventSource opens
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
    });
    expect(FakeEventSource.instances).toHaveLength(2);

    // 2nd disconnect -> schedules retry at 2s
    await act(async () => {
      FakeEventSource.instances[1].emitError();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(screen.getByText(/backoff 2s/i)).toBeInTheDocument();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1999);
    });
    expect(FakeEventSource.instances).toHaveLength(2);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
    });
    expect(FakeEventSource.instances).toHaveLength(3);
  });

  it('stops reconnecting and displays auth reason when session expires (unauthenticated)', async () => {
    vi.spyOn(globalThis, 'fetch').mockResolvedValue(
      new Response(JSON.stringify({ authenticated: false, encryption_enabled: true }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      }),
    );

    render(<LogsPage notify={vi.fn()} />);
    expect(FakeEventSource.instances).toHaveLength(1);

    await act(async () => {
      FakeEventSource.instances[0].emitError();
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(screen.getByRole('alert')).toHaveTextContent(/Admin session expired \(401\)/i);
    expect(screen.getByText(/SSE stream stopped/i)).toBeInTheDocument();

    // Even after 60s, no retry spam occurs
    await act(async () => {
      await vi.advanceTimersByTimeAsync(60_000);
    });
    expect(FakeEventSource.instances).toHaveLength(1);
  });
});
