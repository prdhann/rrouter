import { useState } from 'react';
import type { RouteWithWarnings } from '../api';
import { Badge, Button, CardHeader, CopyButton, GlassCard } from '../components/ui';

export const PLACEHOLDER_KEY = '<YOUR_RROUTER_KEY>';

export interface RecentRawKey {
  name: string;
  rawKey: string;
}

export function CliToolsPage({
  routes,
  recentRawKey,
  onClearRecentRawKey,
  notify,
}: {
  routes: RouteWithWarnings[];
  recentRawKey?: RecentRawKey | null;
  onClearRecentRawKey?: () => void;
  notify: (msg: string) => void;
}) {
  const origin = typeof window !== 'undefined' ? window.location.origin : 'http://127.0.0.1:8080';
  const [selectedRoute, setSelectedRoute] = useState(routes[0]?.route.name || 'main');
  const [useRecentKey, setUseRecentKey] = useState(Boolean(recentRawKey));

  const activeKeyValue =
    useRecentKey && recentRawKey?.rawKey ? recentRawKey.rawKey : PLACEHOLDER_KEY;

  const curlSnippet = `curl -sS ${origin}/v1/chat/completions \\
  -H "Authorization: Bearer ${activeKeyValue}" \\
  -H "Content-Type: application/json" \\
  -d '{
    "model": "${selectedRoute}",
    "messages": [{ "role": "user", "content": "Ping gateway" }]
  }'`;

  const claudeSnippet = `export ANTHROPIC_BASE_URL="${origin}"
export ANTHROPIC_AUTH_TOKEN="${activeKeyValue}"
export ANTHROPIC_MODEL="${selectedRoute}"`;

  const codexSnippet = `export OPENAI_BASE_URL="${origin}/v1"
export OPENAI_API_KEY="${activeKeyValue}"
codex --model "${selectedRoute}"`;

  const cursorSnippet = `Base URL : ${origin}/v1
API Key  : ${activeKeyValue}
Model ID : ${selectedRoute}`;

  const clineSnippet = `API Provider : OpenAI Compatible
Base URL     : ${origin}/v1
API Key      : ${activeKeyValue}
Model ID     : ${selectedRoute}`;

  const cards = [
    {
      id: 'curl',
      title: 'cURL (OpenAI Chat)',
      subtitle: 'Test /v1/chat/completions directly from your terminal',
      snippet: curlSnippet,
    },
    {
      id: 'claude',
      title: 'Claude Code',
      subtitle: 'Uses the native Anthropic /v1/messages endpoint',
      snippet: claudeSnippet,
    },
    {
      id: 'codex',
      title: 'Codex CLI',
      subtitle: 'Supports both /v1/responses and /v1/chat/completions',
      snippet: codexSnippet,
    },
    {
      id: 'cursor',
      title: 'Cursor',
      subtitle: 'Settings > Models > Override OpenAI Base URL',
      snippet: cursorSnippet,
    },
    {
      id: 'cline',
      title: 'Cline',
      subtitle: 'Select OpenAI Compatible provider in the VS Code extension panel',
      snippet: clineSnippet,
    },
  ];

  return (
    <div className="flex flex-col gap-4">
      <GlassCard className="py-3.5 px-4 flex items-center justify-between gap-3 flex-wrap">
        <div className="flex flex-col gap-1 min-w-0">
          <div className="flex items-center gap-2 flex-wrap">
            <label htmlFor="cli-route-input" className="text-xs font-medium text-[var(--ink)]">
              Default route for snippets
            </label>
            {useRecentKey && recentRawKey ? (
              <Badge tone="ok">Session key: {recentRawKey.name}</Badge>
            ) : (
              <Badge tone="neu">Placeholder: {PLACEHOLDER_KEY}</Badge>
            )}
          </div>
          <p className="text-[11.5px] text-[var(--ink-muted)] m-0">
            Truncated key prefixes are never inserted into snippets. Replace{' '}
            <code className="mono text-[var(--ink-secondary)]">{PLACEHOLDER_KEY}</code> with the
            raw key saved at creation time.
          </p>
        </div>

        <div className="flex items-center gap-2 flex-wrap">
          <input
            id="cli-route-input"
            list="cli-route-list"
            className="gk-input mono w-48"
            value={selectedRoute}
            onChange={(e) => setSelectedRoute(e.target.value)}
            placeholder="route-name"
          />
          <datalist id="cli-route-list">
            {routes.map((r) => (
              <option key={r.route.name} value={r.route.name} />
            ))}
          </datalist>

          {recentRawKey && (
            <>
              <Button size="sm" onClick={() => setUseRecentKey((prev) => !prev)}>
                {useRecentKey ? 'Use placeholder' : `Fill key "${recentRawKey.name}"`}
              </Button>
              {onClearRecentRawKey && (
                <Button
                  size="sm"
                  onClick={() => {
                    setUseRecentKey(false);
                    onClearRecentRawKey();
                  }}
                >
                  Clear session key
                </Button>
              )}
            </>
          )}
        </div>
      </GlassCard>

      <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
        {cards.map((card, idx) => (
          <GlassCard
            key={card.id}
            interactive
            className={
              idx === cards.length - 1 && cards.length % 2 === 1 ? 'md:col-span-2' : undefined
            }
          >
            <CardHeader
              title={card.title}
              subtitle={card.subtitle}
              action={<CopyButton text={card.snippet} variant="default" onCopied={notify} />}
            />
            <pre className="gk-recessed p-3.5 mono text-xs text-[var(--ink)] overflow-x-auto m-0 leading-relaxed">
              {card.snippet}
            </pre>
          </GlassCard>
        ))}
      </div>
    </div>
  );
}
