import { useState } from 'react';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import axe from 'axe-core';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { RequestLogEntry } from './api';
import { TraceDrawer } from './components/TraceDrawer';
import { Button, Modal } from './components/ui';
import { CliToolsPage } from './pages/CliToolsPage';
import { EndpointKeysPage } from './pages/EndpointKeysPage';
import { LoginPage } from './pages/LoginPage';
import { OverviewPage } from './pages/OverviewPage';
import { SettingsPage } from './pages/SettingsPage';

async function assertNoSeriousAxeViolations(container: HTMLElement) {
  const results = await axe.run(container, {
    rules: {
      // jsdom does not compute real CSS colors
      'color-contrast': { enabled: false },
    },
  });
  const serious = results.violations.filter(
    (v) => v.impact === 'serious' || v.impact === 'critical',
  );
  if (serious.length > 0) {
    const summary = serious
      .map((v) => `${v.id} (${v.impact}): ${v.help} -> ${v.nodes.map((n) => n.html).join('; ')}`)
      .join('\n');
    throw new Error(`Serious/critical axe violations found:\n${summary}`);
  }
}

function ModalHarness() {
  const [open, setOpen] = useState(false);
  const [text, setText] = useState('');
  return (
    <div>
      <button type="button" onClick={() => setOpen(true)}>
        Buka Modal Uji
      </button>
      <Modal open={open} title="Dialog Uji Fokus" onClose={() => setOpen(false)}>
        <div className="flex flex-col gap-3">
          <label htmlFor="modal-test-input">Nama Uji</label>
          <input
            id="modal-test-input"
            type="text"
            value={text}
            onChange={(e) => setText(e.target.value)}
          />
          <Button onClick={() => setOpen(false)}>Konfirmasi</Button>
        </div>
      </Modal>
    </div>
  );
}

function DrawerHarness() {
  const [entry, setEntry] = useState<RequestLogEntry | null>(null);
  const sample: RequestLogEntry = {
    id: 'req_trace_123',
    timestamp: new Date().toISOString(),
    key_name: 'dev-cli',
    client_format: 'openai_chat',
    endpoint: '/v1/chat/completions',
    route: 'coding-agent',
    provider_id: 'openai',
    model: 'gpt-4o',
    status_code: 200,
    outcome: 'ok',
    attempts: 1,
    latency_ms: 312,
    ttfb_ms: 120,
    input_tokens: 400,
    output_tokens: 150,
    estimated_cost_usd: 0.004,
    vision_adapter_used: false,
  };
  return (
    <div>
      <button type="button" onClick={() => setEntry(sample)}>
        Buka Trace Drawer
      </button>
      <TraceDrawer entry={entry} onClose={() => setEntry(null)} notify={vi.fn()} />
    </div>
  );
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe('U-05 Accessibility: focus trap, Esc, restore focus, labels, and axe audit', () => {
  it('traps Tab and Shift+Tab inside Modal, closes on Esc, and restores focus to trigger', async () => {
    const user = userEvent.setup();
    render(<ModalHarness />);

    const trigger = screen.getByRole('button', { name: 'Buka Modal Uji' });
    trigger.focus();
    await user.click(trigger);

    const closeBtn = await screen.findByRole('button', { name: 'Close dialog' });
    const input = screen.getByLabelText('Nama Uji');
    const confirmBtn = screen.getByRole('button', { name: 'Konfirmasi' });

    // Initial focus moves inside dialog (first focusable = closeBtn)
    expect(document.activeElement).toBe(closeBtn);

    // Tab cycles through closeBtn -> input -> confirmBtn -> wraps back to closeBtn
    await user.tab();
    expect(document.activeElement).toBe(input);
    await user.tab();
    expect(document.activeElement).toBe(confirmBtn);
    await user.tab();
    expect(document.activeElement).toBe(closeBtn);

    // Shift+Tab from first wraps back to last
    await user.tab({ shift: true });
    expect(document.activeElement).toBe(confirmBtn);

    // Escape closes and restores focus to trigger button
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    });
    expect(document.activeElement).toBe(trigger);
  });

  it('keeps focus inside controlled input while typing and backspacing across parent re-renders', async () => {
    const user = userEvent.setup();
    render(<ModalHarness />);

    await user.click(screen.getByRole('button', { name: 'Buka Modal Uji' }));
    const input = (await screen.findByLabelText('Nama Uji')) as HTMLInputElement;

    await user.click(input);
    expect(document.activeElement).toBe(input);

    await user.type(input, 'ollama');
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe('ollama');

    await user.keyboard('{Backspace}{Backspace}');
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe('olla');

    // Escape still calls the latest onClose callback
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    });
  });

  it('traps focus in TraceDrawer, closes on Esc, and restores focus to opener', async () => {
    const user = userEvent.setup();
    const { container } = render(<DrawerHarness />);

    const trigger = screen.getByRole('button', { name: 'Buka Trace Drawer' });
    trigger.focus();
    await user.click(trigger);

    const closeBtn = await screen.findByRole('button', { name: 'Close trace drawer' });
    expect(document.activeElement).toBe(closeBtn);

    await assertNoSeriousAxeViolations(container);

    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    });
    expect(document.activeElement).toBe(trigger);
  });

  it('passes axe audit with zero serious/critical violations on LoginPage, OverviewPage, CliToolsPage, EndpointKeysPage, and SettingsPage', async () => {
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockResolvedValue(
      new Response(
        JSON.stringify({
          webhook_url: 'https://hooks.example.com/test',
          telegram_bot_token_configured: false,
          telegram_chat_id: null,
          on_key_disabled: true,
          on_budget_warning: true,
          on_provider_unhealthy: true,
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      ),
    );

    const login = render(<LoginPage encryptionEnabled={true} onSuccess={vi.fn()} />);
    await assertNoSeriousAxeViolations(login.container);
    login.unmount();

    const overview = render(
      <main>
        <h1>Gateway Overview</h1>
        <OverviewPage
          summary={null}
          providers={[]}
          statuses={[]}
          clientKeys={[]}
          recentLogs={[]}
          loadingLogs={false}
          onSelectLog={vi.fn()}
          onNavigate={vi.fn()}
        />
      </main>,
    );
    await assertNoSeriousAxeViolations(overview.container);
    overview.unmount();

    const cli = render(
      <main>
        <h1>CLI Tools</h1>
        <CliToolsPage routes={[]} notify={vi.fn()} />
      </main>,
    );
    await assertNoSeriousAxeViolations(cli.container);
    cli.unmount();

    const user = userEvent.setup();
    const keys = render(
      <main>
        <h1>Endpoint Keys</h1>
        <EndpointKeysPage
          keys={[]}
          budgets={[]}
          routes={[]}
          onRefresh={vi.fn().mockResolvedValue(undefined)}
          notify={vi.fn()}
        />
      </main>,
    );
    await user.click(screen.getByRole('button', { name: /Create Key/i }));
    await screen.findByRole('dialog', { name: 'Create Client Key' });
    await assertNoSeriousAxeViolations(keys.container);
    keys.unmount();

    const settings = render(
      <main>
        <h1>Settings</h1>
        <SettingsPage
          username="admin"
          encryptionEnabled={true}
          snapshotVersion={1}
          activeKeyCount={0}
          onRefresh={vi.fn().mockResolvedValue(undefined)}
          onLogout={vi.fn()}
          notify={vi.fn()}
        />
      </main>,
    );
    await waitFor(() => {
      expect(fetchSpy).toHaveBeenCalled();
      expect(screen.getByLabelText('Webhook URL')).toHaveValue('https://hooks.example.com/test');
    });
    await assertNoSeriousAxeViolations(settings.container);
    settings.unmount();
  });
});
