import { useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import { Search } from 'lucide-react';
import type { RouteWithWarnings } from '../api';
import { useFocusTrap } from '../hooks/useFocusTrap';
import { TAB_HEADER, type NavTab } from './navConfig';

export function CommandPalette({
  open,
  routes,
  onClose,
  onSelectTab,
  onRefresh,
}: {
  open: boolean;
  routes: RouteWithWarnings[];
  onClose: () => void;
  onSelectTab: (tab: NavTab) => void;
  onRefresh: () => void;
}) {
  const [query, setQuery] = useState('');
  const dialogRef = useRef<HTMLDivElement | null>(null);
  useFocusTrap(dialogRef, open, onClose);

  const items = useMemo(() => {
    const viewItems = (Object.keys(TAB_HEADER) as NavTab[]).map((tab) => ({
      id: `nav-${tab}`,
      label: `Open ${TAB_HEADER[tab].title}`,
      hint: 'view',
      action: () => {
        onSelectTab(tab);
        onClose();
      },
    }));

    const routeItems = routes.slice(0, 8).map((r) => ({
      id: `route-${r.route.name}`,
      label: `Route: ${r.route.name}`,
      hint: `${r.route.targets.length} ${r.route.targets.length === 1 ? 'target' : 'targets'}`,
      action: () => {
        onSelectTab('routes');
        onClose();
      },
    }));

    const quickActions = [
      {
        id: 'act-refresh',
        label: 'Refresh gateway data now',
        hint: 'refresh',
        action: () => {
          onRefresh();
          onClose();
        },
      },
    ];

    const all = [...viewItems, ...routeItems, ...quickActions];
    const q = query.trim().toLowerCase();
    if (!q) return all;
    return all.filter(
      (it) => it.label.toLowerCase().includes(q) || it.hint.toLowerCase().includes(q),
    );
  }, [query, routes, onSelectTab, onRefresh, onClose]);

  return (
    <AnimatePresence>
      {open && (
        <motion.div
          key="cmd-backdrop"
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          transition={{ duration: 0.16 }}
          className="fixed inset-0 z-[80] flex items-start justify-center pt-[12vh] px-4"
          style={{ background: 'var(--scrim)', backdropFilter: 'blur(8px)' }}
          onClick={(e) => {
            if (e.target === e.currentTarget) onClose();
          }}
        >
          <motion.div
            ref={dialogRef}
            tabIndex={-1}
            key="cmd-dialog"
            role="dialog"
            aria-modal="true"
            aria-label="Quick jump command palette"
            initial={{ opacity: 0, scale: 0.96, y: -8 }}
            animate={{ opacity: 1, scale: 1, y: 0 }}
            exit={{ opacity: 0, scale: 0.96, y: -8 }}
            transition={{ type: 'spring', stiffness: 440, damping: 32 }}
            className="gk-modal w-full max-w-lg overflow-hidden"
          >
            <div className="flex items-center gap-2.5 px-4 py-3 border-b border-[var(--line)]">
              <Search className="w-4 h-4 text-[var(--ink-muted)] shrink-0" aria-hidden="true" />
              <label htmlFor="cmd-palette-input" className="sr-only">
                Jump to page, route, or action
              </label>
              <input
                id="cmd-palette-input"
                type="search"
                data-autofocus
                autoFocus
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="Jump to page, route, or action..."
                className="w-full bg-transparent border-none outline-none text-sm text-[var(--ink)] placeholder:text-[var(--ink-muted)]"
              />
              <button type="button" onClick={onClose} className="gk-btn gk-btn-sm">
                Esc
              </button>
            </div>

            <div className="p-2 max-h-80 overflow-y-auto flex flex-col gap-0.5">
              {items.length === 0 ? (
                <div className="py-8 text-center text-xs text-[var(--ink-muted)]">
                  No matching commands for "{query}".
                </div>
              ) : (
                items.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    onClick={item.action}
                    className="w-full flex items-center justify-between gap-3 px-3.5 py-2.5 rounded-full text-left text-[13px] text-[var(--ink-secondary)] hover:text-[var(--ink)] hover:bg-white/8 transition-colors"
                  >
                    <span className="truncate">{item.label}</span>
                    <span className="kbd-chip">{item.hint}</span>
                  </button>
                ))
              )}
            </div>
          </motion.div>
        </motion.div>
      )}
    </AnimatePresence>
  );
}
