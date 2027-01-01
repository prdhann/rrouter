import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { CopyButton } from './ui';

afterEach(() => {
  vi.restoreAllMocks();
});

describe('U-07 CopyButton clipboard verification and manual fallback', () => {
  it('shows Copied only when clipboard write succeeds', async () => {
    const user = userEvent.setup();
    const writeText = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue(undefined);
    const onCopied = vi.fn();

    render(<CopyButton text="rr_live_secret_abc" onCopied={onCopied} />);
    await user.click(screen.getByRole('button', { name: 'Copy' }));

    expect(writeText).toHaveBeenCalledWith('rr_live_secret_abc');
    expect(screen.getByRole('button', { name: 'Copied' })).toBeInTheDocument();
    expect(onCopied).toHaveBeenCalledWith('Copied to clipboard');
  });

  it('never claims Copied when clipboard and execCommand both fail, and selects fallback input', async () => {
    const user = userEvent.setup();
    vi.spyOn(navigator.clipboard, 'writeText').mockRejectedValue(new Error('Permission denied'));
    Object.defineProperty(document, 'execCommand', {
      configurable: true,
      value: vi.fn().mockReturnValue(false),
    });

    const onCopied = vi.fn();
    const secret = 'rr_live_once_only_key_987654';
    render(<CopyButton text={secret} onCopied={onCopied} />);

    await user.click(screen.getByRole('button', { name: 'Copy' }));

    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent(/Clipboard blocked/i);
    });
    expect(screen.queryByRole('button', { name: 'Copied' })).not.toBeInTheDocument();

    const fallbackInput = screen.getByLabelText('Manual copy text') as HTMLInputElement;
    expect(fallbackInput).toHaveValue(secret);
    expect(fallbackInput.selectionStart).toBe(0);
    expect(fallbackInput.selectionEnd).toBe(secret.length);
    expect(onCopied).toHaveBeenCalledWith(
      expect.stringContaining('Clipboard failed'),
    );
  });
});
