const paths = {
  select: 'M5 3l13 9-6 1-2 6-5-16z',
  pan: 'M8 12V6a1.5 1.5 0 013 0v4-6a1.5 1.5 0 013 0v6-5a1.5 1.5 0 013 0v6-2a1.5 1.5 0 013 0v5a6 6 0 01-6 6h-1c-3 0-4.5-1-6-3l-2-3a1.5 1.5 0 012-2l1 1',
  idea: 'M4 5h16v14H4z M4 9h16 M9 9v10',
  note: 'M5 4h14v10l-5 5H5z M14 19v-5h5',
  text: 'M5 7V5h14v2 M12 5v14 M8 19h8',
  arrow: 'M4 18h5a3 3 0 003-3V9a3 3 0 013-3h5m-4-4 4 4-4 4',
  stroke: 'M4 19l1-5L16 3l5 5-11 11-6 1z M13 6l5 5 M5 14l5 5',
  file: 'M9 12l6-6a3 3 0 014 4l-8 8a5 5 0 01-7-7l8-8m-3 10 7-7',
  image: 'M4 4h16v16H4z M4 16l5-5 4 4 2-2 5 5 M15 8h.1',
  more: 'M12 5v14 M5 12h14',
  hide: 'm7 7 10 10M17 7 7 17',
  minus: 'M5 12h14',
  fit: 'M8 4H4v4 M16 4h4v4 M20 16v4h-4 M4 16v4h4',
  undo: 'M9 5l-5 4 5 4 M4 9h9c4 0 6 2 6 6v2',
  redo: 'm15 5 5 4-5 4 M20 9h-9c-4 0-6 2-6 6v2',
  menu: 'M4 6h16M4 12h16M4 18h16',
  link: 'm10 14 4-4m-7 1-2 2a4 4 0 005 5l2-2m5-3 2-2a4 4 0 00-5-5l-2 2',
  group: 'M3 7h14v13H3z M7 4h14v12',
  section: 'M8 4H4v4 M16 4h4v4 M20 16v4h-4 M4 16v4h4 M9 9h6v6H9z',
  template: 'M4 4h16v16H4z M4 9h16 M10 9v11',
} as const;

export type HolstIcon = keyof typeof paths;
export function Icon({ name }: { name: HolstIcon }) {
  return <svg viewBox="0 0 24 24" width="21" height="21" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={paths[name]} /></svg>;
}
