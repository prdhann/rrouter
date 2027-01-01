import { useState, type FormEvent } from 'react';
import { Lock } from 'lucide-react';
import { ApiError, api, type MeResponse } from '../api';
import { AmbientStage } from '../components/AmbientStage';
import { Button, GlassCard } from '../components/ui';

export function LoginPage({
  notice,
  onSuccess,
}: {
  encryptionEnabled?: boolean;
  notice?: string | null;
  onSuccess: (me: MeResponse) => void;
}) {
  const [username, setUsername] = useState('admin');
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [rateLimited, setRateLimited] = useState(false);

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (!password.trim()) return;
    setBusy(true);
    setError(null);
    setRateLimited(false);
    try {
      const me = await api.login(username.trim() || 'admin', password);
      onSuccess(me);
    } catch (err) {
      if (err instanceof ApiError && err.status === 429) {
        setRateLimited(true);
        setError(
          'Too many failed attempts from this IP. Wait 60 seconds before trying again.',
        );
      } else {
        setError(err instanceof Error ? err.message : 'Sign-in failed');
      }
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="min-h-screen flex items-center justify-center p-4 relative">
      <AmbientStage />
      <main className="w-full max-w-md relative z-10">
        <GlassCard className="p-6">
          <div className="flex items-center gap-3.5 mb-5 pb-4 border-b border-[var(--line)]">
            <img
              src="/ui/app-icon.svg"
              alt=""
              width={40}
              height={40}
              className="w-10 h-10 rounded-[11px] shrink-0"
            />
            <div>
              <h1 className="text-[16px] font-semibold text-[var(--ink)] m-0">rrouter Admin</h1>
              <p className="mono text-[11px] text-[var(--ink-muted)] mt-0.5 mb-0">
                AI Gateway · v0.7
              </p>
            </div>
          </div>

          {notice && (
            <div
              role="alert"
              className="mb-4 px-3.5 py-2.5 rounded-xl text-xs border border-[var(--warn-border)] bg-[var(--warn-bg)] text-[var(--warn)]"
            >
              {notice}
            </div>
          )}

          <form onSubmit={(e) => void handleSubmit(e)} className="flex flex-col gap-3.5">
            <div>
              <label
                className="block text-xs font-medium text-[var(--ink-secondary)] mb-1.5"
                htmlFor="login-user"
              >
                Username
              </label>
              <input
                id="login-user"
                type="text"
                autoComplete="username"
                value={username}
                onChange={(e) => setUsername(e.target.value)}
                className="gk-input"
              />
            </div>

            <div>
              <label
                className="block text-xs font-medium text-[var(--ink-secondary)] mb-1.5"
                htmlFor="login-pass"
              >
                Admin Password
              </label>
              <input
                id="login-pass"
                type="password"
                autoComplete="current-password"
                placeholder="Enter admin password"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                className="gk-input"
                autoFocus
              />
            </div>

            {error && (
              <div
                role="alert"
                className={`px-3.5 py-2.5 rounded-xl text-xs border ${
                  rateLimited
                    ? 'bg-[var(--warn-bg)] border-[var(--warn-border)] text-[var(--warn)]'
                    : 'bg-[var(--err-bg)] border-[var(--err-border)] text-[var(--err)]'
                }`}
              >
                {error}
              </div>
            )}

            <Button
              type="submit"
              variant="primary"
              disabled={busy || !password.trim()}
              className="mt-1"
            >
              <Lock className="w-3.5 h-3.5" aria-hidden="true" />
              {busy ? 'Verifying...' : 'Sign In'}
            </Button>
          </form>
        </GlassCard>
      </main>
    </div>
  );
}
