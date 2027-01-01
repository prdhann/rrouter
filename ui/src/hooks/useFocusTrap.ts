import { useEffect, useRef, type RefObject } from 'react';

const FOCUSABLE_SELECTOR = [
  'a[href]',
  'button:not([disabled])',
  'input:not([disabled]):not([type="hidden"])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  '[tabindex]:not([tabindex="-1"])',
].join(', ');

function getFocusableElements(container: HTMLElement): HTMLElement[] {
  return Array.from(container.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)).filter(
    (el) => !el.hasAttribute('disabled') && el.getAttribute('aria-hidden') !== 'true',
  );
}

interface ActiveTrap {
  id: symbol;
  getContainer: () => HTMLElement | null;
}

const activeTraps: ActiveTrap[] = [];

function isTopmostTrap(id: symbol): boolean {
  const self = activeTraps.find((t) => t.id === id);
  if (!self) return false;
  const selfEl = self.getContainer();

  // If another active trap lives inside this trap's DOM subtree, it is above us.
  if (selfEl) {
    for (const other of activeTraps) {
      if (other.id === id) continue;
      const otherEl = other.getContainer();
      if (otherEl && selfEl.contains(otherEl)) {
        return false;
      }
    }
  }

  // Among active traps without nested descendant traps, the most recently registered wins.
  for (let i = activeTraps.length - 1; i >= 0; i--) {
    const candidate = activeTraps[i];
    const candEl = candidate.getContainer();
    const hasChildTrap =
      candEl != null &&
      activeTraps.some((other) => {
        if (other.id === candidate.id) return false;
        const otherEl = other.getContainer();
        return otherEl != null && candEl.contains(otherEl);
      });
    if (!hasChildTrap) {
      return candidate.id === id;
    }
  }
  return activeTraps[activeTraps.length - 1]?.id === id;
}

export function useFocusTrap(
  containerRef: RefObject<HTMLElement | null>,
  active: boolean,
  onClose?: () => void,
) {
  const onCloseRef = useRef(onClose);
  useEffect(() => {
    onCloseRef.current = onClose;
  }, [onClose]);

  useEffect(() => {
    if (!active) return;

    const trapId = Symbol('focus-trap');
    activeTraps.push({ id: trapId, getContainer: () => containerRef.current });

    const previouslyFocused =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;

    const focusInitial = () => {
      if (!isTopmostTrap(trapId)) return;
      const container = containerRef.current;
      if (!container) return;
      if (container.contains(document.activeElement)) return;
      const auto = container.querySelector<HTMLElement>('[data-autofocus]');
      if (auto) {
        auto.focus();
        return;
      }
      const focusables = getFocusableElements(container);
      if (focusables.length > 0) {
        focusables[0].focus();
      } else {
        container.focus();
      }
    };

    focusInitial();

    const handleKeyDown = (event: KeyboardEvent) => {
      if (!isTopmostTrap(trapId)) return;

      if (event.key === 'Escape') {
        if (onCloseRef.current) {
          event.preventDefault();
          event.stopPropagation();
          onCloseRef.current();
        }
        return;
      }

      if (event.key !== 'Tab') return;
      const container = containerRef.current;
      if (!container) return;

      const focusables = getFocusableElements(container);
      if (focusables.length === 0) {
        event.preventDefault();
        container.focus();
        return;
      }

      const first = focusables[0];
      const last = focusables[focusables.length - 1];
      const current = document.activeElement;

      if (event.shiftKey) {
        if (current === first || !container.contains(current)) {
          event.preventDefault();
          last.focus();
        }
      } else if (current === last || !container.contains(current)) {
        event.preventDefault();
        first.focus();
      }
    };

    document.addEventListener('keydown', handleKeyDown);
    return () => {
      document.removeEventListener('keydown', handleKeyDown);
      const idx = activeTraps.findIndex((t) => t.id === trapId);
      if (idx >= 0) activeTraps.splice(idx, 1);
      if (previouslyFocused && previouslyFocused.isConnected) {
        previouslyFocused.focus();
      }
    };
  }, [active, containerRef]);
}
