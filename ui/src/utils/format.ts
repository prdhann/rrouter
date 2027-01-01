export function fmtNum(n: number): string {
  return new Intl.NumberFormat('en-US').format(Math.round(n));
}

export function fmtTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 10_000) return `${(n / 1_000).toFixed(1)}k`;
  return fmtNum(n);
}

export function fmtUsd(n: number): string {
  if (n === 0) return '$0.00';
  if (n < 0.01) return `$${n.toFixed(4)}`;
  return `$${n.toFixed(2)}`;
}

function pad2(n: number): string {
  return String(n).padStart(2, '0');
}

function formatColonTime(d: Date, withSeconds = true): string {
  const hh = pad2(d.getHours());
  const mm = pad2(d.getMinutes());
  if (!withSeconds) return `${hh}:${mm}`;
  return `${hh}:${mm}:${pad2(d.getSeconds())}`;
}

export function fmtTime(iso: string): string {
  try {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso;
    return formatColonTime(d, true);
  } catch {
    return iso;
  }
}

export function fmtDateTime(iso: string): string {
  try {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso;
    const datePart = d.toLocaleDateString('en-US', {
      month: 'short',
      day: '2-digit',
    });
    return `${datePart}, ${formatColonTime(d, false)}`;
  } catch {
    return iso;
  }
}

export function fmtUpdatedClock(date: Date | null): string {
  if (!date || Number.isNaN(date.getTime())) return '--:--:--';
  return formatColonTime(date, true);
}
