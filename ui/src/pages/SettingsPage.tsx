import { useEffect, useRef, useState } from 'react';
import { Bell, Database, Download, FileCode2, LogOut, Send, Upload, X } from 'lucide-react';
import { api, type AlertConfigView } from '../api';
import { Badge, Button, CardHeader, CopyButton, GlassCard, Modal } from '../components/ui';

export function SettingsPage({
  username,
  encryptionEnabled,
  snapshotVersion,
  activeKeyCount,
  onRefresh,
  onLogout,
  notify,
}: {
  username?: string;
  encryptionEnabled: boolean;
  snapshotVersion?: number;
  activeKeyCount: number;
  onRefresh: () => Promise<void>;
  onLogout: () => void;
  notify: (msg: string) => void;
}) {
  const [alertView, setAlertView] = useState<AlertConfigView | null>(null);
  const [webhookUrl, setWebhookUrl] = useState('');
  const [tgToken, setTgToken] = useState('');
  const [tgChatId, setTgChatId] = useState('');
  const [onKeyDisabled, setOnKeyDisabled] = useState(true);
  const [onBudgetWarn, setOnBudgetWarn] = useState(true);
  const [onUnhealthy, setOnUnhealthy] = useState(true);

  const [tomlText, setTomlText] = useState('');
  const [restoreFile, setRestoreFile] = useState<File | null>(null);
  const [confirmRestoreOpen, setConfirmRestoreOpen] = useState(false);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const v = await api.getAlerts();
        if (cancelled) return;
        setAlertView(v);
        setWebhookUrl(v.webhook_url ?? '');
        setTgChatId(v.telegram_chat_id ?? '');
        setOnKeyDisabled(v.on_key_disabled);
        setOnBudgetWarn(v.on_budget_warning);
        setOnUnhealthy(v.on_provider_unhealthy);
      } catch {
        return;
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  const handleSaveAlerts = async () => {
    setBusy(true);
    try {
      const updated = await api.putAlerts({
        webhook_url: webhookUrl.trim() || null,
        telegram_bot_token: tgToken.trim() ? tgToken.trim() : null,
        telegram_chat_id: tgChatId.trim() || null,
        on_key_disabled: onKeyDisabled,
        on_budget_warning: onBudgetWarn,
        on_provider_unhealthy: onUnhealthy,
      });
      setAlertView(updated);
      setTgToken('');
      notify('Alert settings saved');
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to save alert settings');
    } finally {
      setBusy(false);
    }
  };

  const handleClearTelegramToken = async () => {
    setBusy(true);
    try {
      const updated = await api.putAlerts({
        webhook_url: webhookUrl.trim() || null,
        telegram_bot_token: '',
        telegram_chat_id: tgChatId.trim() || null,
        on_key_disabled: onKeyDisabled,
        on_budget_warning: onBudgetWarn,
        on_provider_unhealthy: onUnhealthy,
      });
      setAlertView(updated);
      setTgToken('');
      notify('Telegram bot token removed');
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to remove Telegram token');
    } finally {
      setBusy(false);
    }
  };

  const handleTestAlert = async () => {
    setBusy(true);
    try {
      await api.testAlerts();
      notify('Test alert sent');
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Test alert failed');
    } finally {
      setBusy(false);
    }
  };

  const handleDownloadBackup = async () => {
    setBusy(true);
    try {
      const blob = await api.downloadBackup();
      const objectUrl = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = objectUrl;
      a.download = 'rrouter-backup.db';
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      window.setTimeout(() => URL.revokeObjectURL(objectUrl), 1000);
      notify('SQLite hot backup downloaded');
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Failed to download SQLite backup');
    } finally {
      setBusy(false);
    }
  };

  const handleConfirmRestore = async () => {
    if (!restoreFile) return;
    setBusy(true);
    try {
      const buf = await restoreFile.arrayBuffer();
      const res = await api.restoreDb(buf);
      setConfirmRestoreOpen(false);
      setRestoreFile(null);
      if (fileInputRef.current) fileInputRef.current.value = '';
      notify(`Database restored (snapshot #${res.snapshot_version})`);
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'Database restore failed');
    } finally {
      setBusy(false);
    }
  };

  const handleExportToml = async () => {
    setBusy(true);
    try {
      const text = await api.exportToml();
      setTomlText(text);
      notify('TOML configuration exported (secrets excluded)');
    } catch (err) {
      notify(err instanceof Error ? err.message : 'TOML export failed');
    } finally {
      setBusy(false);
    }
  };

  const handleImportToml = async () => {
    if (!tomlText.trim()) return;
    setBusy(true);
    try {
      const res = await api.importToml(tomlText);
      notify(
        `TOML imported: ${res.providers} providers, ${res.routes} routes, ${res.prices} prices`,
      );
      await onRefresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : 'TOML import failed');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex flex-col gap-4">
      <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
        <GlassCard className="flex flex-col">
          <CardHeader
            title="Alert Notifications"
            subtitle="Send automatic alerts to a Webhook or Telegram Bot (bot token is stored encrypted)"
          />

          <div className="flex flex-col gap-3 flex-1">
            <div>
              <label
                htmlFor="settings-webhook-url"
                className="block text-xs text-[var(--ink-secondary)] mb-1"
              >
                Webhook URL
              </label>
              <input
                id="settings-webhook-url"
                type="url"
                className="gk-input mono"
                placeholder="https://hooks.example.com/rrouter"
                value={webhookUrl}
                onChange={(e) => setWebhookUrl(e.target.value)}
              />
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <div>
                <div className="flex items-center justify-between mb-1">
                  <label
                    htmlFor="settings-tg-token"
                    className="text-xs text-[var(--ink-secondary)]"
                  >
                    Telegram Bot Token
                  </label>
                  {alertView?.telegram_bot_token_configured && (
                    <div className="inline-flex items-center gap-1.5">
                      <Badge tone="ok">Saved</Badge>
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => void handleClearTelegramToken()}
                        className="text-[11px] text-[var(--err)] hover:underline disabled:opacity-50"
                      >
                        Remove Token
                      </button>
                    </div>
                  )}
                </div>
                <input
                  id="settings-tg-token"
                  type="password"
                  className="gk-input mono"
                  placeholder={
                    alertView?.telegram_bot_token_configured
                      ? 'Leave blank to keep existing'
                      : '123456:ABC-DEF...'
                  }
                  value={tgToken}
                  onChange={(e) => setTgToken(e.target.value)}
                />
              </div>
              <div>
                <label
                  htmlFor="settings-tg-chat"
                  className="block text-xs text-[var(--ink-secondary)] mb-1"
                >
                  Telegram Chat ID
                </label>
                <input
                  id="settings-tg-chat"
                  className="gk-input mono"
                  placeholder="-100123456789"
                  value={tgChatId}
                  onChange={(e) => setTgChatId(e.target.value)}
                />
              </div>
            </div>

            <div className="flex flex-col gap-2.5 pt-1 text-xs text-[var(--ink)]">
              <label className="inline-flex items-center gap-2.5 cursor-pointer">
                <input
                  type="checkbox"
                  checked={onKeyDisabled}
                  onChange={(e) => setOnKeyDisabled(e.target.checked)}
                />
                Alert when a provider key is auto-disabled (HTTP 401/403)
              </label>
              <label className="inline-flex items-center gap-2.5 cursor-pointer">
                <input
                  type="checkbox"
                  checked={onBudgetWarn}
                  onChange={(e) => setOnBudgetWarn(e.target.checked)}
                />
                Alert when a client key reaches 80% / 100% quota
              </label>
              <label className="inline-flex items-center gap-2.5 cursor-pointer">
                <input
                  type="checkbox"
                  checked={onUnhealthy}
                  onChange={(e) => setOnUnhealthy(e.target.checked)}
                />
                Alert on upstream provider failures
              </label>
            </div>
          </div>

          <div className="mt-4 pt-3.5 border-t border-[var(--line)] flex items-center justify-end gap-2">
            <Button size="sm" disabled={busy} onClick={handleTestAlert}>
              <Send className="w-3.5 h-3.5" aria-hidden="true" />
              Test Alert
            </Button>
            <Button size="sm" variant="primary" disabled={busy} onClick={handleSaveAlerts}>
              <Bell className="w-3.5 h-3.5" aria-hidden="true" />
              Save Alerts
            </Button>
          </div>
        </GlassCard>

        <GlassCard className="flex flex-col">
          <CardHeader
            title="SQLite Hot Backup & Live Restore"
            subtitle="Online backup via VACUUM INTO and atomic live restore without restarting the gateway"
            action={
              <Button
                size="sm"
                variant="primary"
                disabled={busy}
                onClick={() => void handleDownloadBackup()}
              >
                <Download className="w-3.5 h-3.5" aria-hidden="true" />
                Download Backup (.db)
              </Button>
            }
          />

          <div className="flex flex-col gap-3 flex-1">
            <p className="text-xs text-[var(--ink-secondary)] m-0 leading-relaxed">
              Select a SQLite backup file (<code className="mono text-[var(--ink)]">.db</code>) to
              restore all providers, encrypted key pools, routes, client keys, and logs live.
            </p>
            <div className="gk-file-picker">
              <input
                id="settings-restore-file"
                ref={fileInputRef}
                type="file"
                accept=".db,.sqlite,.sqlite3,application/octet-stream"
                onChange={(e) => setRestoreFile(e.target.files?.[0] ?? null)}
                className="sr-only"
              />
              <div className="flex items-center gap-2.5 min-w-0 flex-1">
                <label htmlFor="settings-restore-file" className="gk-btn gk-btn-sm shrink-0">
                  <Upload className="w-3.5 h-3.5" aria-hidden="true" />
                  Choose File (.db)
                </label>
                <span className="mono text-xs truncate text-[var(--ink-secondary)]">
                  {restoreFile ? restoreFile.name : 'No file selected'}
                </span>
              </div>
              {restoreFile && (
                <button
                  type="button"
                  aria-label="Clear selected backup file"
                  onClick={() => {
                    setRestoreFile(null);
                    if (fileInputRef.current) fileInputRef.current.value = '';
                  }}
                  className="gk-btn gk-btn-icon !w-7 !h-7 !min-h-7 shrink-0"
                >
                  <X className="w-3.5 h-3.5" aria-hidden="true" />
                </button>
              )}
            </div>
            <div className="flex justify-end">
              <Button
                size="sm"
                variant="danger"
                disabled={busy || !restoreFile}
                onClick={() => setConfirmRestoreOpen(true)}
              >
                <Database className="w-3.5 h-3.5" aria-hidden="true" />
                Restore Database
              </Button>
            </div>
          </div>

          <div className="mt-4 pt-3.5 border-t border-[var(--line)] flex items-center justify-between gap-2 flex-wrap text-xs text-[var(--ink-secondary)]">
            <div className="flex items-center gap-2 flex-wrap">
              <span>
                Admin: <strong className="text-[var(--ink)]">{username || 'admin'}</strong>
              </span>
              <Badge tone={encryptionEnabled ? 'ok' : 'warn'}>
                {encryptionEnabled ? 'Encryption Active (AES-GCM)' : 'No Master Key'}
              </Badge>
              <Badge tone="neu">snap #{snapshotVersion ?? 1}</Badge>
              <Badge tone="neu">
                {activeKeyCount} active {activeKeyCount === 1 ? 'key' : 'keys'}
              </Badge>
            </div>
            <Button size="sm" variant="danger" onClick={onLogout}>
              <LogOut className="w-3.5 h-3.5" aria-hidden="true" />
              Sign Out
            </Button>
          </div>
        </GlassCard>
      </div>

      <GlassCard>
        <CardHeader
          title="Export / Import TOML Configuration"
          subtitle="Portable export for providers, routes, prices, and model flags (never exports raw or encrypted secrets)"
          action={
            <>
              <Button size="sm" disabled={busy} onClick={handleExportToml}>
                <FileCode2 className="w-3.5 h-3.5" />
                Load Export TOML
              </Button>
              {tomlText && <CopyButton text={tomlText} label="Copy TOML" onCopied={notify} />}
              <Button
                size="sm"
                variant="primary"
                disabled={busy || !tomlText.trim()}
                onClick={handleImportToml}
              >
                <Upload className="w-3.5 h-3.5" />
                Import TOML
              </Button>
            </>
          }
        />

        <label htmlFor="settings-toml-text" className="sr-only">
          TOML Configuration
        </label>
        <textarea
          id="settings-toml-text"
          rows={8}
          className="gk-input mono text-xs"
          placeholder="Click 'Load Export TOML' to inspect the current configuration, or paste TOML here and click 'Import TOML'..."
          value={tomlText}
          onChange={(e) => setTomlText(e.target.value)}
        />
      </GlassCard>

      <Modal
        open={confirmRestoreOpen}
        title="Confirm Live SQLite Restore"
        onClose={() => setConfirmRestoreOpen(false)}
      >
        <p className="text-xs text-[#9ca3af] leading-relaxed mt-0">
          All active data will be atomically replaced by{' '}
          <strong className="mono text-[#f3f4f6]">{restoreFile?.name}</strong>. Ensure{' '}
          <code className="mono">RROUTER_MASTER_KEY</code> matches the key used when this backup was
          created.
        </p>
        <div className="flex justify-end gap-2 mt-4">
          <Button onClick={() => setConfirmRestoreOpen(false)}>Cancel</Button>
          <Button variant="danger" disabled={busy} onClick={handleConfirmRestore}>
            {busy ? 'Restoring...' : 'Restore Now'}
          </Button>
        </div>
      </Modal>
    </div>
  );
}
