import { useId } from 'react';

export function BrandMark({
  size = 18,
  tone = 'dark',
  animated = false,
}: {
  size?: number;
  tone?: 'dark' | 'light';
  animated?: boolean;
}) {
  const uid = useId();
  const rpId = `rr-rp-${uid}`;
  const abId = `rr-ab-${uid}`;

  if (animated) {
    const isLight = tone === 'light';
    const innerTrack = isLight ? 'rgba(9,9,11,0.12)' : 'rgba(250,250,250,0.16)';
    const outerTrack = isLight ? 'rgba(9,9,11,0.18)' : 'rgba(250,250,250,0.22)';
    const outerCometStroke = isLight ? '#09090B' : `url(#${rpId})`;
    const terminalInk = isLight ? '#09090B' : '#FFFFFF';
    const amberCometStroke = isLight ? '#E86F3A' : '#f59668';
    const amberDotFill = isLight ? '#E86F3A' : `url(#${abId})`;

    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 128 128"
        fill="none"
        aria-hidden="true"
        focusable="false"
        data-brand-animated="true"
      >
        {!isLight && (
          <defs>
            <linearGradient
              id={rpId}
              x1="29"
              y1="24"
              x2="72"
              y2="104"
              gradientUnits="userSpaceOnUse"
            >
              <stop offset="0%" stopColor="#FFFFFF" />
              <stop offset="100%" stopColor="#D4D4D8" />
            </linearGradient>
            <radialGradient id={abId} cx="38%" cy="34%" r="68%">
              <stop offset="0%" stopColor="#F59668" />
              <stop offset="55%" stopColor="#E86F3A" />
              <stop offset="100%" stopColor="#C45323" />
            </radialGradient>
          </defs>
        )}
        {/* Dim static base tracks */}
        <path
          d="M52 100C52 74 55.5 60 62.5 53.5C67.5 49 71.5 48.5 76.5 48.5"
          stroke={innerTrack}
          strokeWidth="13"
          strokeLinecap="round"
        />
        <path
          d="M29 100C29 66 34 44.5 43.5 34.5C49.5 28.5 55.5 25 63.5 25"
          stroke={outerTrack}
          strokeWidth="13"
          strokeLinecap="round"
        />
        {/* Dual routing comets */}
        <path
          className="rr-sig-comet-w"
          pathLength={1}
          d="M29 100C29 66 34 44.5 43.5 34.5C49.5 28.5 55.5 25 63.5 25"
          stroke={outerCometStroke}
          strokeWidth="13"
          strokeLinecap="round"
        />
        <path
          className="rr-sig-comet-a"
          pathLength={1}
          d="M52 100C52 74 55.5 60 62.5 53.5C67.5 49 71.5 48.5 76.5 48.5"
          stroke={amberCometStroke}
          strokeWidth="13"
          strokeLinecap="round"
        />
        {/* Sequential terminal hits (opacity + scale only, zero blur) */}
        <circle className="rr-sig-dot" cx="79.5" cy="25" r="5.2" fill={terminalInk} />
        <path
          className="rr-sig-dash"
          d="M94.5 25H98.5"
          stroke={terminalInk}
          strokeWidth="13"
          strokeLinecap="round"
        />
        <circle
          className="rr-sig-amber-halo"
          cx="94"
          cy="48.5"
          r="10.5"
          fill="rgba(232,111,58,0.28)"
        />
        <circle className="rr-sig-amber" cx="94" cy="48.5" r="5.8" fill={amberDotFill} />
      </svg>
    );
  }

  if (tone === 'light') {
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 128 128"
        fill="none"
        aria-hidden="true"
        focusable="false"
      >
        <path
          d="M52 100C52 74 55.5 60 62.5 53.5C67.5 49 71.5 48.5 76.5 48.5"
          stroke="rgba(9,9,11,0.34)"
          strokeWidth="13"
          strokeLinecap="round"
        />
        <path
          d="M29 100C29 66 34 44.5 43.5 34.5C49.5 28.5 55.5 25 63.5 25"
          stroke="#09090B"
          strokeWidth="13"
          strokeLinecap="round"
        />
        <circle cx="79.5" cy="25" r="5.2" fill="#09090B" />
        <path
          d="M94.5 25H98.5"
          stroke="#09090B"
          strokeWidth="13"
          strokeLinecap="round"
        />
        <circle cx="94" cy="48.5" r="5.8" fill="#E86F3A" />
      </svg>
    );
  }

  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 128 128"
      fill="none"
      aria-hidden="true"
      focusable="false"
    >
      <defs>
        <linearGradient id={rpId} x1="29" y1="24" x2="72" y2="104" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#FFFFFF" />
          <stop offset="100%" stopColor="#D4D4D8" />
        </linearGradient>
        <radialGradient id={abId} cx="38%" cy="34%" r="68%">
          <stop offset="0%" stopColor="#F59668" />
          <stop offset="55%" stopColor="#E86F3A" />
          <stop offset="100%" stopColor="#C45323" />
        </radialGradient>
      </defs>
      <path
        d="M52 100C52 74 55.5 60 62.5 53.5C67.5 49 71.5 48.5 76.5 48.5"
        stroke="rgba(250,250,250,0.42)"
        strokeWidth="13"
        strokeLinecap="round"
      />
      <path
        d="M29 100C29 66 34 44.5 43.5 34.5C49.5 28.5 55.5 25 63.5 25"
        stroke={`url(#${rpId})`}
        strokeWidth="13"
        strokeLinecap="round"
      />
      <circle cx="79.5" cy="25" r="5.2" fill={`url(#${rpId})`} />
      <path
        d="M94.5 25H98.5"
        stroke={`url(#${rpId})`}
        strokeWidth="13"
        strokeLinecap="round"
      />
      <circle cx="94" cy="48.5" r="5.8" fill={`url(#${abId})`} />
    </svg>
  );
}
