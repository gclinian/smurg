// Line icons on a 16px grid, 1.5px strokes, currentColor. Decorative unless given a label.
import type { ReactNode } from 'react';

const paths: Record<string, ReactNode> = {
  plus: <path d="M8 3v10M3 8h10" />,
  home: <path d="M2.5 7.25L8 2.5l5.5 4.75M4 6.25v7h3v-3.5h2v3.5h3v-7" />,
  logout: <path d="M6.25 2.75h-2.5a1 1 0 0 0-1 1v8.5a1 1 0 0 0 1 1h2.5M10 5l3 3-3 3M13 8H6.25" />,
  close: <path d="M4 4l8 8M12 4l-8 8" />,
  power: <path d="M8 1.75v5.5M4.6 3.9a5.25 5.25 0 1 0 6.8 0" />,
  terminal: (
    <>
      <rect x="1.75" y="2.75" width="12.5" height="10.5" rx="1.5" />
      <path d="M4.5 6l2 2-2 2M8 10.5h3.5" />
    </>
  ),
  inbox: (
    <>
      <path d="M2 9l1.6-5.2A1 1 0 0 1 4.55 3h6.9a1 1 0 0 1 .95.8L14 9v3.25a.75.75 0 0 1-.75.75H2.75A.75.75 0 0 1 2 12.25z" />
      <path d="M2 9h3.25l.75 1.5h4l.75-1.5H14" />
    </>
  ),
  mail: (
    <>
      <rect x="1.75" y="3.25" width="12.5" height="9.5" rx="1.25" />
      <path d="M2.25 4l5.75 4.5L13.75 4" />
    </>
  ),
  tasks: <path d="M6.5 4h7M6.5 8h7M6.5 12h7M2.5 4l.9.9L5 3.3M2.5 8l.9.9L5 7.3M2.5 12l.9.9L5 11.3" />,
  code: <path d="M5.5 4.5L2 8l3.5 3.5M10.5 4.5L14 8l-3.5 3.5M9 3l-2 10" />,
  // A gear: six teeth around a hub (the outline is computed: tooth tops at r 6.5, the rim at r 4.8).
  settings: (
    <>
      <circle cx="8" cy="8" r="2" />
      <path d="M6.47 3.45L6.58 1.66h2.84L9.53 3.45 11.17 4.4 12.78 3.6 14.2 6.06 12.71 7.05v1.9L14.2 9.94 12.78 12.4 11.17 11.6 9.53 12.55 9.42 14.34H6.58L6.47 12.55 4.83 11.6 3.22 12.4 1.8 9.94 3.29 8.95v-1.9L1.8 6.06 3.22 3.6 4.83 4.4z" />
    </>
  ),
  // Two sliders: the settings of one thing (a workspace), beside the gear of the person's own.
  sliders: <path d="M2 5h12M2 11h12M10 3v4M6 9v4" />,
  split: (
    <>
      <rect x="1.75" y="2.75" width="12.5" height="10.5" rx="1.5" />
      <path d="M8 2.75v10.5" />
    </>
  ),
  copy: (
    <>
      <rect x="5.25" y="5.25" width="8" height="8" rx="1.25" />
      <path d="M10.75 5.25V3.5a.75.75 0 0 0-.75-.75H3.5a.75.75 0 0 0-.75.75V10c0 .41.34.75.75.75h1.75" />
    </>
  ),
  folder: <path d="M1.75 4.25c0-.55.45-1 1-1h3.2l1.3 1.5h6c.55 0 1 .45 1 1v6.5c0 .55-.45 1-1 1H2.75c-.55 0-1-.45-1-1z" />,
  file: (
    <>
      <path d="M3.75 1.75h5.5l3 3v9.5H3.75z" />
      <path d="M9.25 1.75v3h3" />
    </>
  ),
  arrowLeft: <path d="M7 3.5L2.5 8 7 12.5M2.75 8h10.75" />,
  chevronRight: <path d="M6 3.5L10.5 8 6 12.5" />,
  chevronDown: <path d="M3.5 6L8 10.5 12.5 6" />,
  refresh: <path d="M13 3.5v3h-3M3 12.5v-3h3M12.6 6.5A5 5 0 0 0 3.5 5M3.4 9.5a5 5 0 0 0 9.1 1.5" />,
  eye: (
    <>
      <path d="M1.5 8S4 3.5 8 3.5 14.5 8 14.5 8 12 12.5 8 12.5 1.5 8 1.5 8z" />
      <circle cx="8" cy="8" r="2" />
    </>
  ),
  lock: (
    <>
      <rect x="3.25" y="7" width="9.5" height="6.75" rx="1.25" />
      <path d="M5.25 7V5a2.75 2.75 0 0 1 5.5 0v2" />
    </>
  ),
  link: <path d="M7 9a2.5 2.5 0 0 0 3.5 0l2.25-2.25a2.5 2.5 0 0 0-3.5-3.5L8.5 4M9 7a2.5 2.5 0 0 0-3.5 0L3.25 9.25a2.5 2.5 0 0 0 3.5 3.5L7.5 12" />,
  person: (
    <>
      <circle cx="8" cy="5.25" r="2.75" />
      <path d="M2.5 14c.6-2.9 2.8-4.5 5.5-4.5s4.9 1.6 5.5 4.5" />
    </>
  ),
  laptop: <path d="M3 3.75h10v6.5H3zM1.5 12.25h13" />,
  branch: (
    <>
      <circle cx="4.5" cy="3.75" r="1.5" />
      <circle cx="4.5" cy="12.25" r="1.5" />
      <circle cx="11.5" cy="5.5" r="1.5" />
      <path d="M4.5 5.25v5.5M11.5 7c0 2.5-2.5 2.75-7 3.75" />
    </>
  ),
  reply: <path d="M6.5 4L2.5 8l4 4M2.75 8h6.5a4.25 4.25 0 0 1 4.25 4.25v.25" />,
  filePlus: (
    <>
      <path d="M9 1.75H4.25a1 1 0 0 0-1 1v10.5a1 1 0 0 0 1 1h7.5a1 1 0 0 0 1-1V5.5z" />
      <path d="M8 7.5v4M6 9.5h4" />
    </>
  ),
  folderPlus: (
    <>
      <path d="M1.75 4.25a1 1 0 0 1 1-1h3.1l1.4 1.5h6a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1H2.75a1 1 0 0 1-1-1z" />
      <path d="M8 7v4M6 9h4" />
    </>
  ),
  pencil: <path d="M10.75 2.75l2.5 2.5L6 12.5l-3.25.75.75-3.25zM9.25 4.25l2.5 2.5" />,
  trash: <path d="M2.75 4.25h10.5M6.25 4.25V2.75h3.5v1.5M4 4.25l.6 9a1 1 0 0 0 1 .95h4.8a1 1 0 0 0 1-.95l.6-9M6.75 6.75v4.75M9.25 6.75v4.75" />,
};

export type IconName = keyof typeof paths;

export function Icon({ name, label, size = 16 }: { name: IconName; label?: string; size?: number }) {
  return (
    <svg
      className="icon"
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      role={label ? 'img' : undefined}
      aria-label={label}
      aria-hidden={label ? undefined : true}
      focusable="false"
    >
      {paths[name]}
    </svg>
  );
}
