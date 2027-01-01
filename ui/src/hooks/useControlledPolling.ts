import { useCallback, useEffect, useRef, useState } from 'react';

export interface ControlledPollingOptions {
  enabled: boolean;
  baseIntervalMs?: number;
  maxIntervalMs?: number;
  minFocusGapMs?: number;
  onPoll: () => Promise<boolean>;
}

export interface ControlledPollingState {
  consecutiveErrors: number;
  nextDelayMs: number;
  isHiddenPaused: boolean;
}

export function computeBackoffDelay(
  consecutiveErrors: number,
  baseIntervalMs: number,
  maxIntervalMs: number,
): number {
  if (consecutiveErrors <= 0) return baseIntervalMs;
  const factor = Math.pow(2, consecutiveErrors);
  return Math.min(maxIntervalMs, baseIntervalMs * factor);
}

export function useControlledPolling({
  enabled,
  baseIntervalMs = 15_000,
  maxIntervalMs = 120_000,
  minFocusGapMs = 5_000,
  onPoll,
}: ControlledPollingOptions): ControlledPollingState {
  const [consecutiveErrors, setConsecutiveErrors] = useState(0);
  const [isHiddenPaused, setIsHiddenPaused] = useState(
    typeof document !== 'undefined' ? document.visibilityState === 'hidden' : false,
  );

  const onPollRef = useRef(onPoll);
  useEffect(() => {
    onPollRef.current = onPoll;
  }, [onPoll]);

  const errorsRef = useRef(0);
  const timerRef = useRef<number | null>(null);
  const inFlightRef = useRef(false);
  const lastRunAtRef = useRef<number>(0);
  const mountedRef = useRef(true);

  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (!enabled) {
      clearTimer();
      return;
    }

    let cancelled = false;

    const scheduleNext = () => {
      clearTimer();
      if (cancelled || document.visibilityState === 'hidden') return;
      const delay = computeBackoffDelay(errorsRef.current, baseIntervalMs, maxIntervalMs);
      timerRef.current = window.setTimeout(() => {
        void runPoll();
      }, delay);
    };

    const runPoll = async () => {
      if (cancelled || inFlightRef.current || document.visibilityState === 'hidden') return;
      inFlightRef.current = true;
      lastRunAtRef.current = Date.now();
      let ok: boolean;
      try {
        ok = await onPollRef.current();
      } catch {
        ok = false;
      } finally {
        inFlightRef.current = false;
      }

      if (cancelled || !mountedRef.current) return;

      if (ok) {
        errorsRef.current = 0;
        setConsecutiveErrors(0);
      } else {
        errorsRef.current += 1;
        setConsecutiveErrors(errorsRef.current);
      }
      scheduleNext();
    };

    const handleVisibility = () => {
      const hidden = document.visibilityState === 'hidden';
      setIsHiddenPaused(hidden);
      if (hidden) {
        clearTimer();
      } else {
        clearTimer();
        void runPoll();
      }
    };

    const handleFocus = () => {
      if (document.visibilityState === 'hidden') return;
      if (Date.now() - lastRunAtRef.current >= minFocusGapMs) {
        clearTimer();
        void runPoll();
      }
    };

    if (document.visibilityState !== 'hidden') {
      scheduleNext();
    }

    document.addEventListener('visibilitychange', handleVisibility);
    window.addEventListener('focus', handleFocus);

    return () => {
      cancelled = true;
      clearTimer();
      document.removeEventListener('visibilitychange', handleVisibility);
      window.removeEventListener('focus', handleFocus);
    };
  }, [enabled, baseIntervalMs, maxIntervalMs, minFocusGapMs, clearTimer]);

  return {
    consecutiveErrors,
    nextDelayMs: computeBackoffDelay(consecutiveErrors, baseIntervalMs, maxIntervalMs),
    isHiddenPaused,
  };
}
