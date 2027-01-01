import {
  useEffect,
  useId,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  type RefObject,
} from 'react';

/**
 * Liquid Glass Tab Bar (MIT, Troy Lorents / AutomateFlows), adapted for rrouter mobile shell.
 */

export type TabBarItem = {
  id: string;
  label: string;
  href: string;
  icon: ReactNode;
  badge?: string;
};

export type TabBarGlass = {
  blur?: number;
  opacity?: number;
  saturation?: number;
  tint?: string;
  edge?: number;
  distortion?: number;
};

export type LiquidGlassTabBarProps = {
  items: TabBarItem[];
  activeId?: string;
  label?: string;
  notchDepth?: number;
  effectIntensity?: number;
  glass?: TabBarGlass;
  theme?: 'light' | 'dark';
  accent?: string;
  motion?: boolean;
  effects?: { speed?: number };
  placement?: 'inline' | 'fixed';
  onNavigate?: (item: TabBarItem, event: MouseEvent<HTMLAnchorElement>) => void;
  className?: string;
  style?: CSSProperties;
};

const TOP = 34;
const BAR = 62;
const HEIGHT = TOP + BAR;
const RADIUS = 28;
const BUBBLE = 50;
const GAP = 5;

const clamp = (value: number | undefined, fallback: number, min: number, max: number) =>
  typeof value === 'number' && Number.isFinite(value)
    ? Math.min(max, Math.max(min, value))
    : fallback;

function smoothMax(a: number, b: number, k: number) {
  const h = Math.max(k - Math.abs(a - b), 0) / k;
  return Math.max(a, b) + (h * h * k) / 4;
}

function topEdge(x: number, width: number, center: number, depth: number, scoop: number) {
  const edge = Math.min(x, width - x);
  const corner =
    edge < RADIUS ? RADIUS - Math.sqrt(Math.max(0, RADIUS * RADIUS - (RADIUS - edge) ** 2)) : 0;
  const t = Math.min(1, Math.abs(x - center) / scoop);
  const edgeFade = Math.min(1, edge / 10);
  const bowl = depth * (1 - t * t) ** 2 * edgeFade;
  return TOP + Math.min(RADIUS, smoothMax(corner, bowl, 12));
}

function barPath(width: number, center: number, depth: number, scoop: number) {
  let path = `M0 ${TOP + RADIUS}`;
  for (let x = 0; x <= width; x += 1) {
    path += `L${x} ${topEdge(x, width, center, depth, scoop).toFixed(2)}`;
  }
  return `${path}L${width} ${TOP + RADIUS}A${RADIUS} ${RADIUS} 0 0 1 ${width - RADIUS} ${HEIGHT}H${RADIUS}A${RADIUS} ${RADIUS} 0 0 1 0 ${TOP + RADIUS}Z`;
}

const DOCK_STYLES = `
.lgd {
  --lgd-card: #121216;
  --lgd-ink: #f5f5f7;
  --lgd-accent: #E86F3A;
  --lgd-on-accent: #09090b;
  --lgd-focus: #E86F3A;
  --lgd-tint: rgba(18, 18, 22, 0.88);
  --lgd-halo: rgba(8, 8, 10, 0.85);
  --lgd-light: rgba(255, 255, 255, 0.92);
  --lgd-shade: #000000;
  box-sizing: border-box;
  inline-size: 100%;
  min-inline-size: 0;
  color: var(--lgd-ink);
  font: inherit;
}
.lgd[data-theme="dark"] { color-scheme: dark; }
.lgd[data-placement="fixed"] {
  position: fixed;
  inset-inline: 0;
  inset-block-end: 0;
  z-index: 45;
  padding: 0 max(14px, env(safe-area-inset-left)) calc(12px + env(safe-area-inset-bottom)) max(14px, env(safe-area-inset-right));
  pointer-events: none;
}
.lgd *, .lgd *::before, .lgd *::after { box-sizing: border-box; }
.lgd-rail {
  position: relative;
  inline-size: 100%;
  max-inline-size: 520px;
  block-size: ${HEIGHT}px;
  margin-inline: auto;
  pointer-events: auto;
}
.lgd-shadow {
  position: absolute;
  inset: auto 14% -6px;
  block-size: 20px;
  border-radius: 50%;
  background: var(--lgd-shade);
  opacity: .36;
  filter: blur(12px);
  pointer-events: none;
}
.lgd-surface {
  position: absolute;
  inset: 0;
  clip-path: inset(${TOP}px 0 0 round ${RADIUS}px);
  background:
    linear-gradient(to bottom, rgba(255,255,255,0.12), transparent 46%, rgba(255,255,255,0.04)),
    color-mix(in srgb, var(--lgd-tint) calc(var(--lgd-fill) * 100%), transparent);
  -webkit-backdrop-filter: blur(var(--lgd-frost)) saturate(var(--lgd-saturation));
  backdrop-filter: blur(var(--lgd-frost)) saturate(var(--lgd-saturation));
  pointer-events: none;
}
.lgd { --lgd-frost: max(var(--lgd-blur), 24px); --lgd-fill: max(var(--lgd-opacity), .76); }
.lgd-svg { position: absolute; inset: 0 auto auto 0; overflow: visible; pointer-events: none; }
.lgd-svg path { fill: none; stroke-linejoin: round; stroke-linecap: round; }
.lgd-glow { stroke: var(--lgd-light); stroke-width: 7; opacity: calc(var(--lgd-edge) * .28); filter: blur(4px); }
.lgd-rim { stroke-width: 1.25; opacity: calc(var(--lgd-edge) * .55); }
.lgd-outline { stroke: var(--lgd-shade); stroke-width: 1; opacity: .28; translate: 0 .75px; }
.lgd-rail:not([data-ready]) :is(.lgd-svg, .lgd-bubble) { visibility: hidden; }
.lgd-bubble {
  position: absolute;
  inset: 0 auto auto 0;
  inline-size: ${BUBBLE}px;
  block-size: ${BUBBLE}px;
  display: grid;
  place-items: center;
  border-radius: 50%;
  color: var(--lgd-on-accent);
  background:
    radial-gradient(120% 90% at 50% 0%, rgba(255,255,255,0.28), transparent 58%),
    var(--lgd-accent);
  box-shadow:
    inset 0 1px 1px rgba(255,255,255,0.55),
    0 10px 20px -8px rgba(0,0,0,0.75);
  will-change: transform;
  pointer-events: none;
}
.lgd-bubble-icon { display: grid; animation: lgd-icon .3s cubic-bezier(.16, 1, .3, 1); }
@keyframes lgd-icon { from { opacity: 0; scale: .7; } }
.lgd-links {
  position: absolute;
  inset: 0;
  display: flex;
  padding-inline: 12px;
}
.lgd-link {
  position: relative;
  flex: 1 1 0;
  min-inline-size: 44px;
  min-block-size: 44px;
  display: flex;
  justify-content: center;
  padding-block-start: ${TOP + 10}px;
  border-radius: ${RADIUS}px;
  color: #a1a1aa;
  text-decoration: none;
  -webkit-tap-highlight-color: transparent;
  touch-action: manipulation;
}
.lgd-link[aria-current="page"] { color: #f5f5f7; }
.lgd-link:focus-visible { outline: none; }
.lgd-link:focus-visible::before {
  content: "";
  position: absolute;
  inset: ${TOP + 5}px 3px 5px;
  border-radius: ${RADIUS - 6}px;
  outline: 2px solid var(--lgd-focus);
}
.lgd-icon {
  display: grid;
  block-size: 22px;
  place-items: center;
  transition: translate .25s cubic-bezier(.16, 1, .3, 1), scale .2s;
}
.lgd-icon svg, .lgd-bubble svg { inline-size: 20px; block-size: 20px; stroke-width: 1.75; }
.lgd-link:hover .lgd-icon { translate: 0 -2px; }
.lgd-link:active .lgd-icon { scale: .92; }
.lgd-label {
  position: absolute;
  inset-block-end: 8px;
  inset-inline: 2px;
  overflow: hidden;
  font-size: .6875rem;
  font-weight: 560;
  line-height: 1.2;
  text-align: center;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.lgd-link[aria-current="page"] .lgd-label { font-weight: 680; }
.lgd-badge {
  position: absolute;
  inset-block-start: ${TOP + 9}px;
  inset-inline-start: calc(50% + 9px);
  inline-size: 7px;
  block-size: 7px;
  border-radius: 50%;
  background: var(--lgd-accent);
}
.lgd-link[aria-current="page"] .lgd-badge { display: none; }
@media (prefers-reduced-transparency: reduce), (prefers-contrast: more) {
  .lgd-surface { background: #121216; -webkit-backdrop-filter: none; backdrop-filter: none; }
}
@media (prefers-reduced-motion: reduce) {
  .lgd-icon { transition: none; }
  .lgd-bubble-icon { animation: none; }
}
`;

function useDockReducedMotion(motion: boolean) {
  const [reduced, setReduced] = useState(false);
  useEffect(() => {
    if (typeof window === 'undefined' || !window.matchMedia) return;
    const media = window.matchMedia('(prefers-reduced-motion: reduce)');
    const update = () => setReduced(media.matches);
    update();
    media.addEventListener('change', update);
    return () => media.removeEventListener('change', update);
  }, []);
  return reduced || !motion;
}

function moveFocus(event: KeyboardEvent<HTMLDivElement>) {
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
  const { key, currentTarget } = event;
  if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(key)) return;
  const links = Array.from(currentTarget.querySelectorAll('a'));
  const index = links.findIndex((link) => link === document.activeElement);
  if (index < 0) return;
  const forward =
    getComputedStyle(currentTarget).direction === 'rtl' ? 'ArrowLeft' : 'ArrowRight';
  const next =
    key === 'Home'
      ? 0
      : key === 'End'
        ? links.length - 1
        : (index + (key === forward ? 1 : -1) + links.length) % links.length;
  event.preventDefault();
  links[next]?.focus();
}

function isPlainClick(event: MouseEvent<HTMLAnchorElement>) {
  return (
    !event.defaultPrevented &&
    event.button === 0 &&
    !event.ctrlKey &&
    !event.metaKey &&
    !event.shiftKey &&
    !event.altKey &&
    event.currentTarget.target !== '_blank'
  );
}

export function LiquidGlassTabBar({
  items,
  activeId,
  label = 'Mobile navigation',
  notchDepth,
  effectIntensity,
  glass,
  theme = 'dark',
  accent = '#E86F3A',
  motion = true,
  effects,
  placement = 'fixed',
  onNavigate,
  className = '',
  style,
}: LiquidGlassTabBarProps) {
  const id = useId().replace(/[^a-zA-Z0-9]/g, '');
  const root: RefObject<HTMLDivElement | null> = useRef<HTMLDivElement>(null);
  const rail = useRef<HTMLElement>(null);
  const surface = useRef<HTMLDivElement>(null);
  const rim = useRef<SVGPathElement>(null);
  const glow = useRef<SVGPathElement>(null);
  const outline = useRef<SVGPathElement>(null);
  const bubble = useRef<HTMLDivElement>(null);
  const pose = useRef<{ x: number; width: number } | null>(null);
  const [layout, setLayout] = useState<{ width: number; center: number | null; slot: number }>({
    width: 0,
    center: null,
    slot: 0,
  });

  const reduced = useDockReducedMotion(motion);
  const index = items.findIndex((item) => item.id === activeId);
  const depth = 22 + clamp(notchDepth ?? effectIntensity, 0.9, 0, 1.5) * 7;
  const speed = clamp(effects?.speed, 1.15, 0.5, 2);

  useEffect(() => {
    const node = rail.current;
    if (!node) return;
    const measure = () => {
      const current = node.querySelector<HTMLElement>('a[aria-current="page"]');
      const width = node.clientWidth;
      const center = current ? current.offsetLeft + current.offsetWidth / 2 : null;
      const slot = node.querySelector<HTMLElement>('a')?.offsetWidth ?? 0;
      setLayout((old) =>
        old.width === width && old.center === center && old.slot === slot
          ? old
          : { width, center, slot },
      );
    };
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    measure();
    return () => observer.disconnect();
  }, [items.length, index]);

  useEffect(() => {
    const node = rail.current;
    const { width, center, slot } = layout;
    if (!node || !width) return;
    const scoop = Math.min(46, Math.max(30, slot * 0.8));

    const links = Array.from(node.querySelectorAll<HTMLElement>('a.lgd-link'));

    const paint = (x: number | null, drag: number) => {
      const bowl = x === null ? 0 : depth * (1 - 0.25 * drag);
      const path = barPath(width, x ?? 0, bowl, scoop * (1 + 0.3 * drag));
      if (surface.current) surface.current.style.clipPath = `path("${path}")`;
      rim.current?.setAttribute('d', path);
      glow.current?.setAttribute('d', path);
      outline.current?.setAttribute('d', path);
      if (bubble.current && x !== null) {
        bubble.current.style.transform = `translate3d(${x - BUBBLE / 2}px, ${TOP + bowl - BUBBLE - GAP}px, 0) scale(${1 + 0.12 * drag}, ${1 - 0.08 * drag})`;
      }
      // Fade each slot icon smoothly based on proximity to the traveling orb
      const fadeRadius = BUBBLE * 0.72;
      for (const link of links) {
        const iconEl = link.querySelector<HTMLElement>('.lgd-icon');
        if (!iconEl) continue;
        if (x === null) {
          iconEl.style.opacity = '1';
          iconEl.style.transform = '';
          continue;
        }
        const linkCenter = link.offsetLeft + link.offsetWidth / 2;
        const dist = Math.abs(x - linkCenter);
        const prox = Math.max(0, 1 - dist / fadeRadius);
        const opacity = Math.max(0, 1 - prox * prox);
        iconEl.style.opacity = opacity.toFixed(3);
        iconEl.style.transform = prox > 0.02 ? `scale(${(1 - 0.28 * prox).toFixed(3)})` : '';
      }
    };

    const from = pose.current;
    if (
      center === null ||
      !from ||
      from.width !== width ||
      reduced ||
      Math.abs(from.x - center) < 0.5
    ) {
      pose.current = center === null ? null : { x: center, width };
      paint(center, 0);
      node.dataset.ready = 'true';
      return;
    }

    const origin = from.x;
    const duration = 520 / speed;
    const start = performance.now();
    let frame = 0;
    const tick = (now: number) => {
      const t = Math.min(1, (now - start) / duration);
      const progress = t < 0.5 ? 2 * t * t : 1 - (-2 * t + 2) ** 2 / 2;
      const x = origin + (center - origin) * progress;
      pose.current = { x, width };
      paint(x, Math.sin(Math.PI * progress) * Math.min(1, Math.abs(center - origin) / 260));
      if (t < 1) frame = requestAnimationFrame(tick);
      else node.dataset.ready = 'true';
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [layout, depth, speed, reduced]);

  if (items.length === 0) return null;

  const variables = {
    '--lgd-blur': `${clamp(glass?.blur, 30, 0, 40)}px`,
    '--lgd-opacity': clamp(glass?.opacity, 0.82, 0, 0.95),
    '--lgd-saturation': clamp(glass?.saturation, 1.55, 0.5, 2),
    '--lgd-edge': clamp(glass?.edge, 0.9, 0, 1),
    ...(glass?.tint ? { '--lgd-tint': glass.tint } : {}),
    ...(accent ? { '--lgd-accent': accent } : {}),
    ...style,
  } as CSSProperties;

  return (
    <div
      ref={root}
      className={`lgd ${className}`}
      data-theme={theme}
      data-placement={placement}
      style={variables}
    >
      <style>{DOCK_STYLES}</style>
      <nav ref={rail} className="lgd-rail" aria-label={label}>
        <span className="lgd-shadow" aria-hidden="true" />
        <div ref={surface} className="lgd-surface" aria-hidden="true">
          <svg className="lgd-svg" width={layout.width} height={HEIGHT} focusable="false">
            <path ref={glow} className="lgd-glow" />
          </svg>
        </div>
        <svg
          className="lgd-svg"
          width={layout.width}
          height={HEIGHT}
          aria-hidden="true"
          focusable="false"
        >
          <defs>
            <linearGradient
              id={`lgd-rim-${id}`}
              gradientUnits="userSpaceOnUse"
              x1="0"
              y1={TOP}
              x2={layout.width}
              y2={HEIGHT}
            >
              <stop offset="0" style={{ stopColor: 'var(--lgd-light)', stopOpacity: 0.7 }} />
              <stop offset=".35" style={{ stopColor: 'var(--lgd-light)', stopOpacity: 0.22 }} />
              <stop offset=".7" style={{ stopColor: 'var(--lgd-light)', stopOpacity: 0.14 }} />
              <stop offset="1" style={{ stopColor: 'var(--lgd-light)', stopOpacity: 0.55 }} />
            </linearGradient>
          </defs>
          <path ref={outline} className="lgd-outline" />
          <path ref={rim} className="lgd-rim" stroke={`url(#lgd-rim-${id})`} />
        </svg>
        <div className="lgd-links" onKeyDown={moveFocus}>
          {items.map((item, i) => (
            <a
              key={item.id}
              className="lgd-link"
              href={item.href}
              aria-current={i === index ? 'page' : undefined}
              aria-label={item.badge ? `${item.label}, ${item.badge}` : undefined}
              onClick={(event) => {
                if (isPlainClick(event)) {
                  event.preventDefault();
                  onNavigate?.(item, event);
                }
              }}
            >
              <span className="lgd-icon" aria-hidden="true">
                {item.icon}
              </span>
              <span className="lgd-label">{item.label}</span>
              {item.badge && <span className="lgd-badge" aria-hidden="true" />}
            </a>
          ))}
        </div>
        {index >= 0 && (
          <div ref={bubble} className="lgd-bubble" aria-hidden="true">
            <span key={activeId} className="lgd-bubble-icon">
              {items[index].icon}
            </span>
          </div>
        )}
      </nav>
    </div>
  );
}

export default LiquidGlassTabBar;
