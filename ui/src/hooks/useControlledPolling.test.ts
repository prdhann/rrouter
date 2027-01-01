import { act, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { computeBackoffDelay, useControlledPolling } from './useControlledPolling';

function setVisibilityState(state: DocumentVisibilityState) {
  Object.defineProperty(document, 'visibilityState', {
    configurable: true,
    value: state,
  });
}

describe('U-03 useControlledPolling with fake timers', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    setVisibilityState('visible');
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('computes exponential backoff capped at maxIntervalMs', () => {
    expect(computeBackoffDelay(0, 15_000, 120_000)).toBe(15_000);
    expect(computeBackoffDelay(1, 15_000, 120_000)).toBe(30_000);
    expect(computeBackoffDelay(2, 15_000, 120_000)).toBe(60_000);
    expect(computeBackoffDelay(3, 15_000, 120_000)).toBe(120_000);
    expect(computeBackoffDelay(5, 15_000, 120_000)).toBe(120_000);
  });

  it('polls on baseIntervalMs, backs off exponentially on consecutive failures, and resets on recovery', async () => {
    const onPoll = vi
      .fn<() => Promise<boolean>>()
      .mockResolvedValueOnce(false)
      .mockResolvedValueOnce(false)
      .mockResolvedValueOnce(true)
      .mockResolvedValue(true);

    const { result } = renderHook(() =>
      useControlledPolling({
        enabled: true,
        baseIntervalMs: 15_000,
        maxIntervalMs: 120_000,
        onPoll,
      }),
    );

    // First scheduled poll at 15s -> fails -> next delay 30s
    await act(async () => {
      await vi.advanceTimersByTimeAsync(15_000);
    });
    expect(onPoll).toHaveBeenCalledTimes(1);
    expect(result.current.consecutiveErrors).toBe(1);
    expect(result.current.nextDelayMs).toBe(30_000);

    // At +15s (total 30s), should NOT have polled yet because backoff is 30s
    await act(async () => {
      await vi.advanceTimersByTimeAsync(15_000);
    });
    expect(onPoll).toHaveBeenCalledTimes(1);

    // At +15s more (total 45s), 2nd poll runs -> fails -> next delay 60s
    await act(async () => {
      await vi.advanceTimersByTimeAsync(15_000);
    });
    expect(onPoll).toHaveBeenCalledTimes(2);
    expect(result.current.consecutiveErrors).toBe(2);
    expect(result.current.nextDelayMs).toBe(60_000);

    // After 60s, 3rd poll runs -> succeeds -> resets back to 15s
    await act(async () => {
      await vi.advanceTimersByTimeAsync(60_000);
    });
    expect(onPoll).toHaveBeenCalledTimes(3);
    expect(result.current.consecutiveErrors).toBe(0);
    expect(result.current.nextDelayMs).toBe(15_000);
  });

  it('pauses polling while tab is hidden and refreshes immediately when tab becomes visible', async () => {
    const onPoll = vi.fn<() => Promise<boolean>>().mockResolvedValue(true);

    renderHook(() =>
      useControlledPolling({
        enabled: true,
        baseIntervalMs: 15_000,
        maxIntervalMs: 120_000,
        onPoll,
      }),
    );

    // Hide tab
    act(() => {
      setVisibilityState('hidden');
      document.dispatchEvent(new Event('visibilitychange'));
    });

    // Advance 2 minutes while hidden -> zero polls
    await act(async () => {
      await vi.advanceTimersByTimeAsync(120_000);
    });
    expect(onPoll).toHaveBeenCalledTimes(0);

    // Become visible again -> immediate refresh
    await act(async () => {
      setVisibilityState('visible');
      document.dispatchEvent(new Event('visibilitychange'));
    });
    expect(onPoll).toHaveBeenCalledTimes(1);

    // Next scheduled poll after 15s
    await act(async () => {
      await vi.advanceTimersByTimeAsync(15_000);
    });
    expect(onPoll).toHaveBeenCalledTimes(2);
  });
});
