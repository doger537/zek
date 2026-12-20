import type { Block, BlockEntry, Connector, Point } from './workspace';

export const blockNames: Record<Block['kind'], string> = {
  idea: 'Идея', note: 'Стикер', text: 'Текст', link: 'Ссылка', arrow: 'Стрелка', image: 'Изображение',
  group: 'Группа', section: 'Секция', stroke: 'Штрих', file: 'Файл',
};
export const paints: Record<Block['color'], { label: string; paper: string; ink: string }> = {
  slate: { label: 'Серый', paper: '#f1f3f6', ink: '#34445b' },
  blue: { label: 'Голубой', paper: '#dcecff', ink: '#3971d0' },
  green: { label: 'Зелёный', paper: '#ddefbc', ink: '#437926' },
  amber: { label: 'Жёлтый', paper: '#fff3a8', ink: '#9c680d' },
  violet: { label: 'Лиловый', paper: '#e9dcff', ink: '#7654c7' },
  rose: { label: 'Розовый', paper: '#ffd8e5', ink: '#bf416c' },
  peach: { label: 'Персиковый', paper: '#ffdfc0', ink: '#b56034' },
  mint: { label: 'Мятный', paper: '#c9f0e3', ink: '#267a68' },
};

export const clamp = (value: number, low: number, high: number) => Math.round(Math.min(high, Math.max(low, value)));
export const distance = (a: Point, b: Point) => Math.hypot(a.x - b.x, a.y - b.y);
export const midpoint = (a: Point, b: Point): Point => ({ x: Math.round((a.x + b.x) / 2), y: Math.round((a.y + b.y) / 2) });
export const isContainer = (block: Block) => block.kind === 'group' || block.kind === 'section';
export const isConnectable = (block: Block) => block.kind !== 'arrow' && block.kind !== 'stroke';
export const boundedPoint = ({ x, y }: Point): Point => ({ x: clamp(x, 0, 12500), y: clamp(y, 0, 10500) });

export function newBlock(kind: Block['kind'], point: Point, color: Block['color']): Block {
  const frame = kind === 'group' || kind === 'section';
  const width = frame ? 450 : kind === 'image' ? 255 : kind === 'note' ? 162 : 195;
  const height = frame ? 255 : kind === 'image' ? 200 : kind === 'note' ? 162 : 110;
  return { kind, title: blockNames[kind], text: '', x: clamp(point.x, 0, 2200), y: clamp(point.y, 0, 1600), width, height, color, from: null, to: null };
}

export function locate(block: Block, board: Map<string, Block>) {
  let { x, y } = block;
  let parent = block.parent ? board.get(block.parent) : undefined;
  let depth = 0;
  while (parent && depth < 4) {
    x += parent.x; y += parent.y; depth += 1;
    parent = parent.parent ? board.get(parent.parent) : undefined;
  }
  return { x, y, depth };
}

type Rectangle = Point & { width: number; height: number };

/** Return a nearby clear place for picker imports. Drops keep their explicit position. */
export function importPosition(preferred: Point, size: Pick<Rectangle, 'width' | 'height'>, occupied: Rectangle[]): Point {
  const offsets = [{ x: 0, y: 0 }, { x: 0, y: 1 }, { x: -1, y: 0 }, { x: 0, y: -1 }, { x: -1, y: 1 },
    { x: -1, y: -1 }, { x: 1, y: 0 }, { x: 1, y: 1 }, { x: 1, y: -1 }];
  for (let ring = 1; ring <= 4; ring++) {
    for (const offset of offsets) {
      const x = clamp(preferred.x + offset.x * (size.width + 22) * ring, 0, 2200);
      const y = clamp(preferred.y + offset.y * (size.height + 22) * ring, 0, 1600);
      if (!occupied.some((rect) => x < rect.x + rect.width + 8 && x + size.width > rect.x - 8
        && y < rect.y + rect.height + 8 && y + size.height > rect.y - 8)) return { x, y };
    }
  }
  return { x: clamp(preferred.x, 0, 2200), y: clamp(preferred.y, 0, 1600) };
}

export function hitNode(nodes: BlockEntry[], board: Map<string, Block>, point: Point, except?: string | null) {
  const hit = nodes.filter(({ id }) => {
    const block = board.get(id);
    if (!block || id === except || !isConnectable(block)) return false;
    const { x, y } = locate(block, board);
    return point.x >= x - 10 && point.x <= x + block.width + 10 && point.y >= y - 10 && point.y <= y + block.height + 10;
  });
  return hit.reverse().find((entry) => !isContainer(entry.item.data)) ?? hit[0];
}

function center(block: Block, board: Map<string, Block>): Point {
  const { x, y } = locate(block, board);
  return { x: x + block.width / 2, y: y + block.height / 2 };
}

function anchor(block: Block | undefined, origin: Point, target: Point): Point {
  if (!block) return origin;
  const dx = target.x - origin.x, dy = target.y - origin.y;
  if (Math.abs(dx / block.width) >= Math.abs(dy / block.height)) {
    return { x: origin.x + (dx < 0 ? -1 : 1) * block.width / 2, y: origin.y };
  }
  return { x: origin.x, y: origin.y + (dy < 0 ? -1 : 1) * block.height / 2 };
}

export function resolveRoute(block: Block, board: Map<string, Block>): Connector {
  const from = board.get(block.from ?? ''), to = board.get(block.to ?? '');
  const origin = from ? center(from, board) : block.connector?.start ?? { x: block.x, y: block.y };
  const target = to ? center(to, board) : block.connector?.end ?? { x: block.x + 110, y: block.y + 60 };
  const start = anchor(from, origin, target), end = anchor(to, target, origin);
  return { start, end, bend: block.connector?.bend ?? midpoint(start, end), style: block.connector?.style ?? 'elbow' };
}

const xy = (point: Point) => `${point.x} ${point.y}`;
function toward(from: Point, to: Point, amount: number): Point {
  const ratio = amount / Math.max(1, distance(from, to));
  return { x: from.x + (to.x - from.x) * ratio, y: from.y + (to.y - from.y) * ratio };
}

export function connectorPath({ start, end, bend, style }: Connector) {
  if (style === 'straight') return `M ${xy(start)} L ${xy(end)}`;
  if (style === 'curve') {
    // For a quadratic curve its control point is not on the curve. This makes the actual midpoint reach the visible handle.
    const control = { x: 2 * bend.x - (start.x + end.x) / 2, y: 2 * bend.y - (start.y + end.y) / 2 };
    return `M ${xy(start)} Q ${xy(control)} ${xy(end)}`;
  }
  const points = [start, { x: bend.x, y: start.y }, { x: bend.x, y: end.y }, end];
  let path = `M ${xy(start)}`;
  for (let index = 1; index < points.length - 1; index++) {
    const current = points[index]!, previous = points[index - 1]!, next = points[index + 1]!;
    const radius = Math.min(14, distance(current, previous) / 2, distance(current, next) / 2);
    if (radius === 0) path += ` L ${xy(current)}`;
    else path += ` L ${xy(toward(current, previous, radius))} Q ${xy(current)} ${xy(toward(current, next, radius))}`;
  }
  return `${path} L ${xy(end)}`;
}

export function smoothInk(points: Point[]) {
  const first = points[0], last = points.at(-1);
  if (!first || !last) return '';
  return `M ${xy(first)} ${points.slice(1).map((point, index) => `Q ${xy(points[index]!)} ${xy(midpoint(points[index]!, point))}`).join(' ')} L ${xy(last)}`;
}

export function inkBlock(points: Point[], color: Block['color']): Block {
  const x = clamp(Math.min(...points.map((p) => p.x)), 0, 2200), y = clamp(Math.min(...points.map((p) => p.y)), 0, 1600);
  const width = clamp(Math.max(...points.map((p) => p.x)) - x + 1, 2, 2720);
  const height = clamp(Math.max(...points.map((p) => p.y)) - y + 1, 2, 2020);
  return { ...newBlock('stroke', { x, y }, color), width, height,
    ink: points.map((p) => ({ x: clamp((p.x - x) * 1000 / width, 0, 1000), y: clamp((p.y - y) * 1000 / height, 0, 1000) })) };
}
