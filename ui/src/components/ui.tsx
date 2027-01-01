import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type ButtonHTMLAttributes,
  type KeyboardEvent,
  type ReactNode,
} from 'react';
import { createPortal } from 'react-dom';
import { AnimatePresence, motion } from 'motion/react';
import { AlertTriangle, Check, ChevronDown, Copy, X } from 'lucide-react';
import { useFocusTrap } from '../hooks/useFocusTrap';

export function GlassCard({
  children,
  className = '',
  interactive = false,
}: {
  children: ReactNode;
  className?: string;
  interactive?: boolean;
}) {
  return (
    <section
      className={`gk-card ${interactive ? 'gk-card-interactive' : ''} p-5 min-w-0 ${className}`}
    >
      {children}
    </section>
  );
}

export function CardHeader({
  title,
  subtitle,
  action,
}: {
  title: string;
  subtitle?: string;
  action?: ReactNode;
}) {
  return (
    <div className="flex items-start justify-between gap-3 flex-wrap mb-4 pb-3 border-b border-[var(--line)]">
      <div className="min-w-0">
        <h2 className="text-[14.5px] font-medium tracking-tight text-[var(--ink)] m-0">{title}</h2>
        {subtitle && <p className="text-xs text-[var(--ink-muted)] mt-1 mb-0">{subtitle}</p>}
      </div>
      {action && <div className="flex items-center gap-2 flex-wrap">{action}</div>}
    </div>
  );
}

export function Button({
  variant = 'default',
  size = 'md',
  className = '',
  children,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: 'default' | 'primary' | 'danger';
  size?: 'md' | 'sm';
}) {
  const vClass =
    variant === 'primary'
      ? 'gk-btn-primary'
      : variant === 'danger'
        ? 'gk-btn-danger'
        : '';
  const sClass = size === 'sm' ? 'gk-btn-sm' : '';
  return (
    <button type="button" className={`gk-btn ${vClass} ${sClass} ${className}`} {...rest}>
      {children}
    </button>
  );
}

export function Badge({
  tone = 'neu',
  children,
  title,
}: {
  tone?: 'ok' | 'warn' | 'err' | 'neu';
  children: ReactNode;
  title?: string;
}) {
  const tClass =
    tone === 'ok'
      ? 'gk-b-ok'
      : tone === 'warn'
        ? 'gk-b-warn'
        : tone === 'err'
          ? 'gk-b-err'
          : 'gk-b-neu';
  return (
    <span className={`gk-badge ${tClass}`} title={title}>
      {children}
    </span>
  );
}

export function SegmentedControl<T extends string>({
  options,
  value,
  onChange,
  ariaLabel,
}: {
  options: Array<{ value: T; label: string }>;
  value: T;
  onChange: (next: T) => void;
  ariaLabel?: string;
}) {
  return (
    <div className="gk-seg" role="group" aria-label={ariaLabel}>
      {options.map((opt) => (
        <button
          key={opt.value}
          type="button"
          aria-pressed={value === opt.value}
          onClick={() => onChange(opt.value)}
        >
          {opt.label}
        </button>
      ))}
    </div>
  );
}

export function ProgressBar({
  used,
  limit,
  label,
  valueText,
}: {
  used: number;
  limit: number;
  label: string;
  valueText: string;
}) {
  const pct = limit > 0 ? Math.min(100, (used / limit) * 100) : 0;
  const rawPct = limit > 0 ? (used / limit) * 100 : 0;
  const color =
    rawPct >= 100 ? 'var(--err)' : rawPct >= 80 ? 'var(--warn)' : 'var(--accent)';
  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex items-baseline justify-between gap-2 text-xs">
        <span className="text-[var(--ink)] font-medium truncate">{label}</span>
        <span className="mono" style={{ color }}>
          {valueText}
        </span>
      </div>
      <div className="gk-prog-track">
        <div
          className="gk-prog-fill"
          style={{ width: `${pct.toFixed(1)}%`, background: color }}
        />
      </div>
    </div>
  );
}

export function CopyButton({
  text,
  label = 'Copy',
  size = 'sm',
  variant = 'default',
  onCopied,
}: {
  text: string;
  label?: string;
  size?: 'md' | 'sm';
  variant?: 'default' | 'primary';
  onCopied?: (msg: string) => void;
}) {
  const [status, setStatus] = useState<'idle' | 'copied' | 'failed'>('idle');
  const fallbackInputRef = useRef<HTMLInputElement | null>(null);
  const timerRef = useRef<number>(0);

  useEffect(() => {
    return () => window.clearTimeout(timerRef.current);
  }, []);

  useEffect(() => {
    if (status === 'failed' && fallbackInputRef.current) {
      fallbackInputRef.current.focus();
      fallbackInputRef.current.select();
    }
  }, [status]);

  const tryExecCommandCopy = (value: string): boolean => {
    try {
      const ta = document.createElement('textarea');
      ta.value = value;
      ta.setAttribute('readonly', '');
      ta.style.position = 'fixed';
      ta.style.opacity = '0';
      document.body.appendChild(ta);
      ta.focus();
      ta.select();
      const ok = typeof document.execCommand === 'function' ? document.execCommand('copy') : false;
      document.body.removeChild(ta);
      return Boolean(ok);
    } catch {
      return false;
    }
  };

  const handleCopy = async () => {
    window.clearTimeout(timerRef.current);
    let succeeded = false;
    try {
      if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
        await navigator.clipboard.writeText(text);
        succeeded = true;
      }
    } catch {
      succeeded = false;
    }

    if (!succeeded) {
      succeeded = tryExecCommandCopy(text);
    }

    if (succeeded) {
      setStatus('copied');
      onCopied?.('Copied to clipboard');
      timerRef.current = window.setTimeout(() => setStatus('idle'), 1800);
    } else {
      setStatus('failed');
      onCopied?.('Clipboard failed. Copy the selected text manually.');
    }
  };

  return (
    <div className="inline-flex flex-col items-end gap-1.5 max-w-full">
      <Button size={size} variant={variant} onClick={() => void handleCopy()}>
        {status === 'copied' ? (
          <Check className="w-3.5 h-3.5 text-[var(--ok)]" aria-hidden="true" />
        ) : status === 'failed' ? (
          <AlertTriangle className="w-3.5 h-3.5 text-[var(--warn)]" aria-hidden="true" />
        ) : (
          <Copy className="w-3.5 h-3.5" aria-hidden="true" />
        )}
        {status === 'copied' ? 'Copied' : status === 'failed' ? 'Manual Copy' : label}
      </Button>

      {status === 'failed' && (
        <div
          role="alert"
          className="flex flex-col gap-1 p-2 rounded-xl border border-[var(--warn-border)] bg-[var(--warn-bg)] text-[11px] text-[var(--warn)] w-full min-w-[210px] max-w-sm"
        >
          <span>Clipboard blocked. Copy manually (Ctrl+C):</span>
          <input
            ref={fallbackInputRef}
            type="text"
            readOnly
            aria-label="Manual copy text"
            value={text}
            onFocus={(e) => e.currentTarget.select()}
            onClick={(e) => e.currentTarget.select()}
            className="gk-input mono text-[11px] !min-h-[30px] !py-1 text-[var(--ink)]"
          />
        </div>
      )}
    </div>
  );
}

export function Modal({
  open,
  title,
  onClose,
  children,
  maxWidth = 'max-w-xl',
}: {
  open: boolean;
  title: string;
  onClose: () => void;
  children: ReactNode;
  maxWidth?: string;
}) {
  const dialogRef = useRef<HTMLDivElement | null>(null);
  useFocusTrap(dialogRef, open, onClose);

  return (
    <AnimatePresence>
      {open && (
        <motion.div
          key="modal-backdrop"
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          transition={{ duration: 0.18 }}
          className="fixed inset-0 z-50 flex items-center justify-center p-4"
          style={{ background: 'var(--scrim)', backdropFilter: 'blur(8px)' }}
          onClick={(e) => {
            if (e.target === e.currentTarget) onClose();
          }}
        >
          <motion.div
            ref={dialogRef}
            tabIndex={-1}
            key="modal-surface"
            role="dialog"
            aria-modal="true"
            aria-label={title}
            initial={{ opacity: 0, scale: 0.96, y: 10 }}
            animate={{ opacity: 1, scale: 1, y: 0 }}
            exit={{ opacity: 0, scale: 0.96, y: 10 }}
            transition={{ type: 'spring', stiffness: 420, damping: 32 }}
            className={`gk-modal w-full ${maxWidth} max-h-[88vh] flex flex-col overflow-hidden`}
          >
            <div className="flex items-center justify-between px-5 py-4 border-b border-[var(--line)]">
              <h3 className="text-[15px] font-medium tracking-tight text-[var(--ink)] m-0">
                {title}
              </h3>
              <button
                type="button"
                onClick={onClose}
                aria-label="Close dialog"
                title="Close (Esc)"
                className="gk-btn gk-btn-icon !w-8 !h-8 !min-h-8"
              >
                <X className="w-4 h-4" aria-hidden="true" />
              </button>
            </div>
            <div className="p-5 overflow-y-auto">{children}</div>
          </motion.div>
        </motion.div>
      )}
    </AnimatePresence>
  );
}

export interface SelectOption {
  value: string;
  label: string;
  disabled?: boolean;
}

export function Select({
  id,
  value,
  onChange,
  options,
  ariaLabel,
  placeholder = 'Select...',
  disabled = false,
  className = '',
}: {
  id?: string;
  value: string;
  onChange: (next: string) => void;
  options: SelectOption[];
  ariaLabel?: string;
  placeholder?: string;
  disabled?: boolean;
  className?: string;
}) {
  const [open, setOpen] = useState(false);
  const [highlightIdx, setHighlightIdx] = useState(0);
  const [menuStyle, setMenuStyle] = useState<{
    top: number;
    left: number;
    width: number;
  }>({ top: 0, left: 0, width: 180 });
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const listboxId = useId();

  const selectedOption = options.find((o) => o.value === value);

  const updatePosition = useCallback(() => {
    const el = triggerRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const estHeight = Math.min(260, Math.max(48, options.length * 36 + 12));
    const spaceBelow = window.innerHeight - rect.bottom - 8;
    const openUp = spaceBelow < estHeight && rect.top > estHeight;
    const top = openUp ? Math.max(8, rect.top - estHeight - 6) : rect.bottom + 6;
    const maxWidth = Math.min(window.innerWidth - 16, Math.max(rect.width, 160));
    const left = Math.max(8, Math.min(rect.left, window.innerWidth - maxWidth - 8));
    setMenuStyle({ top, left, width: maxWidth });
  }, [options.length]);

  useLayoutEffect(() => {
    if (!open) return;
    updatePosition();
  }, [open, updatePosition]);

  useEffect(() => {
    if (!open) return;
    const onResizeOrScroll = () => updatePosition();
    const onPointerDown = (ev: MouseEvent) => {
      const target = ev.target as Node | null;
      if (
        target &&
        !triggerRef.current?.contains(target) &&
        !menuRef.current?.contains(target)
      ) {
        setOpen(false);
      }
    };
    const onCaptureKeyDown = (ev: globalThis.KeyboardEvent) => {
      if (ev.key === 'Escape') {
        ev.preventDefault();
        ev.stopPropagation();
        setOpen(false);
        triggerRef.current?.focus();
      }
    };
    window.addEventListener('resize', onResizeOrScroll);
    window.addEventListener('scroll', onResizeOrScroll, true);
    document.addEventListener('mousedown', onPointerDown);
    document.addEventListener('keydown', onCaptureKeyDown, true);
    return () => {
      window.removeEventListener('resize', onResizeOrScroll);
      window.removeEventListener('scroll', onResizeOrScroll, true);
      document.removeEventListener('mousedown', onPointerDown);
      document.removeEventListener('keydown', onCaptureKeyDown, true);
    };
  }, [open, updatePosition]);

  const openMenu = (preferredIdx?: number) => {
    if (disabled || options.length === 0) return;
    const currentIdx = options.findIndex((o) => o.value === value && !o.disabled);
    const firstEnabled = options.findIndex((o) => !o.disabled);
    setHighlightIdx(
      preferredIdx !== undefined
        ? preferredIdx
        : currentIdx >= 0
          ? currentIdx
          : Math.max(0, firstEnabled),
    );
    setOpen(true);
  };

  const moveHighlight = (delta: number) => {
    if (options.length === 0) return;
    let next = highlightIdx;
    for (let step = 0; step < options.length; step++) {
      next = (next + delta + options.length) % options.length;
      if (!options[next]?.disabled) {
        setHighlightIdx(next);
        return;
      }
    }
  };

  const selectIndex = (idx: number) => {
    const opt = options[idx];
    if (!opt || opt.disabled) return;
    onChange(opt.value);
    setOpen(false);
    triggerRef.current?.focus();
  };

  const handleTriggerKeyDown = (ev: KeyboardEvent<HTMLButtonElement>) => {
    if (disabled) return;
    if (!open) {
      if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp' || ev.key === 'Enter' || ev.key === ' ') {
        ev.preventDefault();
        openMenu();
      }
      return;
    }
    if (ev.key === 'ArrowDown') {
      ev.preventDefault();
      moveHighlight(1);
    } else if (ev.key === 'ArrowUp') {
      ev.preventDefault();
      moveHighlight(-1);
    } else if (ev.key === 'Home') {
      ev.preventDefault();
      const first = options.findIndex((o) => !o.disabled);
      if (first >= 0) setHighlightIdx(first);
    } else if (ev.key === 'End') {
      ev.preventDefault();
      for (let i = options.length - 1; i >= 0; i--) {
        if (!options[i].disabled) {
          setHighlightIdx(i);
          break;
        }
      }
    } else if (ev.key === 'Enter' || ev.key === ' ') {
      ev.preventDefault();
      selectIndex(highlightIdx);
    } else if (ev.key === 'Tab') {
      setOpen(false);
    }
  };

  return (
    <>
      <button
        ref={triggerRef}
        id={id}
        type="button"
        role="combobox"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listboxId : undefined}
        aria-label={ariaLabel}
        disabled={disabled}
        onClick={() => (open ? setOpen(false) : openMenu())}
        onKeyDown={handleTriggerKeyDown}
        className={`gk-select-trigger ${className}`}
      >
        <span className={`truncate ${selectedOption ? 'text-[var(--ink)]' : 'text-[var(--ink-muted)]'}`}>
          {selectedOption ? selectedOption.label : placeholder}
        </span>
        <ChevronDown
          className={`w-3.5 h-3.5 shrink-0 text-[var(--ink-muted)] transition-transform duration-150 ${
            open ? 'rotate-180 text-[var(--accent)]' : ''
          }`}
          aria-hidden="true"
        />
      </button>

      {open &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={menuRef}
            id={listboxId}
            role="listbox"
            aria-label={ariaLabel || placeholder}
            className="gk-select-menu"
            style={{
              top: menuStyle.top,
              left: menuStyle.left,
              width: menuStyle.width,
            }}
          >
            {options.map((opt, idx) => {
              const selected = opt.value === value;
              return (
                <button
                  key={`${opt.value}-${idx}`}
                  type="button"
                  role="option"
                  aria-selected={selected}
                  aria-disabled={opt.disabled || undefined}
                  data-highlighted={idx === highlightIdx ? 'true' : undefined}
                  onMouseEnter={() => {
                    if (!opt.disabled) setHighlightIdx(idx);
                  }}
                  onMouseDown={(ev) => {
                    ev.preventDefault();
                    selectIndex(idx);
                  }}
                  className="gk-select-option"
                >
                  <span className="truncate">{opt.label}</span>
                  {selected && (
                    <Check className="w-3.5 h-3.5 shrink-0 text-[var(--accent)]" aria-hidden="true" />
                  )}
                </button>
              );
            })}
          </div>,
          document.body,
        )}
    </>
  );
}

export function Toast({ message }: { message: string | null }) {
  return (
    <AnimatePresence>
      {message && (
        <motion.div
          key="toast"
          role="status"
          aria-live="polite"
          initial={{ opacity: 0, y: 12 }}
          animate={{ opacity: 1, y: 0 }}
          exit={{ opacity: 0, y: 8 }}
          transition={{ duration: 0.2, ease: [0.16, 1, 0.3, 1] }}
          className="fixed bottom-24 md:bottom-6 left-1/2 -translate-x-1/2 z-[100] px-4 py-2 rounded-full text-xs font-medium text-[var(--ink)] gk-nav border border-white/18 max-w-[calc(100vw-32px)] text-center"
        >
          {message}
        </motion.div>
      )}
    </AnimatePresence>
  );
}
