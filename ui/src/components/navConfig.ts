export type NavTab =
  | 'overview'
  | 'routes'
  | 'providers'
  | 'logs'
  | 'endpoint'
  | 'cli'
  | 'usage'
  | 'settings';

export const TAB_HEADER: Record<NavTab, { title: string; subtitle: string }> = {
  overview: {
    title: 'Gateway Overview',
    subtitle: 'Live routing status, upstream health, and 24-hour traffic summary.',
  },
  routes: {
    title: 'Routes',
    subtitle: 'Configure fallback tiers, pick strategies, simulator, pricing, and model flags.',
  },
  providers: {
    title: 'Providers',
    subtitle: 'Manage upstream endpoints, API key pools, rotation, and health checks.',
  },
  logs: {
    title: 'Logs & Audit',
    subtitle: 'Monitor live requests, filter history, export CSV, and review admin audits.',
  },
  endpoint: {
    title: 'Endpoint Keys',
    subtitle: 'Manage Client API Keys, route access, rate limits, and usage quotas.',
  },
  cli: {
    title: 'CLI Tools',
    subtitle: 'Ready-to-use snippets for cURL, Claude Code, Codex, Cursor, and Cline.',
  },
  usage: {
    title: 'Usage & Quota',
    subtitle: 'Track request trends, token spend, and per-key quota limits.',
  },
  settings: {
    title: 'Settings',
    subtitle: 'Alert notifications, SQLite backup and restore, and TOML configuration.',
  },
};
