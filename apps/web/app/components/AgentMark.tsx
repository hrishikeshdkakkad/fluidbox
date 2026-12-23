// A stable 7×7 mark lets people recognize a saved agent across the console.
export function AgentMark({ name, size = 24 }: { name: string; size?: number }) {
  let seed = 17;
  for (const c of name) seed = (Math.imul(seed, 31) + c.charCodeAt(0)) >>> 0;
  const hue = [158, 211, 267, 24, 332, 181][seed % 6];
  return (
    <svg aria-hidden="true" width={size} height={size} viewBox="0 0 28 28"
      className="agent-mark" style={{ color: `light-dark(hsl(${hue} 64% 34%), hsl(${hue} 78% 73%))` }}>
      <rect width="28" height="28" rx="7" fill="currentColor" fillOpacity=".13" />
      {Array.from({ length: 25 }, (_, i) => {
        const x = i % 5;
        const y = Math.floor(i / 5);
        const bit = y * 3 + Math.min(x, 4 - x);
        if (!(seed & (1 << bit)) && bit !== 6) return null;
        return <rect key={i} x={5 + 3.6 * x} y={5 + 3.6 * y} width="3.7" height="3.7" fill="currentColor" />;
      })}
    </svg>
  );
}

// The workspace illustration uses the same three faces as the FluidBox mark.
// Everything is vector geometry so it stays sharp on either theme.
export function WorkspaceDrawing() {
  return (
    <svg viewBox="0 0 350 136" className="workspace-drawing" aria-hidden="true" fill="none">
      <defs>
        <pattern id="workspace-grid" width="40" height="20" patternUnits="userSpaceOnUse">
          <path d="M0 0 40 20M40 0 0 20" stroke="currentColor" strokeWidth=".65" opacity=".16" />
          <circle cx="20" cy="10" r="1.1" fill="currentColor" opacity=".35" />
        </pattern>
        <pattern id="cube-shade" width="3" height="3" patternUnits="userSpaceOnUse">
          <path d="M0 0V3" stroke="currentColor" strokeWidth=".8" opacity=".5" />
        </pattern>
        <g id="slab" strokeLinejoin="round" fill="var(--surface)">
          <path d="M-45 0 0 22.5 45 0V7L0 29.5-45 7Z" />
          <path d="M0 22.5 45 0V7L0 29.5Z" fill="url(#cube-shade)" />
          <path d="M-45 0 0-22.5 45 0 0 22.5Z" fill="var(--raised)" />
          <path d="M-37 7.5l7 3.5m3 1.5 3 1.5" stroke="var(--art-highlight)" strokeWidth="2" />
        </g>
        <g id="satellite" strokeLinejoin="round">
          <path d="M-10 0 0-5 10 0V10L0 15-10 10Z" fill="var(--surface)" />
          <path d="M-10 0 0 5 10 0M0 5V15" />
          <path d="M0 5 10 0V10L0 15Z" fill="url(#cube-shade)" />
        </g>
      </defs>
      <path fill="url(#workspace-grid)" d="M0 0h350v136H0z" />
      <g stroke="currentColor" strokeWidth="1.05">
        <path d="M0 80 60 50 100 70 140 50 180 70M180 90 100 130 80 120 40 140M220 70 300 30 340 50 380 30M200 80 280 120 350 85" strokeDasharray="4 3" />
        <path d="M0 100 60 70 100 90 140 70 160 80M210 75 260 100 340 60 360 70" stroke="var(--art-highlight)" strokeWidth="1.5" />
        <use href="#satellite" x="100" y="77" />
        <use href="#satellite" x="280" y="26" />
        <use href="#satellite" x="300" y="67" />
        <use href="#slab" x="190" y="84" />
        <use href="#slab" x="190" y="74" />
        <use href="#slab" x="190" y="64" />
        <path d="M162 64 190 78 218 64V33L190 19 162 33Z" fill="var(--art-block)" strokeLinejoin="round" stroke="var(--art-edge)" />
        <path d="M162 33 190 47 218 33 190 19Z" fill="var(--art-top)" stroke="var(--art-edge)" />
        <path d="M190 47 218 33V64L190 78Z" fill="url(#cube-shade)" stroke="var(--art-edge)" />
        <path d="M162 33V25M190 19V9M218 33V25M190 47V38" strokeDasharray="2 2" opacity=".65" />
        <path d="M170 47l6 6-6 1M179 57l6 3" strokeWidth="1.8" stroke="var(--art-edge)" />
        <path d="M96 40h8m-4-4v8M256 60h8m-4-4v8M236 120h8m-4-4v8" />
      </g>
    </svg>
  );
}
