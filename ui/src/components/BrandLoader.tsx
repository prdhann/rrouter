import { BrandMark } from './BrandMark';

export function BrandLoader({
  label = 'Loading rrouter...',
  compact = false,
}: {
  label?: string;
  compact?: boolean;
}) {
  return (
    <div
      role="status"
      aria-live="polite"
      data-brand-loader="true"
      className={`flex flex-col items-center justify-center gap-3 ${
        compact ? 'py-8 px-4' : 'min-h-[60vh] px-4'
      }`}
    >
      <div className="brand-mark-tile !w-12 !h-12 !rounded-[14px]">
        <BrandMark size={28} animated />
      </div>
      {label && <span className="text-xs text-[var(--ink-secondary)] tracking-tight">{label}</span>}
    </div>
  );
}

export function PageSkeleton({ label = 'Loading view...' }: { label?: string }) {
  return (
    <div
      role="status"
      aria-live="polite"
      data-page-skeleton="true"
      className="flex flex-col gap-4"
    >
      <div className="gk-card p-5 flex items-center justify-between gap-3">
        <div className="flex items-center gap-3 min-w-0 flex-1">
          <span className="brand-mark-tile !w-9 !h-9 !rounded-[11px] shrink-0">
            <BrandMark size={20} animated />
          </span>
          <div className="flex flex-col gap-1.5 min-w-0 flex-1">
            <span className="text-xs font-medium text-[var(--ink)]">{label}</span>
            <span className="gk-skel-bar h-2 w-40 max-w-full rounded-full" />
          </div>
        </div>
        <span className="gk-skel-bar h-2.5 w-16 rounded-full shrink-0" />
      </div>

      <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
        {[0, 1, 2].map((idx) => (
          <div key={idx} className="gk-card p-5 flex flex-col gap-2.5">
            <span className="gk-skel-bar h-2.5 w-24 rounded-full" />
            <span className="gk-skel-bar h-6 w-28 rounded-lg" />
            <span className="gk-skel-bar h-2 w-36 rounded-full" />
          </div>
        ))}
      </div>

      <div className="gk-card p-5 flex flex-col gap-3">
        <span className="gk-skel-bar h-3 w-36 rounded-full" />
        {[0, 1, 2].map((row) => (
          <div key={row} className="gk-skel-bar h-9 rounded-xl border border-[var(--line)]" />
        ))}
      </div>
    </div>
  );
}
