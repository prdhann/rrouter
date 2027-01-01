import { useRef } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import {
  Activity,
  BarChart3,
  ChevronLeft,
  ChevronRight,
  GitBranch,
  KeyRound,
  LayoutGrid,
  LogOut,
  MoreHorizontal,
  RefreshCw,
  Search,
  Server,
  Settings,
  Terminal,
  X,
} from 'lucide-react';
import { useFocusTrap } from '../hooks/useFocusTrap';
import { fmtUpdatedClock, fmtUsd } from '../utils/format';
import { BrandMark } from './BrandMark';
import { LiquidGlassTabBar, type TabBarItem } from './LiquidGlassNotchedDock';
import type { NavTab } from './navConfig';

export interface GatewayRailStats {
  reqPerSecLabel: string;
  okProviders: number;
  degradedProviders: number;
  monthlySpentUsd: number;
  monthlyBudgetUsd: number;
}

export function Sidebar({
  activeTab,
  onSelect,
  collapsed,
  onToggleCollapsed,
  counts,
  gatewayStats,
  lastUpdated,
  pollBackoffSecs,
  refreshing,
  onManualRefresh,
  onOpenCommandPalette,
  onLogout,
  mobileMoreOpen,
  setMobileMoreOpen,
}: {
  activeTab: NavTab;
  onSelect: (tab: NavTab) => void;
  collapsed: boolean;
  onToggleCollapsed: () => void;
  counts: { keys: number; providers: number; routes: number; degradedProviders: number };
  gatewayStats: GatewayRailStats;
  lastUpdated: Date | null;
  pollBackoffSecs?: number | null;
  refreshing: boolean;
  onManualRefresh: () => void;
  onOpenCommandPalette: () => void;
  encryptionEnabled?: boolean;
  onLogout: () => void;
  mobileMoreOpen: boolean;
  setMobileMoreOpen: (open: boolean) => void;
}) {
  const moreSheetRef = useRef<HTMLDivElement | null>(null);
  useFocusTrap(moreSheetRef, mobileMoreOpen, () => setMobileMoreOpen(false));

  const gatewayNav: Array<{
    id: NavTab;
    label: string;
    icon: typeof LayoutGrid;
    badge?: string;
    warn?: boolean;
  }> = [
    { id: 'overview', label: 'Overview', icon: LayoutGrid },
    { id: 'routes', label: 'Routes', icon: GitBranch, badge: String(counts.routes) },
    {
      id: 'providers',
      label: 'Providers',
      icon: Server,
      badge:
        counts.degradedProviders > 0
          ? `${counts.degradedProviders} fallback`
          : String(counts.providers),
      warn: counts.degradedProviders > 0,
    },
    { id: 'logs', label: 'Request Logs', icon: Activity },
  ];

  const accessNav: Array<{
    id: NavTab;
    label: string;
    icon: typeof KeyRound;
    badge?: string;
  }> = [
    { id: 'endpoint', label: 'Endpoint Keys', icon: KeyRound, badge: String(counts.keys) },
    { id: 'cli', label: 'CLI Tools', icon: Terminal },
  ];

  const systemNav: Array<{
    id: NavTab;
    label: string;
    icon: typeof BarChart3;
  }> = [
    { id: 'usage', label: 'Usage & Quota', icon: BarChart3 },
    { id: 'settings', label: 'Settings & Ops', icon: Settings },
  ];

  const spendPct =
    gatewayStats.monthlyBudgetUsd > 0
      ? Math.min(100, Math.round((gatewayStats.monthlySpentUsd / gatewayStats.monthlyBudgetUsd) * 100))
      : 0;

  const renderDesktopNavBtn = (item: {
    id: NavTab;
    label: string;
    icon: typeof LayoutGrid;
    badge?: string;
    warn?: boolean;
  }) => {
    const Icon = item.icon;
    const active = activeTab === item.id;
    return (
      <button
        key={item.id}
        type="button"
        aria-current={active ? 'page' : undefined}
        aria-label={collapsed ? item.label : undefined}
        title={collapsed ? item.label : undefined}
        onClick={() => onSelect(item.id)}
        className={`nav-item-btn ${collapsed ? '!justify-center !px-0 !w-10 mx-auto' : ''}`}
      >
        {active && (
          <motion.span
            layoutId="sidebar-active-indicator"
            className="nav-active-pill"
            transition={{ type: 'spring', stiffness: 460, damping: 34 }}
            aria-hidden="true"
          />
        )}
        <span className="inline-flex items-center gap-2.5 min-w-0">
          <Icon className="w-4 h-4 shrink-0" aria-hidden="true" />
          {!collapsed && <span className="truncate">{item.label}</span>}
        </span>
        {!collapsed && item.badge && (
          <span
            className={`mono text-[10.5px] shrink-0 ${
              item.warn ? 'text-[var(--warn)]' : 'text-[var(--ink-muted)]'
            }`}
          >
            {item.badge}
          </span>
        )}
      </button>
    );
  };

  const mobileDockActiveId =
    activeTab === 'overview' ||
    activeTab === 'routes' ||
    activeTab === 'providers' ||
    activeTab === 'usage'
      ? activeTab
      : 'more';

  const mobileDockItems: TabBarItem[] = [
    {
      id: 'overview',
      label: 'Home',
      href: '#overview',
      icon: <LayoutGrid aria-hidden="true" />,
    },
    {
      id: 'routes',
      label: 'Routes',
      href: '#routes',
      icon: <GitBranch aria-hidden="true" />,
    },
    {
      id: 'providers',
      label: 'Providers',
      href: '#providers',
      icon: <Server aria-hidden="true" />,
      badge: counts.degradedProviders > 0 ? `${counts.degradedProviders} fallback` : undefined,
    },
    {
      id: 'usage',
      label: 'Usage',
      href: '#usage',
      icon: <BarChart3 aria-hidden="true" />,
    },
    {
      id: 'more',
      label: 'More',
      href: '#more',
      icon: <MoreHorizontal aria-hidden="true" />,
    },
  ];

  return (
    <>
      <aside className="sidebar-rail gk-nav" aria-label="Primary navigation">
        <div
          className={`flex items-center ${
            collapsed ? 'justify-center px-0' : 'justify-between px-1'
          } gap-2 pb-3.5 mb-3 border-b border-[var(--line)]`}
        >
          <button
            type="button"
            onClick={() => onSelect('overview')}
            className="flex items-center gap-2.5 text-left min-w-0 bg-transparent border-none p-0 text-[var(--ink)]"
            aria-label="rrouter overview"
          >
            <span className="brand-mark-tile">
              <BrandMark size={18} />
            </span>
            {!collapsed && (
              <span className="flex flex-col leading-tight min-w-0">
                <span className="text-[14.5px] font-semibold tracking-tight text-[var(--ink)]">
                  rrouter
                </span>
                <span className="mono text-[10px] text-[var(--ink-muted)] mt-0.5 truncate">
                  v0.7
                </span>
              </span>
            )}
          </button>

          {!collapsed && (
            <button
              type="button"
              onClick={onToggleCollapsed}
              aria-label="Collapse sidebar"
              aria-expanded={!collapsed}
              title="Collapse sidebar"
              className="w-7 h-7 rounded-full border border-transparent hover:border-[var(--line)] hover:bg-white/6 text-[var(--ink-secondary)] hover:text-[var(--ink)] grid place-items-center shrink-0"
            >
              <ChevronLeft className="w-4 h-4" aria-hidden="true" />
            </button>
          )}
        </div>

        {collapsed && (
          <button
            type="button"
            onClick={onToggleCollapsed}
            aria-label="Expand sidebar"
            aria-expanded={!collapsed}
            title="Expand sidebar"
            className="w-10 h-9 mx-auto mb-2.5 rounded-full border border-[var(--line-strong)] bg-white/4 text-[var(--ink-secondary)] hover:text-[var(--ink)] grid place-items-center shrink-0"
          >
            <ChevronRight className="w-4 h-4" aria-hidden="true" />
          </button>
        )}

        <button
          type="button"
          onClick={onOpenCommandPalette}
          aria-label="Open quick jump (Ctrl+K)"
          title="Quick jump (Ctrl+K)"
          className={`sidebar-search ${collapsed ? '!w-10 !px-0 !justify-center mx-auto' : ''}`}
        >
          <span className="inline-flex items-center gap-2 min-w-0">
            <Search className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
            {!collapsed && <span className="truncate">Jump to...</span>}
          </span>
          {!collapsed && <span className="kbd-chip">Ctrl K</span>}
        </button>

        <div className="flex-1 overflow-y-auto flex flex-col gap-3 pr-0.5">
          <nav aria-label="Gateway views" className="flex flex-col gap-0.5">
            {!collapsed && (
              <div className="text-[11px] font-medium text-[var(--ink-muted)] px-3 pb-1">
                Gateway
              </div>
            )}
            {gatewayNav.map(renderDesktopNavBtn)}
          </nav>

          <nav aria-label="Access views" className="flex flex-col gap-0.5">
            {!collapsed && (
              <div className="text-[11px] font-medium text-[var(--ink-muted)] px-3 pb-1">
                Access
              </div>
            )}
            {accessNav.map(renderDesktopNavBtn)}
          </nav>

          <nav aria-label="System views" className="flex flex-col gap-0.5">
            {!collapsed && (
              <div className="text-[11px] font-medium text-[var(--ink-muted)] px-3 pb-1">
                System
              </div>
            )}
            {systemNav.map(renderDesktopNavBtn)}
          </nav>
        </div>

        {!collapsed ? (
          <div className="mt-auto pt-3 border-t border-[var(--line)] flex flex-col gap-2.5">
            <div className="rail-status-card">
              <div className="flex items-center justify-between gap-2 text-[11.5px]">
                <span className="inline-flex items-center gap-1.5 text-[var(--ink-muted)]">
                  <span
                    className="w-1.5 h-1.5 rounded-full inline-block"
                    style={{
                      background:
                        gatewayStats.degradedProviders > 0 ? 'var(--warn)' : 'var(--ok)',
                    }}
                    aria-hidden="true"
                  />
                  Gateway
                </span>
                <span className="mono text-[11px] text-[var(--ink)]">
                  {gatewayStats.reqPerSecLabel}
                </span>
              </div>

              <div className="flex items-center justify-between gap-2 text-[11.5px]">
                <span className="text-[var(--ink-muted)]">Upstreams</span>
                <span className="mono text-[11px] text-[var(--ink)]">
                  {gatewayStats.okProviders} ok · {gatewayStats.degradedProviders} fbk
                </span>
              </div>

              <div className="flex flex-col gap-1.5 pt-0.5">
                <div className="flex items-center justify-between gap-2 text-[11.5px]">
                  <span className="text-[var(--ink-muted)]">Monthly spend</span>
                  <span className="mono text-[11px] text-[var(--ink)]">
                    {fmtUsd(gatewayStats.monthlySpentUsd)}
                    {gatewayStats.monthlyBudgetUsd > 0
                      ? ` / ${fmtUsd(gatewayStats.monthlyBudgetUsd)}`
                      : ''}
                  </span>
                </div>
                <div
                  className="rail-meter"
                  role="progressbar"
                  aria-label="Monthly budget usage"
                  aria-valuenow={spendPct}
                  aria-valuemin={0}
                  aria-valuemax={100}
                >
                  <div className="rail-meter-fill" style={{ width: `${spendPct}%` }} />
                </div>
              </div>
            </div>

            <div className="flex items-center justify-between gap-2 px-0.5 text-[11px] text-[var(--ink-muted)]">
              <span className="truncate">
                Updated <span className="mono">{fmtUpdatedClock(lastUpdated)}</span>
                {pollBackoffSecs ? (
                  <span className="mono text-[var(--warn)] ml-1">({pollBackoffSecs}s)</span>
                ) : null}
              </span>
              <div className="inline-flex items-center gap-1.5 shrink-0">
                <button
                  type="button"
                  onClick={onManualRefresh}
                  disabled={refreshing}
                  aria-label="Refresh data now"
                  title="Refresh"
                  className="gk-btn gk-btn-icon"
                >
                  <RefreshCw
                    className={`w-3.5 h-3.5 ${refreshing ? 'animate-spin' : ''}`}
                    aria-hidden="true"
                  />
                </button>
                <button
                  type="button"
                  onClick={onLogout}
                  aria-label="Sign out of admin session"
                  title="Sign out"
                  className="gk-btn gk-btn-icon"
                >
                  <LogOut className="w-3.5 h-3.5" aria-hidden="true" />
                </button>
              </div>
            </div>
          </div>
        ) : (
          <div className="mt-auto pt-3 border-t border-[var(--line)] flex flex-col items-center gap-2">
            <button
              type="button"
              onClick={onManualRefresh}
              disabled={refreshing}
              aria-label="Refresh data"
              title={`Updated ${fmtUpdatedClock(lastUpdated)}`}
              className="gk-btn gk-btn-icon"
            >
              <RefreshCw
                className={`w-3.5 h-3.5 ${refreshing ? 'animate-spin' : ''}`}
                aria-hidden="true"
              />
            </button>
            <button
              type="button"
              onClick={onLogout}
              aria-label="Sign out of admin session"
              title="Sign out"
              className="gk-btn gk-btn-icon"
            >
              <LogOut className="w-3.5 h-3.5" aria-hidden="true" />
            </button>
          </div>
        )}
      </aside>

      <div className="mobile-dock-wrap">
        <LiquidGlassTabBar
          items={mobileDockItems}
          activeId={mobileMoreOpen ? 'more' : mobileDockActiveId}
          label="Primary mobile navigation"
          theme="dark"
          accent="#E86F3A"
          placement="fixed"
          onNavigate={(item) => {
            if (item.id === 'more') {
              setMobileMoreOpen(!mobileMoreOpen);
              return;
            }
            setMobileMoreOpen(false);
            onSelect(item.id as NavTab);
          }}
        />
      </div>

      <AnimatePresence>
        {mobileMoreOpen && (
          <>
            <motion.div
              key="more-backdrop"
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              exit={{ opacity: 0 }}
              transition={{ duration: 0.16 }}
              className="fixed inset-0 z-[70]"
              style={{ background: 'var(--scrim)', backdropFilter: 'blur(8px)' }}
              onClick={() => setMobileMoreOpen(false)}
              aria-hidden="true"
            />
            <motion.div
              ref={moreSheetRef}
              tabIndex={-1}
              key="more-sheet"
              role="dialog"
              aria-modal="true"
              aria-label="More menu"
              initial={{ opacity: 0, y: 18 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: 18 }}
              transition={{ type: 'spring', stiffness: 420, damping: 32 }}
              className="bottom-sheet"
            >
              <div className="flex items-center justify-between gap-2 px-2 pb-2 mb-1 border-b border-[var(--line)]">
                <div className="min-w-0">
                  <div className="text-[13.5px] font-medium text-[var(--ink)]">More</div>
                  <div className="text-[11px] text-[var(--ink-muted)] truncate">
                    Keys, logs, CLI snippets, and settings
                  </div>
                </div>
                <button
                  type="button"
                  aria-label="Close more menu"
                  onClick={() => setMobileMoreOpen(false)}
                  className="gk-btn gk-btn-icon !w-8 !h-8 !min-h-8 shrink-0"
                >
                  <X className="w-4 h-4" aria-hidden="true" />
                </button>
              </div>

              {(
                [
                  {
                    group: 'Access & Logs',
                    items: [
                      {
                        id: 'endpoint' as NavTab,
                        label: 'Endpoint Keys',
                        hint: `${counts.keys} active`,
                        icon: KeyRound,
                      },
                      {
                        id: 'logs' as NavTab,
                        label: 'Logs & Audit',
                        hint: 'live',
                        icon: Activity,
                      },
                    ],
                  },
                  {
                    group: 'System & Tools',
                    items: [
                      {
                        id: 'cli' as NavTab,
                        label: 'CLI Tools',
                        hint: 'snippets',
                        icon: Terminal,
                      },
                      {
                        id: 'settings' as NavTab,
                        label: 'Settings',
                        hint: 'ops',
                        icon: Settings,
                      },
                    ],
                  },
                ]
              ).map((section) => (
                <div key={section.group} className="flex flex-col gap-0.5 py-1">
                  <div className="px-3 pb-0.5 text-[10px] font-semibold uppercase tracking-[0.08em] text-[var(--ink-muted)]">
                    {section.group}
                  </div>
                  {section.items.map((entry) => {
                    const Icon = entry.icon;
                    const isCurrent = activeTab === entry.id;
                    return (
                      <button
                        key={entry.id}
                        type="button"
                        aria-current={isCurrent ? 'page' : undefined}
                        onClick={() => {
                          setMobileMoreOpen(false);
                          onSelect(entry.id);
                        }}
                        className={`w-full min-h-[44px] flex items-center justify-between px-3.5 rounded-full text-left text-[13.5px] transition-colors ${
                          isCurrent
                            ? 'bg-white/10 text-[var(--ink)] font-medium'
                            : 'text-[var(--ink-secondary)] hover:text-[var(--ink)] hover:bg-white/8'
                        }`}
                      >
                        <span className="inline-flex items-center gap-2.5 min-w-0">
                          <Icon className="w-4 h-4 shrink-0" aria-hidden="true" />
                          <span className="truncate">{entry.label}</span>
                        </span>
                        <span className="kbd-chip">{entry.hint}</span>
                      </button>
                    );
                  })}
                </div>
              ))}

              <div className="border-t border-[var(--line)] my-1.5" />

              <div className="flex items-center justify-between gap-2 px-3 py-1.5 text-xs text-[var(--ink-muted)]">
                <span className="mono truncate">
                  {gatewayStats.reqPerSecLabel} · {fmtUsd(gatewayStats.monthlySpentUsd)}
                </span>
                <button
                  type="button"
                  onClick={() => {
                    setMobileMoreOpen(false);
                    onManualRefresh();
                  }}
                  className="gk-btn gk-btn-sm"
                >
                  Refresh
                </button>
              </div>

              <button
                type="button"
                onClick={() => {
                  setMobileMoreOpen(false);
                  onLogout();
                }}
                className="gk-btn gk-btn-danger w-full justify-center mt-1"
              >
                <LogOut className="w-4 h-4" aria-hidden="true" />
                Sign Out
              </button>
            </motion.div>
          </>
        )}
      </AnimatePresence>
    </>
  );
}
