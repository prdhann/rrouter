import { useRef } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import { X } from 'lucide-react';
import type { RequestLogEntry } from '../api';
import { useFocusTrap } from '../hooks/useFocusTrap';
import { fmtNum, fmtTime, fmtTokens, fmtUsd } from '../utils/format';
import { Badge, CopyButton } from './ui';

function buildCurlRepro(origin: string, entry: RequestLogEntry): string {
  const endpoint = entry.endpoint || '/v1/chat/completions';
  const modelJson = JSON.stringify(entry.route || entry.model);

  if (endpoint.startsWith('/internal/')) {
    return `# Internal sub-request (${endpoint}); triggered automatically by the gateway and not callable directly by clients.`;
  }

  if (entry.client_format === 'anthropic' || endpoint.startsWith('/v1/messages')) {
    return [
      `curl -sS ${origin}${endpoint} \\`,
      `  -H "x-api-key: <YOUR_RROUTER_KEY>" \\`,
      `  -H "anthropic-version: 2023-06-01" \\`,
      `  -H "Content-Type: application/json" \\`,
      `  -d '{"model":${modelJson},"max_tokens":128,"messages":[{"role":"user","content":"ping"}]}'`,
    ].join('\n');
  }

  if (entry.client_format === 'gemini' || endpoint.startsWith('/v1beta/models/')) {
    return [
      `curl -sS ${origin}${endpoint} \\`,
      `  -H "x-goog-api-key: <YOUR_RROUTER_KEY>" \\`,
      `  -H "Content-Type: application/json" \\`,
      `  -d '{"contents":[{"role":"user","parts":[{"text":"ping"}]}]}'`,
    ].join('\n');
  }

  if (entry.client_format === 'openai_responses' || endpoint.startsWith('/v1/responses')) {
    return [
      `curl -sS ${origin}${endpoint} \\`,
      `  -H "Authorization: Bearer <YOUR_RROUTER_KEY>" \\`,
      `  -H "Content-Type: application/json" \\`,
      `  -d '{"model":${modelJson},"input":"ping"}'`,
    ].join('\n');
  }

  if (endpoint.startsWith('/v1/images/generations')) {
    return [
      `curl -sS ${origin}${endpoint} \\`,
      `  -H "Authorization: Bearer <YOUR_RROUTER_KEY>" \\`,
      `  -H "Content-Type: application/json" \\`,
      `  -d '{"model":${modelJson},"prompt":"a minimal monochrome icon"}'`,
    ].join('\n');
  }

  if (endpoint.startsWith('/v1/audio/speech')) {
    return [
      `curl -sS ${origin}${endpoint} \\`,
      `  -H "Authorization: Bearer <YOUR_RROUTER_KEY>" \\`,
      `  -H "Content-Type: application/json" \\`,
      `  -d '{"model":${modelJson},"voice":"alloy","input":"ping"}'`,
    ].join('\n');
  }

  if (
    endpoint.startsWith('/v1/audio/transcriptions') ||
    endpoint.startsWith('/v1/images/edits')
  ) {
    return [
      `curl -sS -X POST ${origin}${endpoint} \\`,
      `  -H "Authorization: Bearer <YOUR_RROUTER_KEY>" \\`,
      `  -F "model=${entry.route || entry.model}" \\`,
      `  -F "file=@sample.bin"`,
    ].join('\n');
  }

  if (endpoint.startsWith('/v1/videos/')) {
    return [
      `curl -sS ${origin}${endpoint} \\`,
      `  -H "Authorization: Bearer <YOUR_RROUTER_KEY>"`,
    ].join('\n');
  }

  if (endpoint === '/v1/videos') {
    return [
      `curl -sS ${origin}${endpoint} \\`,
      `  -H "Authorization: Bearer <YOUR_RROUTER_KEY>" \\`,
      `  -H "Content-Type: application/json" \\`,
      `  -d '{"model":${modelJson},"prompt":"a short test clip"}'`,
    ].join('\n');
  }

  return [
    `curl -sS ${origin}${endpoint} \\`,
    `  -H "Authorization: Bearer <YOUR_RROUTER_KEY>" \\`,
    `  -H "Content-Type: application/json" \\`,
    `  -d '{"model":${modelJson},"messages":[{"role":"user","content":"ping"}]}'`,
  ].join('\n');
}

export function TraceDrawer({
  entry,
  onClose,
  notify,
}: {
  entry: RequestLogEntry | null;
  onClose: () => void;
  notify: (msg: string) => void;
}) {
  const drawerRef = useRef<HTMLElement | null>(null);
  useFocusTrap(drawerRef, Boolean(entry), onClose);

  const origin = typeof window !== 'undefined' ? window.location.origin : 'http://127.0.0.1:8080';

  const curlRepro = entry ? buildCurlRepro(origin, entry) : '';

  const outcomeTone = (outcome: RequestLogEntry['outcome']): 'ok' | 'warn' | 'err' | 'neu' => {
    if (outcome === 'ok') return 'ok';
    if (outcome === 'fallback_ok' || outcome === 'client_disconnect') return 'warn';
    if (outcome === 'hedge_lost') return 'neu';
    return 'err';
  };

  const totalTokens = entry ? (entry.input_tokens ?? 0) + (entry.output_tokens ?? 0) : 0;

  return (
    <AnimatePresence>
      {entry && (
        <>
          <motion.div
            key="trace-backdrop"
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            transition={{ duration: 0.18 }}
            className="fixed inset-0 z-[60]"
            style={{ background: 'var(--scrim)', backdropFilter: 'blur(8px)' }}
            onClick={onClose}
            aria-hidden="true"
          />

          <motion.aside
            ref={drawerRef}
            tabIndex={-1}
            key="trace-drawer"
            role="dialog"
            aria-modal="true"
            aria-labelledby="trace-drawer-title"
            initial={{ opacity: 0, x: 36 }}
            animate={{ opacity: 1, x: 0 }}
            exit={{ opacity: 0, x: 36 }}
            transition={{ type: 'spring', stiffness: 420, damping: 34 }}
            className="trace-drawer"
          >
            <div className="flex items-center justify-between gap-3 px-5 py-4 border-b border-[var(--line)]">
              <div className="min-w-0">
                <h2
                  id="trace-drawer-title"
                  className="text-[14.5px] font-medium text-[var(--ink)] m-0"
                >
                  Request trace
                </h2>
                <p className="mono text-[11.5px] text-[var(--ink-muted)] mt-0.5 mb-0 truncate">
                  {entry.id}
                </p>
              </div>
              <button
                type="button"
                onClick={onClose}
                aria-label="Close trace drawer"
                className="gk-btn gk-btn-sm shrink-0"
              >
                <X className="w-3.5 h-3.5" aria-hidden="true" />
                Esc
              </button>
            </div>

            <div className="p-5 overflow-y-auto flex flex-col gap-4">
              <div className="flex items-center gap-2 flex-wrap">
                <Badge tone={outcomeTone(entry.outcome)}>
                  {entry.outcome.toUpperCase()} {entry.status_code}
                </Badge>
                <Badge tone="neu">{entry.client_format}</Badge>
                {entry.vision_adapter_used && <Badge tone="warn">vision adapter</Badge>}
              </div>

              <dl className="grid grid-cols-[112px_minmax(0,1fr)] gap-y-2.5 gap-x-3 text-xs m-0">
                <dt className="text-[var(--ink-muted)]">Time</dt>
                <dd className="mono text-[var(--ink)] m-0">{fmtTime(entry.timestamp)}</dd>

                <dt className="text-[var(--ink-muted)]">Client key</dt>
                <dd className="text-[var(--ink)] m-0 truncate">{entry.key_name || 'local'}</dd>

                <dt className="text-[var(--ink-muted)]">Route</dt>
                <dd className="mono text-[var(--ink)] m-0 break-all">{entry.route}</dd>

                <dt className="text-[var(--ink-muted)]">Upstream</dt>
                <dd className="mono text-[var(--ink)] m-0 break-all">
                  {entry.provider_id} / {entry.model}
                </dd>

                <dt className="text-[var(--ink-muted)]">Latency</dt>
                <dd className="mono text-[var(--ink)] m-0">
                  {fmtNum(entry.latency_ms)} ms
                  {entry.ttfb_ms != null ? ` (TTFB ${fmtNum(entry.ttfb_ms)} ms)` : ''}
                </dd>

                <dt className="text-[var(--ink-muted)]">Tokens</dt>
                <dd className="mono text-[var(--ink)] m-0">
                  {fmtTokens(totalTokens)} ({fmtTokens(entry.input_tokens ?? 0)} in,{' '}
                  {fmtTokens(entry.output_tokens ?? 0)} out)
                </dd>

                <dt className="text-[var(--ink-muted)]">Est. cost</dt>
                <dd className="mono text-[var(--ink)] m-0">
                  {entry.estimated_cost_usd != null ? fmtUsd(entry.estimated_cost_usd) : '-'}
                </dd>

                {entry.error_code && (
                  <>
                    <dt className="text-[var(--ink-muted)]">Error code</dt>
                    <dd className="mono text-[var(--err)] m-0 break-all">{entry.error_code}</dd>
                  </>
                )}
              </dl>

              <div className="border-t border-[var(--line)] pt-3.5">
                <div className="text-xs font-medium text-[var(--ink)] mb-2">Fallback trace</div>
                <div className="flex flex-col gap-2">
                  <div className="lane-row py-2 px-3">
                    <span className="mono text-[11.5px] text-[var(--ink)]">
                      1. {entry.provider_id}/{entry.model}
                    </span>
                    <span className="mono text-[11px] text-[var(--ink-muted)]">
                      {entry.attempts} attempt{entry.attempts > 1 ? 's' : ''} · {entry.status_code}
                    </span>
                  </div>
                  {entry.outcome === 'fallback_ok' && (
                    <p className="text-[11.5px] text-[var(--warn)] m-0">
                      Request succeeded after failing over to a fallback target ({entry.attempts}{' '}
                      attempts).
                    </p>
                  )}
                </div>
              </div>

              <div className="border-t border-[var(--line)] pt-3.5">
                <div className="flex items-center justify-between gap-2 mb-2">
                  <span className="text-xs font-medium text-[var(--ink)]">cURL repro</span>
                  <span className="mono text-[10.5px] text-[var(--ink-muted)]">
                    placeholder key
                  </span>
                </div>
                <pre className="gk-recessed p-3 mono text-[11px] text-[var(--ink)] overflow-x-auto m-0 leading-relaxed">
                  {curlRepro}
                </pre>
              </div>

              <div className="flex items-center gap-2 pt-1">
                <CopyButton
                  text={curlRepro}
                  label="Copy cURL"
                  variant="primary"
                  onCopied={notify}
                />
                <CopyButton text={entry.id} label="Copy Request ID" onCopied={notify} />
              </div>
            </div>
          </motion.aside>
        </>
      )}
    </AnimatePresence>
  );
}
