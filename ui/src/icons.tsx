import type { ReactNode, SVGProps } from "react";

import type { ToolKind } from "./bindings/ToolKind";

function icon(content: ReactNode) {
  return function Icon(props: SVGProps<SVGSVGElement>) {
    return (
      <svg
        viewBox="0 0 16 16"
        width="16"
        height="16"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.3"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden
        {...props}
      >
        {content}
      </svg>
    );
  };
}

export const Icon = {
  sessions: icon(
    <>
      <path d="M2.500 4.250h11M2.500 8h11M2.500 11.750h6.500" />
    </>,
  ),
  star: icon(
    <path d="M8 2.200l1.750 3.650 4 .5-2.950 2.750.77 3.950L8 11.100l-3.570 1.950.77-3.950L2.250 6.350l4-.5z" />,
  ),
  archive: icon(
    <>
      <rect x="2" y="2.750" width="12" height="3" rx="1" />
      <path d="M3 5.750v6a1.500 1.500 0 001.500 1.500h7a1.500 1.500 0 001.500-1.500v-6M6.500 8.500h3" />
    </>,
  ),
  trash: icon(
    <path d="M2.750 4.250h10.500M6.250 4.250V3a.75.75 0 01.75-.75h2a.75.75 0 01.75.75v1.250M4 4.250l.6 8.150a1.250 1.250 0 001.250 1.150h4.300a1.250 1.250 0 001.250-1.150L12 4.250M6.750 7v3.750M9.250 7v3.750" />,
  ),
  restore: icon(<path d="M3 3.250v3.500h3.500M3.200 6.500A5.250 5.250 0 112.900 9.250" />),
  folder: icon(
    <path d="M2.250 4.250A1.250 1.250 0 013.500 3h2.400l1.500 1.750h5.100a1.250 1.250 0 011.250 1.250v5.500a1.250 1.250 0 01-1.250 1.250h-9a1.250 1.250 0 01-1.250-1.250z" />,
  ),
  search: icon(
    <>
      <circle cx="7" cy="7" r="4.250" />
      <path d="M10.250 10.250l3.250 3.250" />
    </>,
  ),
  close: icon(<path d="M4 4l8 8M12 4l-8 8" />),
  check: icon(<path d="M3.500 8.500l3 3 6-7" />),
  chevron: icon(<path d="M6 4l4 4-4 4" />),
  up: icon(<path d="M4 10l4-4 4 4" />),
  down: icon(<path d="M4 6l4 4 4-4" />),
  back: icon(<path d="M7 3.500L2.750 8 7 12.500M3 8h10.250" />),
  sort: icon(<path d="M4.500 3v10M2.500 11l2 2 2-2M9 4h5M9 8h3.500M9 12h2" />),
  more: icon(
    <>
      <circle cx="3.500" cy="8" r=".7" fill="currentColor" />
      <circle cx="8" cy="8" r=".7" fill="currentColor" />
      <circle cx="12.500" cy="8" r=".7" fill="currentColor" />
    </>,
  ),
  copy: icon(
    <>
      <rect x="5.250" y="5.250" width="8.250" height="8.250" rx="1.500" />
      <path d="M10.750 5.250V4a1.500 1.500 0 00-1.500-1.500H4A1.500 1.500 0 002.500 4v5.250a1.500 1.500 0 001.500 1.500h1.250" />
    </>,
  ),
  settings: icon(
    <>
      <path d="M2.500 4.750h5M11.500 4.750h2M2.500 11.250h2M8.500 11.250h5" />
      <circle cx="9.500" cy="4.750" r="1.900" />
      <circle cx="6.500" cy="11.250" r="1.900" />
    </>,
  ),
  sidebar: icon(
    <>
      <rect x="2" y="2.750" width="12" height="10.500" rx="2" />
      <path d="M6 2.750v10.500" />
    </>,
  ),
  inspector: icon(
    <>
      <rect x="2" y="2.750" width="12" height="10.500" rx="2" />
      <path d="M10 2.750v10.500" />
    </>,
  ),
  refresh: icon(<path d="M13 3.250v3.250H9.750M12.700 6.400A5 5 0 103 9.250" />),
  terminal: icon(<path d="M3 4.500l3.500 3.500L3 11.500M8 12h5" />),
  file: icon(
    <path d="M9 2.250H4.750A1.250 1.250 0 003.500 3.500v9a1.250 1.250 0 001.250 1.250h6.500a1.250 1.250 0 001.250-1.250V5.750zM9 2.250v3.500h3.500" />,
  ),
  pencil: icon(<path d="M9.750 4l2.250 2.250M3 13l.6-2.700 7.150-7.150a1.200 1.200 0 011.700 0l.4.4a1.200 1.200 0 010 1.700L5.700 12.400z" />),
  globe: icon(
    <>
      <circle cx="8" cy="8" r="5.500" />
      <path d="M2.500 8h11M8 2.500c3.300 3.300 3.300 7.700 0 11M8 2.500c-3.300 3.300-3.300 7.700 0 11" />
    </>,
  ),
  agent: icon(
    <>
      <circle cx="4" cy="4" r="1.600" />
      <circle cx="12" cy="8" r="1.600" />
      <circle cx="4" cy="12" r="1.600" />
      <path d="M4 5.600v4.800M5.600 4h1.900a2 2 0 012 2v.2a1.800 1.800 0 001 1.600" />
    </>,
  ),
  plan: icon(<path d="M2.500 4.250l1 1 1.750-2M2.500 9.250l1 1 1.750-2M8 4.500h5.500M8 9.500h5.500M8 12.750h3.500" />),
  question: icon(
    <>
      <circle cx="8" cy="8" r="5.500" />
      <path d="M6.400 6.500a1.650 1.650 0 113.100.8c-.4.7-1.500.9-1.500 1.900M8 11.200v.05" />
    </>,
  ),
  skill: icon(<path d="M8.750 2L3.500 9h4l-.5 5 5.250-7h-4z" />),
  image: icon(
    <>
      <rect x="2" y="3" width="12" height="10" rx="1.500" />
      <circle cx="5.500" cy="6.250" r="1" />
      <path d="M2.500 11.500l3.250-3 2.250 2 2.500-2.750 3 3" />
    </>,
  ),
  plug: icon(<path d="M5.750 2.500v3M10.250 2.500v3M4 5.500h8v2.250a4 4 0 01-8 0zM8 11.750v2" />),
  tool: icon(
    <path d="M10.200 2.600a3.500 3.500 0 00-3.500 4.600L2.900 11a1.480 1.480 0 002.100 2.100l3.800-3.800a3.500 3.500 0 004.600-3.500l-2 1.300-1.700-.8-.2-1.900z" />,
  ),
  thinking: icon(
    <path d="M8 2.250c.4 3.200 2.150 5.050 5.500 5.750-3.350.7-5.100 2.550-5.500 5.750C7.600 10.550 5.850 8.700 2.500 8c3.350-.7 5.100-2.550 5.500-5.750z" />,
  ),
  note: icon(<path d="M3 3.750h10v7H8l-2.750 2.500v-2.500H3z" />),
  minimize: icon(<path d="M3.500 8.500h9" />),
  maximize: icon(<rect x="3.750" y="3.750" width="8.500" height="8.500" rx="1.500" />),
};

export const toolIcon: Record<ToolKind, typeof Icon.tool> = {
  shell: Icon.terminal,
  read: Icon.file,
  edit: Icon.pencil,
  search: Icon.search,
  web: Icon.globe,
  agent: Icon.agent,
  plan: Icon.plan,
  question: Icon.question,
  skill: Icon.skill,
  image: Icon.image,
  mcp: Icon.plug,
  other: Icon.tool,
};

/** Mark of a harness in its own color. */
export function HarnessMark({ harness }: { harness: string }) {
  return (
    <svg className={`mark mark-${harness}`} viewBox="0 0 16 16" width="16" height="16" aria-hidden>
      {harness === "claude" ? (
        <g stroke="currentColor" strokeWidth="1.7" strokeLinecap="round">
          <path d="M8 2.500v11M2.500 8h11M4.100 4.100l7.800 7.800M11.900 4.100l-7.800 7.800" />
        </g>
      ) : (
        <g
          fill="none"
          stroke="currentColor"
          strokeWidth="1.500"
          strokeLinecap="round"
          strokeLinejoin="round"
        >
          <path d="M8 1.900l5.300 3.050v6.100L8 14.100l-5.300-3.050v-6.100z" />
          <path d="M5.700 6.300L7.400 8 5.700 9.700M8.600 9.900h2" />
        </g>
      )}
    </svg>
  );
}
