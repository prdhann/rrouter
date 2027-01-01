import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { RouteWithWarnings } from '../api';
import { CliToolsPage, PLACEHOLDER_KEY } from './CliToolsPage';

const sampleRoutes: RouteWithWarnings[] = [
  {
    route: {
      name: 'coding-agent',
      description: 'Main coding route',
      targets: [{ provider_id: 'openai', model: 'gpt-4o', weight: 1, tier: 1 }],
      pick: 'ordered',
      tries: 2,
      retry_count: 1,
      retry_backoff_ms: 200,
      vision_adapter: {
        enabled: false,
        mode: 'describe',
        vision_targets: [],
        cache_ttl_secs: 3600,
      },
      sticky_session: false,
      sticky_ttl_secs: 300,
      enabled: true,
    },
    vision_warnings: [],
  },
];

afterEach(() => {
  vi.restoreAllMocks();
});

describe('U-02 CliToolsPage explicit placeholder and freshly created raw key', () => {
  it('uses <YOUR_RROUTER_KEY> placeholder by default and never embeds truncated prefixes', async () => {
    const user = userEvent.setup();
    const writeText = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue(undefined);

    render(<CliToolsPage routes={sampleRoutes} notify={vi.fn()} />);

    const codeBlocks = document.querySelectorAll('pre');
    expect(codeBlocks.length).toBeGreaterThanOrEqual(4);
    codeBlocks.forEach((pre) => {
      expect(pre.textContent).toContain(PLACEHOLDER_KEY);
      expect(pre.textContent).not.toContain('rr_live_');
    });

    const copyButtons = screen.getAllByRole('button', { name: 'Copy' });
    await user.click(copyButtons[0]);
    expect(writeText).toHaveBeenCalledTimes(1);
    expect(writeText.mock.calls[0][0]).toContain(PLACEHOLDER_KEY);
    expect(writeText.mock.calls[0][0]).not.toMatch(/rr_live_[a-zA-Z0-9]+\.\.\./);
  });

  it('allows using a freshly created raw key from the current session and switching back to placeholder', async () => {
    const user = userEvent.setup();
    const rawKey = 'rr_live_full_fresh_secret_123456';
    render(
      <CliToolsPage
        routes={sampleRoutes}
        recentRawKey={{ name: 'dev-local', rawKey }}
        onClearRecentRawKey={vi.fn()}
        notify={vi.fn()}
      />,
    );

    const codeBlocks = document.querySelectorAll('pre');
    expect(codeBlocks[0].textContent).toContain(rawKey);

    await user.click(screen.getByRole('button', { name: 'Use placeholder' }));
    expect(document.querySelectorAll('pre')[0].textContent).toContain(PLACEHOLDER_KEY);
    expect(document.querySelectorAll('pre')[0].textContent).not.toContain(rawKey);
  });
});
