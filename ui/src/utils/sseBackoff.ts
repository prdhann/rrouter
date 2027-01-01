export const SSE_BASE_BACKOFF_MS = 1_000;
export const SSE_MAX_BACKOFF_MS = 30_000;

export function computeSseBackoffMs(
  attempt: number,
  baseMs = SSE_BASE_BACKOFF_MS,
  maxMs = SSE_MAX_BACKOFF_MS,
): number {
  const safeAttempt = Math.max(0, attempt);
  return Math.min(maxMs, baseMs * Math.pow(2, safeAttempt));
}
