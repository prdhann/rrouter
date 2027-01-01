export type ApiFormat = 'openai_chat' | 'anthropic' | 'openai_responses' | 'gemini';

export type VendorPreset =
  | 'openai'
  | 'anthropic'
  | 'gemini'
  | 'openrouter'
  | 'groq'
  | 'deepseek'
  | 'together'
  | 'xai'
  | 'ollama'
  | 'custom_openai';

export type Rotation = 'round_robin' | 'fill_first' | 'weighted' | 'least_used';

export type PickStrategy = 'ordered' | 'cheapest' | 'fastest';

export type ProviderKeyStatus = 'active' | 'cooldown' | 'disabled';

export const PRESET_META: Record<
  VendorPreset,
  { label: string; base_url: string; format: ApiFormat; sample_models: string[] }
> = {
  openai: {
    label: 'OpenAI',
    base_url: 'https://api.openai.com',
    format: 'openai_chat',
    sample_models: ['gpt-4o', 'gpt-4o-mini', 'o3-mini'],
  },
  anthropic: {
    label: 'Anthropic',
    base_url: 'https://api.anthropic.com',
    format: 'anthropic',
    sample_models: ['claude-sonnet-4-0', 'claude-3-5-haiku-latest'],
  },
  gemini: {
    label: 'Google Gemini',
    base_url: 'https://generativelanguage.googleapis.com',
    format: 'gemini',
    sample_models: ['gemini-2.5-pro', 'gemini-2.5-flash'],
  },
  openrouter: {
    label: 'OpenRouter',
    base_url: 'https://openrouter.ai/api',
    format: 'openai_chat',
    sample_models: ['openai/gpt-4o-mini', 'anthropic/claude-3.7-sonnet'],
  },
  groq: {
    label: 'Groq',
    base_url: 'https://api.groq.com/openai',
    format: 'openai_chat',
    sample_models: ['llama-3.3-70b-versatile', 'llama-3.1-8b-instant'],
  },
  deepseek: {
    label: 'DeepSeek',
    base_url: 'https://api.deepseek.com',
    format: 'openai_chat',
    sample_models: ['deepseek-chat', 'deepseek-reasoner'],
  },
  together: {
    label: 'Together AI',
    base_url: 'https://api.together.xyz',
    format: 'openai_chat',
    sample_models: ['meta-llama/Llama-3.3-70B-Instruct-Turbo'],
  },
  xai: {
    label: 'xAI',
    base_url: 'https://api.x.ai',
    format: 'openai_chat',
    sample_models: ['grok-2-latest'],
  },
  ollama: {
    label: 'Ollama (Local)',
    base_url: 'http://127.0.0.1:11434',
    format: 'openai_chat',
    sample_models: ['llama3.2', 'qwen2.5-coder'],
  },
  custom_openai: {
    label: 'Custom OpenAI',
    base_url: 'http://127.0.0.1:8000',
    format: 'openai_chat',
    sample_models: ['gpt-4o-mini'],
  },
};

export interface TimeoutPolicy {
  connect_timeout_secs: number;
  first_chunk_timeout_secs: number;
  idle_chunk_timeout_secs: number;
  keepalive_interval_secs: number;
}

export interface ProviderConfig {
  id: string;
  name: string;
  preset: VendorPreset;
  format: ApiFormat;
  base_url: string;
  secret_ref?: string;
  rotation: Rotation;
  auth_header?: string | null;
  auth_prefix?: string | null;
  extra_headers: Record<string, string>;
  timeouts: TimeoutPolicy;
  enabled: boolean;
  free_tier_data_policy: boolean;
  models: string[];
}

export interface ProviderHealthStatus {
  provider_id: string;
  healthy: boolean;
  misconfigured: boolean;
  cooldown_remaining_secs: number;
  consecutive_failures: number;
  total_requests: number;
  total_failures: number;
  ewma_ttfb_ms?: number | null;
  last_error?: string | null;
}

export interface ProviderKeyView {
  id: string;
  provider_id: string;
  label: string;
  last4: string;
  priority: number;
  weight: number;
  rpm_limit: number;
  tpm_limit: number;
  quota_limit_usd?: number | null;
  status: ProviderKeyStatus;
  disable_reason?: string | null;
  created_at: string;
  updated_at: string;
  effective_status: string;
  in_cooldown: boolean;
  cooldown_remaining_secs: number;
  total_picks: number;
  spent_usd: number;
  quota_exceeded: boolean;
}

export interface BulkKeyPreviewItem {
  label: string;
  last4: string;
  already_exists: boolean;
}

export interface BulkKeyPreview {
  valid: BulkKeyPreviewItem[];
  duplicate_lines: number[];
  existing_count: number;
  invalid_lines: number[];
}

export interface BulkImportPayload {
  input: string;
  priority: number;
  weight: number;
  rpm_limit: number;
  tpm_limit: number;
  quota_limit_usd?: number | null;
}

export interface BulkKeyImportResult {
  imported: number;
  skipped_existing: number;
  duplicate_lines: number[];
  invalid_lines: number[];
}

export interface ProviderKeyPatch {
  label?: string;
  priority?: number;
  weight?: number;
  rpm_limit?: number;
  tpm_limit?: number;
  quota_limit_usd?: number | null;
  status?: ProviderKeyStatus;
}

export interface ProviderKeyTestResult {
  key_id: string;
  label: string;
  last4: string;
  ok: boolean;
  status_code: number;
  latency_ms: number;
  error?: string | null;
}

export interface RouteTarget {
  provider_id: string;
  model: string;
  weight: number;
  tier: number;
}

export interface VisionAdapterConfig {
  enabled: boolean;
  mode: 'describe' | 'ocr';
  vision_targets: RouteTarget[];
  custom_prompt?: string | null;
  cache_ttl_secs: number;
}

export interface RouteConfig {
  name: string;
  description: string;
  targets: RouteTarget[];
  pick: PickStrategy;
  tries: number;
  retry_count: number;
  retry_backoff_ms: number;
  hedge_delay_ms?: number | null;
  vision_adapter: VisionAdapterConfig;
  sticky_session: boolean;
  sticky_ttl_secs: number;
  compress_tool_output?: boolean | null;
  exact_cache_ttl_secs?: number | null;
  enabled: boolean;
}

export interface VisionPrivacyWarning {
  provider_id: string;
  model: string;
  message: string;
}

export interface RouteWithWarnings {
  route: RouteConfig;
  vision_warnings: VisionPrivacyWarning[];
}

export interface SimulatedCandidate {
  rank: number;
  provider_id: string;
  model: string;
  tier: number;
  healthy: boolean;
  in_cooldown: boolean;
  estimated_price_per_1m_usd?: number | null;
  ewma_ttfb_ms?: number | null;
  supports_vision: boolean;
  vision_adapter_would_run: boolean;
  active_keys_available: number;
}

export interface RouteSimulationResult {
  requested_model: string;
  matched_route: string;
  match_kind: string;
  pick_strategy: PickStrategy;
  sticky_applied: boolean;
  tries: number;
  candidates: SimulatedCandidate[];
}

export interface KeyProfile {
  key_id: string;
  name: string;
  allowed_routes: string[];
  default_route?: string | null;
  rpm_limit: number;
  tpm_limit: number;
  max_concurrency: number;
  daily_budget_usd?: number | null;
  monthly_budget_usd?: number | null;
  daily_token_limit?: number | null;
  monthly_token_limit?: number | null;
  expires_at?: string | null;
  allowed_tools: string[];
}

export interface ClientKeyRecord {
  id: string;
  key_prefix: string;
  active: boolean;
  created_at: string;
  revoked_at?: string | null;
  profile: KeyProfile;
}

export interface CreatedClientKey {
  record: ClientKeyRecord;
  raw_key: string;
}

export interface ClientBudgetStatus {
  key_id: string;
  key_name: string;
  active: boolean;
  expired: boolean;
  daily_spent_usd: number;
  daily_budget_usd?: number | null;
  monthly_spent_usd: number;
  monthly_budget_usd?: number | null;
  daily_tokens_used: number;
  daily_token_limit?: number | null;
  monthly_tokens_used: number;
  monthly_token_limit?: number | null;
  tpm_limit: number;
}

export interface ModelPrice {
  provider_id: string;
  model: string;
  input_per_million: number;
  output_per_million: number;
  cached_input_per_million: number;
  cache_write_per_million: number;
  reasoning_per_million: number;
  image_per_unit: number;
  audio_per_million_chars: number;
  audio_per_minute: number;
  video_per_second: number;
}

export interface ModelFlags {
  provider_id: string;
  model: string;
  supports_vision: boolean;
  supports_tools: boolean;
  supports_reasoning: boolean;
  free_tier_data_policy: boolean;
}

export interface RequestLogEntry {
  id: string;
  timestamp: string;
  key_id?: string | null;
  key_name: string;
  client_format: ApiFormat;
  endpoint: string;
  route: string;
  provider_id: string;
  provider_key_id?: string | null;
  model: string;
  status_code: number;
  outcome:
    | 'ok'
    | 'fallback_ok'
    | 'error'
    | 'error_midstream'
    | 'client_disconnect'
    | 'hedge_lost';
  attempts: number;
  latency_ms: number;
  ttfb_ms?: number | null;
  input_tokens?: number | null;
  output_tokens?: number | null;
  cached_input_tokens?: number | null;
  reasoning_tokens?: number | null;
  estimated_cost_usd?: number | null;
  vision_adapter_used: boolean;
  session_id?: string | null;
  error_code?: string | null;
}

export interface LogQueryParams {
  limit?: number;
  offset?: number;
  key_name?: string;
  route?: string;
  provider_id?: string;
  outcome?: string;
  since_hours?: number;
}

export interface AuditLogEntry {
  id: string;
  timestamp: string;
  actor: string;
  action: string;
  target: string;
  detail?: string | null;
  ip_addr?: string | null;
}

export interface UsageSummary {
  total_requests: number;
  ok_requests: number;
  fallback_requests: number;
  error_requests: number;
  hedge_lost_requests: number;
  total_input_tokens: number;
  total_output_tokens: number;
  total_cached_tokens: number;
  total_reasoning_tokens: number;
  total_cost_usd: number;
  hedge_estimated_cost_usd: number;
  avg_latency_ms: number;
  vision_adapter_requests: number;
  dropped_logs: number;
}

export interface TimeSeriesBucket {
  bucket: string;
  requests: number;
  errors: number;
  input_tokens: number;
  output_tokens: number;
  cost_usd: number;
}

export interface TaskGroupSummary {
  task_id: string;
  key_name: string;
  is_estimated: boolean;
  started_at: string;
  ended_at: string;
  request_count: number;
  fallback_count: number;
  error_count: number;
  input_tokens: number;
  output_tokens: number;
  total_cost_usd: number;
  routes: string[];
  models: string[];
}

export interface AlertConfigView {
  webhook_url?: string | null;
  telegram_bot_token_configured: boolean;
  telegram_chat_id?: string | null;
  on_key_disabled: boolean;
  on_budget_warning: boolean;
  on_provider_unhealthy: boolean;
}

export interface AlertConfigInput {
  webhook_url?: string | null;
  telegram_bot_token?: string | null;
  telegram_chat_id?: string | null;
  on_key_disabled: boolean;
  on_budget_warning: boolean;
  on_provider_unhealthy: boolean;
}

export interface MeResponse {
  authenticated: boolean;
  username?: string;
  csrf_token?: string;
  expires_at?: string;
  encryption_enabled: boolean;
  snapshot_version?: number;
}

export class ApiError extends Error {
  status: number;
  code?: string;
  requestId?: string;

  constructor(message: string, status: number, code?: string, requestId?: string) {
    super(message);
    this.status = status;
    this.code = code;
    this.requestId = requestId;
  }
}

let csrfToken = '';
let unauthorizedHandler: (() => void) | null = null;

export function setCsrfToken(tok: string) {
  csrfToken = tok;
}

export function setUnauthorizedHandler(handler: (() => void) | null) {
  unauthorizedHandler = handler;
}

function makeClientRequestId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return `ui-${crypto.randomUUID().slice(0, 12)}`;
  }
  return `ui-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

async function handleFailedResponse(
  res: Response,
  path: string,
  clientRequestId: string,
): Promise<never> {
  const text = await res.text();
  let msg = text;
  let code: string | undefined;
  let bodyRequestId: string | undefined;
  try {
    const j = JSON.parse(text);
    msg = j?.error?.message || j?.message || msg;
    code = j?.error?.code || j?.code;
    bodyRequestId = j?.error?.request_id || j?.request_id;
  } catch {
    msg = text;
  }

  const headerRequestId =
    res.headers.get('x-request-id') || res.headers.get('x-trace-id') || undefined;
  const requestId =
    bodyRequestId || headerRequestId || (res.status >= 500 ? clientRequestId : undefined);

  if (res.status === 401 && path !== '/admin/api/login') {
    csrfToken = '';
    unauthorizedHandler?.();
  }

  let finalMsg = msg || `HTTP ${res.status}`;
  if (res.status >= 500 && requestId && !finalMsg.includes(requestId)) {
    finalMsg = `${finalMsg} (request_id: ${requestId})`;
  }

  throw new ApiError(finalMsg, res.status, code, requestId);
}

export function buildLogQueryString(q: LogQueryParams): string {
  const sp = new URLSearchParams();
  if (q.limit !== undefined) sp.set('limit', String(q.limit));
  if (q.offset !== undefined) sp.set('offset', String(q.offset));
  if (q.key_name?.trim()) sp.set('key_name', q.key_name.trim());
  if (q.route?.trim()) sp.set('route', q.route.trim());
  if (q.provider_id?.trim()) sp.set('provider_id', q.provider_id.trim());
  if (q.outcome?.trim()) sp.set('outcome', q.outcome.trim());
  if (q.since_hours !== undefined && q.since_hours > 0) sp.set('since_hours', String(q.since_hours));
  return sp.toString();
}

async function req<T>(path: string, init: RequestInit = {}): Promise<T> {
  const clientRequestId = makeClientRequestId();
  const headers: Record<string, string> = {
    'x-request-id': clientRequestId,
    ...(init.headers as Record<string, string> | undefined),
  };
  if (init.body && typeof init.body === 'string' && !headers['Content-Type']) {
    headers['Content-Type'] = 'application/json';
  }
  if (init.method && init.method !== 'GET' && csrfToken) {
    headers['x-csrf-token'] = csrfToken;
  }
  const res = await fetch(path, { credentials: 'include', ...init, headers });
  if (!res.ok) {
    await handleFailedResponse(res, path, clientRequestId);
  }
  const ct = res.headers.get('content-type') || '';
  if (ct.includes('application/json')) {
    return (await res.json()) as T;
  }
  return (await res.text()) as unknown as T;
}

async function reqBlob(path: string): Promise<Blob> {
  const clientRequestId = makeClientRequestId();
  const res = await fetch(path, {
    credentials: 'include',
    headers: { 'x-request-id': clientRequestId },
  });
  if (!res.ok) {
    await handleFailedResponse(res, path, clientRequestId);
  }
  return await res.blob();
}

export const api = {
  me: () => req<MeResponse>('/admin/api/me'),
  login: (username: string, password: string) =>
    req<MeResponse>('/admin/api/login', {
      method: 'POST',
      body: JSON.stringify({ username, password }),
    }),
  logout: () => req<{ ok: boolean }>('/admin/api/logout', { method: 'POST' }),

  summary: (hours = 24) => req<UsageSummary>(`/admin/api/summary?since_hours=${hours}`),
  timeseries: (hours = 24) => req<TimeSeriesBucket[]>(`/admin/api/timeseries?since_hours=${hours}`),
  tasks: (hours = 24, limit = 100) =>
    req<TaskGroupSummary[]>(`/admin/api/tasks?since_hours=${hours}&limit=${limit}`),

  logs: (q: LogQueryParams = { limit: 100 }) => {
    const qs = buildLogQueryString(q);
    return req<RequestLogEntry[]>(`/admin/api/logs${qs ? `?${qs}` : ''}`);
  },
  exportLogsCsvUrl: (q: LogQueryParams = {}) => {
    const qs = buildLogQueryString(q);
    return `/admin/api/logs/export.csv${qs ? `?${qs}` : ''}`;
  },
  exportLogsCsv: (q: LogQueryParams = {}) => {
    const qs = buildLogQueryString(q);
    return reqBlob(`/admin/api/logs/export.csv${qs ? `?${qs}` : ''}`);
  },
  downloadBackup: () => reqBlob('/admin/api/db/backup'),
  auditLogs: (action = '', limit = 100) => {
    const sp = new URLSearchParams({ limit: String(limit) });
    if (action.trim()) sp.set('action', action.trim());
    return req<AuditLogEntry[]>(`/admin/api/audit-logs?${sp.toString()}`);
  },

  providers: () => req<ProviderConfig[]>('/admin/api/providers'),
  providerStatus: () => req<ProviderHealthStatus[]>('/admin/api/providers/status'),
  probeAllProviders: () =>
    req<ProviderHealthStatus[]>('/admin/api/providers/health-check', { method: 'POST' }),
  probeProvider: (id: string) =>
    req<ProviderHealthStatus>(`/admin/api/providers/${encodeURIComponent(id)}/health-check`, {
      method: 'POST',
    }),
  fetchProviderModels: (id: string, persist = true) =>
    req<{ provider_id: string; models: string[]; persisted: boolean }>(
      `/admin/api/providers/${encodeURIComponent(id)}/fetch-models`,
      { method: 'POST', body: JSON.stringify({ persist }) },
    ),
  saveProvider: (provider: ProviderConfig, raw_secret?: string, confirm_clear_keys = false) =>
    req<ProviderConfig>('/admin/api/providers', {
      method: 'POST',
      body: JSON.stringify({
        provider,
        raw_secret: raw_secret?.trim() ? raw_secret.trim() : undefined,
        confirm_clear_keys,
      }),
    }),
  deleteProvider: (id: string) =>
    req<{ deleted: boolean }>(`/admin/api/providers/${encodeURIComponent(id)}`, {
      method: 'DELETE',
    }),

  providerKeys: (providerId: string) =>
    req<ProviderKeyView[]>(`/admin/api/providers/${encodeURIComponent(providerId)}/keys`),
  previewProviderKeys: (providerId: string, input: string) =>
    req<BulkKeyPreview>(`/admin/api/providers/${encodeURIComponent(providerId)}/keys/preview`, {
      method: 'POST',
      body: JSON.stringify({ input }),
    }),
  importProviderKeys: (providerId: string, payload: BulkImportPayload) =>
    req<BulkKeyImportResult>(`/admin/api/providers/${encodeURIComponent(providerId)}/keys/import`, {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  bulkProviderKeys: (
    providerId: string,
    key_ids: string[],
    action: 'enable' | 'disable' | 'delete' | 'clear_cooldown',
    reason?: string,
  ) =>
    req<{ affected: number }>(`/admin/api/providers/${encodeURIComponent(providerId)}/keys/bulk`, {
      method: 'POST',
      body: JSON.stringify({ key_ids, action, reason: reason?.trim() || undefined }),
    }),
  updateProviderKey: (providerId: string, keyId: string, patch: ProviderKeyPatch) =>
    req<ProviderKeyView>(
      `/admin/api/providers/${encodeURIComponent(providerId)}/keys/${encodeURIComponent(keyId)}`,
      { method: 'PUT', body: JSON.stringify(patch) },
    ),
  deleteProviderKey: (providerId: string, keyId: string) =>
    req<{ deleted: boolean }>(
      `/admin/api/providers/${encodeURIComponent(providerId)}/keys/${encodeURIComponent(keyId)}`,
      { method: 'DELETE' },
    ),
  testAllProviderKeys: (providerId: string, model?: string) =>
    req<ProviderKeyTestResult[]>(
      `/admin/api/providers/${encodeURIComponent(providerId)}/keys/test`,
      {
        method: 'POST',
        body: JSON.stringify({ model: model?.trim() || undefined }),
      },
    ),
  testSingleProviderKey: (providerId: string, keyId: string, model?: string) =>
    req<ProviderKeyTestResult>(
      `/admin/api/providers/${encodeURIComponent(providerId)}/keys/${encodeURIComponent(keyId)}/test`,
      {
        method: 'POST',
        body: JSON.stringify({ model: model?.trim() || undefined }),
      },
    ),

  routes: () => req<RouteWithWarnings[]>('/admin/api/routes'),
  saveRoute: (route: RouteConfig) =>
    req<RouteWithWarnings>('/admin/api/routes', {
      method: 'POST',
      body: JSON.stringify(route),
    }),
  deleteRoute: (name: string) =>
    req<{ deleted: boolean }>(`/admin/api/routes/${encodeURIComponent(name)}`, {
      method: 'DELETE',
    }),
  simulateRoute: (payload: {
    model: string;
    key_id?: string;
    has_images: boolean;
    session_id?: string;
  }) =>
    req<RouteSimulationResult>('/admin/api/routes/simulate', {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  clearCache: () => req<{ cleared: boolean }>('/admin/api/cache/clear', { method: 'POST' }),

  keys: () => req<ClientKeyRecord[]>('/admin/api/keys'),
  keyBudgets: () => req<ClientBudgetStatus[]>('/admin/api/keys/budgets'),
  createKey: (profile: KeyProfile) =>
    req<CreatedClientKey>('/admin/api/keys', {
      method: 'POST',
      body: JSON.stringify(profile),
    }),
  bulkCreateKeys: (payload: { count: number; name_prefix: string; template: KeyProfile }) =>
    req<CreatedClientKey[]>('/admin/api/keys/bulk-create', {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  updateKeyProfile: (id: string, profile: KeyProfile) =>
    req<KeyProfile>(`/admin/api/keys/${encodeURIComponent(id)}/profile`, {
      method: 'PUT',
      body: JSON.stringify(profile),
    }),
  revokeKey: (id: string) =>
    req<{ revoked: boolean }>(`/admin/api/keys/${encodeURIComponent(id)}/revoke`, {
      method: 'POST',
    }),
  bulkRevokeKeys: (key_ids: string[]) =>
    req<{ revoked: number }>('/admin/api/keys/bulk-revoke', {
      method: 'POST',
      body: JSON.stringify({ key_ids }),
    }),

  prices: () => req<ModelPrice[]>('/admin/api/prices'),
  savePrice: (price: ModelPrice) =>
    req<ModelPrice>('/admin/api/prices', { method: 'POST', body: JSON.stringify(price) }),
  deletePrice: (provider_id: string, model: string) => {
    const sp = new URLSearchParams({ provider_id, model });
    return req<{ deleted: boolean }>(`/admin/api/prices?${sp.toString()}`, {
      method: 'DELETE',
    });
  },

  flags: () => req<ModelFlags[]>('/admin/api/model-flags'),
  saveFlags: (flags: ModelFlags) =>
    req<ModelFlags>('/admin/api/model-flags', { method: 'POST', body: JSON.stringify(flags) }),
  deleteFlags: (provider_id: string, model: string) => {
    const sp = new URLSearchParams({ provider_id, model });
    return req<{ deleted: boolean }>(`/admin/api/model-flags?${sp.toString()}`, {
      method: 'DELETE',
    });
  },

  getAlerts: () => req<AlertConfigView>('/admin/api/settings/alerts'),
  putAlerts: (cfg: AlertConfigInput) =>
    req<AlertConfigView>('/admin/api/settings/alerts', {
      method: 'PUT',
      body: JSON.stringify(cfg),
    }),
  testAlerts: () => req<{ sent: boolean }>('/admin/api/settings/alerts/test', { method: 'POST' }),

  restoreDb: async (bytes: ArrayBuffer) => {
    const clientRequestId = makeClientRequestId();
    const res = await fetch('/admin/api/db/restore', {
      method: 'POST',
      credentials: 'include',
      headers: {
        'Content-Type': 'application/octet-stream',
        'x-request-id': clientRequestId,
        ...(csrfToken ? { 'x-csrf-token': csrfToken } : {}),
      },
      body: bytes,
    });
    if (!res.ok) {
      await handleFailedResponse(res, '/admin/api/db/restore', clientRequestId);
    }
    return (await res.json()) as { restored: boolean; snapshot_version: number };
  },

  exportToml: () => req<string>('/admin/api/config/export'),
  importToml: (toml: string) =>
    req<{ providers: number; routes: number; prices: number; model_flags: number }>(
      '/admin/api/config/import',
      { method: 'POST', body: JSON.stringify({ toml }) },
    ),
};
