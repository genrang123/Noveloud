import { AbsoluteFill, interpolate, random, useCurrentFrame } from "remotion";

// Etched lines follow the water and the grain of the rock on the book cover.
const water = Array.from({ length: 54 }, (_, i) => {
  const y = 735 + 3.6 * i + 0.076 * i * i;
  const d = Array.from({ length: 111 }, (_, j) => {
    const x = j * 20 - 130;
    const swell =
      Math.sin(x * 0.013 + i * 0.14) * 5 +
      Math.sin(x * 0.028 - i * 0.35) * 2 +
      Math.sin(x * 0.005 + i * 0.23) * 9;
    return `${j ? "L" : "M"}${x} ${(y + swell * (0.35 + i / 30)).toFixed(1)}`;
  }).join("");
  return (
    <path
      key={i}
      d={d}
      fill="none"
      stroke={i % 6 === 0 ? "#ffe9bd" : "#afa4df"}
      opacity={0.22 + random(i) * 0.46}
      strokeWidth={i % 7 === 0 ? 2 : 1.2}
      strokeDasharray={`${100 + random(i) * 280} ${random(i) * 45}`}
    />
  );
});
const edge =
  "M904 1110 L955 992 1116 918 1190 837 1260 818 1334 737 1389 728 1438 679 1525 668 1562 644 1693 654 1781 688 1841 675 1970 714 1970 1110Z";
const ridge = Array.from({ length: 170 }, (_, i) => {
  const x = 1020 + i * 6.4;
  let h = x;
  const d = Array.from({ length: 30 }, (_, j) => {
    h += random(i * 217 + j) * 12 - 10 + 3 * Math.sin(j / 4 + i * 0.075);
    return `${j ? "L" : "M"}${h.toFixed(1)} ${595 + 18 * j}`;
  }).join("");
  return (
    <path
      key={i}
      d={d}
      fill="none"
      stroke={i % 9 === 0 ? "#efd5b1" : "#beb0ed"}
      strokeWidth={1 + random(i) * 1.1}
      opacity={0.15 + random(i) * 0.68}
    />
  );
});

export const Coast = ({ final = false }: { final?: boolean }) => {
  const f = useCurrentFrame();
  const lit = final
    ? 1
    : interpolate(f, [143, 151, 158, 170], [0.06, 1, 0.73, 1], {
        extrapolateLeft: "clamp",
        extrapolateRight: "clamp",
      });
  const angle = final
    ? -4 + 5 * Math.sin(f * 0.022)
    : interpolate(f, [145, 188], [16, -12], { extrapolateLeft: "clamp" });
  return (
    <AbsoluteFill style={{ backgroundColor: "#211939" }}>
      <svg width="1920" height="1080" viewBox="0 0 1920 1080">
        <defs>
          <radialGradient id="sky" cx="79%" cy="66%" r="78%">
            <stop stopColor="#79659d" />
            <stop offset=".47" stopColor="#392858" />
            <stop offset="1" stopColor="#1d1633" />
          </radialGradient>
          <radialGradient id="halo">
            <stop stopColor="#ffe6ad" stopOpacity=".65" />
            <stop offset="1" stopColor="#ffd4ad" stopOpacity="0" />
          </radialGradient>
          <linearGradient id="sea" x2="0" y2="1">
            <stop stopColor="#655283" />
            <stop offset="1" stopColor="#221938" />
          </linearGradient>
          <linearGradient id="beam">
            <stop stopColor="#fff1bc" stopOpacity="0" />
            <stop offset="1" stopColor="#fff1bc" stopOpacity=".48" />
          </linearGradient>
          <clipPath id="rock">
            <path d={edge} />
          </clipPath>
        </defs>
        <rect width="1920" height="1080" fill="url(#sky)" />
        {Array.from({ length: 155 }, (_, i) => (
          <circle
            key={i}
            cx={random(i + 2) * 1920}
            cy={random(i + 413) * 720}
            r={random(i + 99) * 1.95 + 0.55}
            fill="#ffedcd"
            opacity={0.41 + 0.33 * Math.sin(i + f * 0.045)}
          />
        ))}
        {[
          [1190, 191],
          [1740, 159],
          [1030, 585],
          [1356, 517],
          [1805, 371],
          [744, 122],
          [255, 644],
          [105, 249],
        ].map(([x, y], i) => (
          <path
            key={i}
            d="M0 -12 Q1 -1 9 0 Q1 1 0 12 Q-1 1 -9 0 Q-1 -1 0 -12"
            transform={`translate(${x} ${y}) scale(${0.8 + 0.3 * Math.cos(i + f * 0.052)})`}
            fill="#ffe8b1"
          />
        ))}
        <g transform={`translate(1396 ${320 - f * 0.077})`}>
          <circle r="310" fill="url(#halo)" opacity=".45" />
          <circle r="158" fill="#ffe6b1" />
          {Array.from({ length: 36 }, (_, i) => (
            <circle
              key={i}
              cx={Math.cos(i) * random(i) * 139}
              cy={Math.sin(i) * random(i) * 139}
              r={2 + random(i + 7) * 9}
              fill="#bb8561"
              opacity=".068"
            />
          ))}
        </g>
        <path
          d="M0 730L200 704 340 717 720 698 830 714 945 702 1128 720 1242 679 1410 725H1920V748H0Z"
          fill="#a188b5"
          opacity=".3"
        />
        <rect y="731" width="1920" height="349" fill="url(#sea)" />
        <g transform={`translate(${Math.sin(f * 0.023) * 45} 0)`}>{water}</g>
        {Array.from({ length: 28 }, (_, i) => (
          <rect
            key={i}
            x={1280 + Math.sin(i * 23 + f * 0.028) * 100}
            y={734 + i * 6}
            rx="2"
            width={68 + random(i) * 147}
            height="3"
            fill="#ffdfaa"
            opacity={0.33 + 0.24 * Math.cos(i + f * 0.12)}
          />
        ))}
        <path d={edge} fill="#211937" stroke="#e4ceae" strokeWidth="5" />
        <g clipPath="url(#rock)">{ridge}</g>
        <g
          fill="#ffe6b2"
          stroke="#241a3a"
          strokeWidth="6"
          strokeLinejoin="round"
        >
          <path d="M1575 656L1594 411H1663L1684 657Z" />
          <path
            d="M1589 487L1669 459 1673 505 1584 534ZM1580 582L1677 549 1680 587 1578 625Z"
            fill="#35264e"
          />
          <path d="M1588 408V352H1669V408Z" />
          <path d="M1570 353H1686L1628 311Z" />
          <path d="M1628 309V284" stroke="#ffe7af" />
          <path d="M1561 406H1696V424H1561Z" />
          <path
            d="M1561 404V383H1586M1670 383H1696V406"
            fill="none"
            stroke="#ffe7af"
          />
          <path
            d="M1617 354V407M1642 354V407M1622 607V657H1643V607Z"
            fill="#2a1e44"
          />
          <path d="M1624 452V469M1624 528V546" strokeWidth="11" />
        </g>
        <g opacity={lit}>
          <path
            d="M1627 380L740 202V514Z"
            fill="url(#beam)"
            transform={`rotate(${angle} 1627 380)`}
          />
          <circle cx="1628" cy="380" r="159" fill="url(#halo)" />
          <circle cx="1628" cy="380" r="21" fill="#fff9d5" />
        </g>
        {[0, 1, 2].map((i) => (
          <path
            key={i}
            transform={`translate(${1101 + 68 * i + f * 0.34} ${401 + i * 34 + Math.sin(f * 0.049 + i) * 8}) scale(${1 - i * 0.13})`}
            d={`M-25 ${-12 + Math.sin(i + f * 0.15) * 7} Q-6 -8 0 2 Q10 -9 25 ${-12 + Math.sin(i + f * 0.15) * 7}`}
            stroke="#ffebc1"
            strokeWidth="3.5"
            fill="none"
          />
        ))}
      </svg>
    </AbsoluteFill>
  );
};
