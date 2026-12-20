import { useEffect, useLayoutEffect, useRef, useState, type ReactNode, type PointerEvent as CanvasPointer } from 'react';
import { Icon, type HolstIcon } from './HolstIcons';
import { HolstInspector } from './HolstInspector';
import { base64, picture, isPicture, saveDownload } from './holst-files';
import { blockNames, boundedPoint, clamp, connectorPath, distance, hitNode, importPosition, inkBlock, isContainer, locate, midpoint, newBlock, paints, resolveRoute, smoothInk } from './holst-geometry';
import { colors, editable, isBlock, versionOf, type Block, type BlockEntry, type Connector, type Point, type Submit, type Workspace } from './workspace';
import './holst.css';

type Tool = 'select' | 'pan' | 'idea' | 'note' | 'text' | 'arrow' | 'stroke' | 'link' | 'group' | 'section';
type Handle = 'start' | 'end' | 'bend';
type Start = { pointer: number; point: Point };
type Gesture = Start & (
  | { type: 'pan'; screen: Point; scroll: Point }
  | { type: 'move' | 'resize'; entry: BlockEntry }
  | { type: 'arrow'; from: string | null; end: Point }
  | { type: 'handle'; entry: BlockEntry; handle: Handle; route: Connector }
  | { type: 'ink'; points: Point[] }
);
type Preview = { entry: BlockEntry; block: Block };
const tools: [Tool, string][] = [
  ['select', 'Выбор (V)'], ['pan', 'Рука (H)'], ['idea', 'Блок (B)'], ['note', 'Стикер (N)'], ['text', 'Текст (T)'],
  ['arrow', 'Стрелка (A)'], ['stroke', 'Карандаш (P)'],
];
const shortcuts: Record<string, Tool> = { v: 'select', h: 'pan', b: 'idea', n: 'note', t: 'text', a: 'arrow', p: 'stroke' };
const toolTip: Record<Tool, string> = {
  select: 'Выбери объект · двойной щелчок для редактирования', pan: 'Потяни холст, чтобы сдвинуть вид',
  idea: 'Щёлкни по холсту, чтобы добавить блок', note: 'Выбери цвет и поставь стикер', text: 'Щёлкни по холсту и начни писать',
  arrow: 'Потяни от начала к концу · к краям блоков можно привязаться', stroke: 'Нажми и веди, чтобы нарисовать штрих',
  link: 'Щёлкни по холсту, чтобы добавить ссылку', group: 'Щёлкни по холсту, чтобы добавить группу', section: 'Щёлкни по холсту, чтобы добавить секцию',
};

function ToolButton({ name, label, children, active, ...props }: React.ComponentProps<'button'> & { name: HolstIcon; label: string; active?: boolean }) {
  return <button type="button" {...props} aria-label={label} aria-pressed={active} data-tooltip={label} className={`holst-icon${active ? ' is-active' : ''}`}><Icon name={name} />{children}</button>;
}

interface Props {
  workspace: Workspace;
  submit: Submit;
  busy: boolean;
  roomSelector: ReactNode;
  status: ReactNode;
  download: (id: string) => Promise<{ name: string; data: string }>;
}

export function Holst({ workspace, submit, busy, roomSelector, status, download }: Props) {
  const editableRole = editable(workspace.role);
  const [tool, setTool] = useState<Tool>('select');
  const [flyout, setFlyout] = useState<'note' | 'stroke' | 'more' | null>(null);
  const [color, setColor] = useState<Block['color']>('amber');
  const [inkColor, setInkColor] = useState<Block['color']>('slate');
  const [zoom, setZoom] = useState(1);
  const [selection, setSelection] = useState('');
  const [editor, showEditor] = useState(false);
  const [focusText, requestTextFocus] = useState(0);
  const [preview, setPreview] = useState<Preview | null>(null);
  const [trace, setTrace] = useState<Point[]>([]);
  const [newArrow, setNewArrow] = useState<Connector | null>(null);
  const [working, setWorking] = useState(false);
  const [localNotice, setLocalNotice] = useState('');
  const scroll = useRef<HTMLDivElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  const imageInput = useRef<HTMLInputElement>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const flushInspector = useRef<() => void>(() => {});
  const gesture = useRef<Gesture | null>(null);
  const lastPick = useRef<{ id: string; at: number; point: Point } | null>(null);
  const zoomAnchor = useRef<{ board: Point; viewport: Point } | null>(null);
  const transfer = useRef(false);

  const entries = workspace.entries.filter(isBlock);
  const nodes = entries.filter((entry) => !entry.deleted && entry.item.data.kind !== 'arrow');
  const arrows = entries.filter((entry) => !entry.deleted && entry.item.data.kind === 'arrow');
  const blocks = new Map(nodes.map((entry) => [entry.id, preview?.entry.id === entry.id ? preview.block : entry.item.data]));
  const deleted = entries.filter((entry) => entry.deleted);
  const selected = entries.find((entry) => entry.id === selection);
  const canChange = editableRole && !busy && !working;
  const canUndo = canChange && selected?.last_actor === workspace.actor_id;
  const bounds = [...nodes.map((entry) => {
    const value = blocks.get(entry.id)!;
    const point = locate(value, blocks);
    return { x: point.x + value.width, y: point.y + value.height };
  }), ...arrows.flatMap((entry) => {
    const route = resolveRoute(entry.item.data, blocks);
    return [route.start, route.end, route.bend];
  })];
  const viewportWidth = Math.max(2720, ...bounds.map((p) => p.x + 80));
  const viewportHeight = Math.max(2020, ...bounds.map((p) => p.y + 80));

  function pointAt(clientX: number, clientY: number): Point {
    const rect = stage.current?.getBoundingClientRect();
    return boundedPoint({ x: (clientX - (rect?.left ?? 0)) / zoom, y: (clientY - (rect?.top ?? 0)) / zoom });
  }
  function centerOfView() {
    const rect = scroll.current?.getBoundingClientRect();
    return rect ? pointAt(rect.left + rect.width * 0.48, rect.top + rect.height * 0.46) : { x: 200, y: 140 };
  }
  function adjustZoom(value: number, clientX?: number, clientY?: number) {
    const rect = scroll.current?.getBoundingClientRect();
    const next = Math.min(2.5, Math.max(0.25, value));
    if (!rect || next === zoom) return;
    const x = clientX ?? rect.left + rect.width / 2, y = clientY ?? rect.top + rect.height / 2;
    zoomAnchor.current = { board: pointAt(x, y), viewport: { x: x - rect.left, y: y - rect.top } };
    setZoom(next);
  }
  useLayoutEffect(() => {
    if (!zoomAnchor.current || !scroll.current) return;
    const { board, viewport } = zoomAnchor.current;
    scroll.current.scrollLeft = board.x * zoom - viewport.x;
    scroll.current.scrollTop = board.y * zoom - viewport.y;
    zoomAnchor.current = null;
  }, [zoom]);
  useEffect(() => {
    const viewport = scroll.current;
    if (!viewport) return;
    function wheel(event: WheelEvent) {
      if (!event.ctrlKey && !event.metaKey) return;
      event.preventDefault();
      adjustZoom(zoom * (event.deltaY < 0 ? 1.12 : 0.89), event.clientX, event.clientY);
    }
    viewport.addEventListener('wheel', wheel, { passive: false });
    return () => viewport.removeEventListener('wheel', wheel);
  });

  function choose(next: Tool) {
    if (!editableRole && next !== 'select' && next !== 'pan') return;
    setTool(next);
    setFlyout(next === 'note' || next === 'stroke' ? next : null);
    if (next !== 'select' && next !== 'pan') closeInspector();
  }
  function select(entry: string, editText = false) {
    if (selection && selection !== entry) flushInspector.current();
    setSelection(entry);
    showEditor(true);
    requestTextFocus((value) => editText ? value + 1 : 0);
  }
  function closeInspector() { flushInspector.current(); showEditor(false); }
  async function add(block: Block, inspect = true) {
    const receipt = await submit({ operation: 'create_block', block });
    if (receipt && inspect) {
      select(receipt.resource_id, block.kind === 'text' || block.kind === 'note' || block.kind === 'idea');
      setTool('select');
    }
  }
  function startGesture(event: CanvasPointer, next: Gesture) {
    gesture.current = next;
    stage.current?.setPointerCapture(event.pointerId);
    event.preventDefault();
  }
  function down(event: CanvasPointer<HTMLDivElement>) {
    if (event.button !== 0 && event.button !== 1 || gesture.current) return;
    scroll.current?.focus({ preventScroll: true });
    const point = pointAt(event.clientX, event.clientY);
    const start = { pointer: event.pointerId, point };
    if (tool === 'pan' || event.button === 1) {
      startGesture(event, { ...start, type: 'pan', screen: { x: event.clientX, y: event.clientY }, scroll: { x: scroll.current?.scrollLeft ?? 0, y: scroll.current?.scrollTop ?? 0 } });
      return;
    }
    if (tool === 'select') { closeInspector(); setSelection(''); setFlyout(null); return; }
    if (!canChange) return;
    setFlyout(null);
    if (tool === 'stroke') {
      setTrace([point]);
      startGesture(event, { ...start, type: 'ink', points: [point] });
    } else if (tool === 'arrow') {
      startGesture(event, { ...start, type: 'arrow', from: hitNode(nodes, blocks, point)?.id ?? null, end: point });
    } else {
      void add(newBlock(tool, point, tool === 'note' ? color : tool === 'idea' ? 'blue' : 'slate'));
    }
  }
  function beginNode(event: CanvasPointer, entry: BlockEntry, type: 'move' | 'resize' = 'move') {
    if (tool !== 'select' || event.button !== 0) return;
    event.stopPropagation();
    const point = pointAt(event.clientX, event.clientY);
    const now = performance.now();
    const previous = lastPick.current;
    const double = type === 'move' && previous?.id === entry.id && now - previous.at < 420 && distance(previous.point, point) < 8;
    lastPick.current = type === 'move' && !double ? { id: entry.id, at: now, point } : null;
    select(entry.id, double);
    if (canChange && !double) startGesture(event, { type, entry, pointer: event.pointerId, point });
  }
  function movedBlock(current: Extract<Gesture, { type: 'move' | 'resize' }>, point: Point): Block {
    const block = current.entry.item.data;
    const dx = point.x - current.point.x, dy = point.y - current.point.y;
    if (current.type === 'move') return { ...block, x: clamp(block.x + dx, 0, 2200), y: clamp(block.y + dy, 0, 1600) };
    return { ...block, width: clamp(block.width + dx, 140, 520), height: clamp(block.height + dy, 90, 420) };
  }
  function editRoute(current: Extract<Gesture, { type: 'handle' }>, point: Point, snap: boolean): Block {
    const saved = current.entry.item.data;
    const route = { ...current.route, [current.handle]: point };
    const value = { ...saved, connector: { ...route, start: boundedPoint(route.start), end: boundedPoint(route.end), bend: boundedPoint(route.bend) } };
    if (current.handle === 'start') value.from = snap ? hitNode(nodes, blocks, point, saved.to)?.id ?? null : null;
    if (current.handle === 'end') value.to = snap ? hitNode(nodes, blocks, point, saved.from)?.id ?? null : null;
    return value;
  }
  function move(event: CanvasPointer<HTMLDivElement>) {
    const current = gesture.current;
    if (!current || current.pointer !== event.pointerId) return;
    const point = pointAt(event.clientX, event.clientY);
    switch (current.type) {
      case 'pan':
        scroll.current?.scrollTo(current.scroll.x + current.screen.x - event.clientX, current.scroll.y + current.screen.y - event.clientY);
        break;
      case 'ink': {
        if (current.points.length === 512) break;
        if (distance(point, current.points.at(-1)!) >= 2 / zoom) {
          current.points.push(point); setTrace([...current.points]);
        }
        break;
      }
      case 'arrow': {
        current.end = point;
        const from = blocks.get(current.from ?? '');
        const draft = { ...newBlock('arrow', current.point, 'slate'), from: current.from, connector: { start: current.point, end: point, bend: midpoint(current.point, point), style: 'elbow' as const } };
        setNewArrow(resolveRoute(draft, from ? blocks : new Map()));
        break;
      }
      case 'handle': setPreview({ entry: current.entry, block: editRoute(current, point, true) }); break;
      default: setPreview({ entry: current.entry, block: movedBlock(current, point) });
    }
  }
  function cancel() {
    gesture.current = null;
    setPreview(null); setTrace([]); setNewArrow(null);
  }
  function up(event: CanvasPointer<HTMLDivElement>) {
    const current = gesture.current;
    if (!current || current.pointer !== event.pointerId) return;
    const point = pointAt(event.clientX, event.clientY);
    cancel();
    if (!canChange || current.type === 'pan') return;
    if (current.type === 'ink') {
      if (current.points.length === 1) current.points.push({ x: current.point.x + 1, y: current.point.y + 1 });
      void add(inkBlock(current.points, inkColor), false);
      return;
    }
    if (distance(current.point, point) < 3) return;
    if (current.type === 'arrow') {
      const to = hitNode(nodes, blocks, point, current.from)?.id ?? null;
      void add({ ...newBlock('arrow', current.point, 'slate'), from: current.from, to, connector: { start: current.point, end: point, bend: midpoint(current.point, point), style: 'elbow' } });
      return;
    }
    const block = current.type === 'handle' ? editRoute(current, point, true) : movedBlock(current, point);
    void submit({ operation: 'update_block', ...versionOf(current.entry), block });
  }

  async function importFiles(files: File[], mode: 'auto' | 'photo' | 'file', dropAt?: Point) {
    if (!canChange || transfer.current || !files.length) return;
    transfer.current = true;
    setWorking(true); setLocalNotice('Импорт…');
    let saved = 0;
    let error = '';
    const start = dropAt ?? centerOfView();
    const occupied = nodes.map(({ item }) => ({ ...locate(item.data, blocks), width: item.data.width, height: item.data.height }));
    try {
      for (const file of files.slice(0, 12)) {
        const imageFile = mode === 'photo' || mode === 'auto' && isPicture(file);
        const size = imageFile ? { width: 255, height: 200 } : { width: 235, height: 110 };
        const point = dropAt && saved === 0 ? { x: clamp(start.x, 0, 2200), y: clamp(start.y, 0, 1600) } : importPosition(start, size, occupied);
        let receipt;
        if (imageFile) {
          const image = await picture(file);
          const title = file.name && new TextEncoder().encode(file.name).length <= 200 ? file.name : 'Изображение';
          receipt = await submit({ operation: 'create_block', block: { ...newBlock('image', point, 'slate'), image, title } });
        } else {
          if (!file.size || file.size > 2 * 1024 * 1024) throw new Error('Файл должен быть не больше 2 МиБ и не пустым.');
          receipt = await submit({ operation: 'import_file', name: file.name, data: await base64(file), ...point });
        }
        if (!receipt) break;
        occupied.push({ ...point, ...size, depth: 0 });
        setSelection(receipt.resource_id);
        requestTextFocus(0);
        saved += 1;
      }
    } catch (reason) { error = reason instanceof Error ? reason.message : 'Не удалось загрузить файл.'; }
    finally {
      transfer.current = false;
      setWorking(false);
      setLocalNotice(error || (saved > 0 ? `На холст добавлено: ${saved}` + (files.length > 12 ? ' (до 12 за один раз)' : '') : ''));
    }
  }

  async function downloadSelected() {
    if (!selected?.item.data.attachment || selected.deleted || transfer.current) return;
    transfer.current = true;
    try { saveDownload(await download(selected.id)); }
    catch { setLocalNotice('Вложение недоступно. Проверь подключение и права комнаты.'); }
    finally { transfer.current = false; }
  }

  return <div className="holst-editor" onKeyDown={(event) => {
    if (event.ctrlKey || event.metaKey || event.altKey || (event.target as HTMLElement).closest('input, textarea, select, [contenteditable]')) return;
    const next = shortcuts[event.key.toLowerCase()] ?? shortcuts[event.code.replace(/^Key/, '').toLowerCase()];
    if (next) { event.preventDefault(); choose(next); }
    if (event.key === 'Escape') { cancel(); closeInspector(); setFlyout(null); setSelection(''); setTool('select'); }
  }} onPaste={(event) => {
    if ((event.target as HTMLElement).closest('input, textarea, [contenteditable]')) return;
    const files = Array.from(event.clipboardData.files);
    if (files.length && canChange) { event.preventDefault(); void importFiles(files, 'auto'); }
  }}>
    <div className="holst-top">
      <div className="holst-top-group"><span className="holst-logo"><Icon name="section" /></span>{roomSelector}<span className="holst-divider" />
        <ToolButton name="undo" label="Отменить моё изменение" disabled={!canUndo || selected?.last_action === 'workspace.block_undone'} onClick={() => selected && void submit({ operation: 'undo_block', ...versionOf(selected) })} />
        <ToolButton name="redo" label="Повторить изменение" disabled={!canUndo || selected?.last_action !== 'workspace.block_undone'} onClick={() => selected && void submit({ operation: 'redo_block', ...versionOf(selected) })} />
        <span className="holst-save">{status}{localNotice && <span role="status">{localNotice}</span>}</span>
      </div>
      <div className="holst-top-group holst-view-controls">
        {!editableRole && <span className="holst-readonly">Просмотр</span>}
        <ToolButton name="minus" label="Уменьшить масштаб" disabled={zoom <= 0.25} onClick={() => adjustZoom(zoom / 1.2)} />
        <button type="button" className="holst-zoom" data-tooltip="Вернуть масштаб 100%" onClick={() => adjustZoom(1)}>{Math.round(zoom * 100)}%</button>
        <ToolButton name="more" label="Увеличить масштаб" disabled={zoom >= 2.5} onClick={() => adjustZoom(zoom * 1.2)} />
        <ToolButton name="fit" label="Показать весь холст" onClick={() => {
          const viewport = scroll.current;
          if (!viewport) return;
          const fit = bounds.length ? Math.max(0.25, Math.min(1, (viewport.clientWidth - 110) / Math.max(...bounds.map((p) => p.x)), (viewport.clientHeight - 70) / Math.max(...bounds.map((p) => p.y)))) : 1;
          zoomAnchor.current = null; setZoom(fit); viewport.scrollTo(0, 0);
        }} />
      </div>
    </div>

    <div className="holst-work-area">
      <div className={`holst-scroll tool-${tool}`} ref={scroll} tabIndex={0} aria-label="Общий холст" onDragOver={(event) => { if (canChange && event.dataTransfer.types.includes('Files')) event.preventDefault(); }} onDrop={(event) => {
        if (!canChange || !event.dataTransfer.files.length) return;
        event.preventDefault();
        void importFiles(Array.from(event.dataTransfer.files), 'auto', pointAt(event.clientX, event.clientY));
      }}>
        <div className="holst-extent" style={{ width: viewportWidth * zoom, height: viewportHeight * zoom }}>
          <div className="holst-board" ref={stage} style={{ width: viewportWidth, height: viewportHeight, transform: `scale(${zoom})` }} onPointerDown={down} onPointerMove={move} onPointerUp={up} onPointerCancel={cancel}>
            <svg className="holst-wires" width={viewportWidth} height={viewportHeight} aria-label="Соединения и рисунки">
              <defs>{colors.map((value) => <marker key={value} id={`holst-tip-${value}`} markerWidth="8" markerHeight="8" refX="8" refY="4" orient="auto" viewBox="0 0 8 8"><path d="M1 1 7 4 1 7" stroke={paints[value].ink} strokeWidth="1.3" fill="none" strokeLinecap="round" strokeLinejoin="round" /></marker>)}</defs>
              {arrows.map((entry) => {
                const block = preview?.entry.id === entry.id ? preview.block : entry.item.data;
                const route = resolveRoute(block, blocks), path = connectorPath(route);
                const selectedArrow = entry.id === selection;
                return <g key={entry.id} aria-label={block.title} role="button" tabIndex={0} data-testid="holst-connector" onKeyDown={(event) => { if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); select(entry.id); } }}>
                  <path d={path} fill="none" stroke={paints[block.color].ink} strokeWidth={selectedArrow ? 2.4 : 1.8} markerEnd={`url(#holst-tip-${block.color})`} />
                  <path className="holst-wire-hit" d={path} fill="none" stroke="transparent" strokeWidth="16" onPointerDown={(event) => { if (tool === 'select' && event.button === 0) { event.stopPropagation(); select(entry.id); } }} />
                  {selectedArrow && canChange && (['start', 'bend', 'end'] as const).filter((handle) => handle !== 'bend' || route.style !== 'straight').map((handle) => {
                    const point = handle === 'bend' && route.style === 'elbow' ? { x: route.bend.x, y: (route.start.y + route.end.y) / 2 } : route[handle];
                    return <circle key={handle} data-testid={`connector-${handle}`} className="holst-wire-handle" cx={point.x} cy={point.y} r={6 / zoom} onPointerDown={(event) => {
                      if (tool !== 'select' || event.button !== 0) return;
                      event.stopPropagation();
                      startGesture(event, { type: 'handle', route, handle, entry, pointer: event.pointerId, point: pointAt(event.clientX, event.clientY) });
                    }} />;
                  })}
                </g>;
              })}
              {nodes.filter((entry) => entry.item.data.kind === 'stroke').map((entry) => {
                const block = blocks.get(entry.id)!;
                const start = locate(block, blocks);
                const path = smoothInk((block.ink ?? []).map((point) => ({ x: start.x + point.x * block.width / 1000, y: start.y + point.y * block.height / 1000 })));
                return <g key={entry.id} data-testid="holst-stroke" role="button" tabIndex={0} aria-label={block.title} onKeyDown={(event) => { if (event.key === 'Enter') select(entry.id); }}>
                  <path d={path} fill="none" stroke={paints[block.color].ink} strokeWidth={entry.id === selection ? 4 : 3} strokeLinecap="round" />
                  <path className="holst-wire-hit" d={path} fill="none" stroke="transparent" strokeWidth="15" onPointerDown={(event) => beginNode(event, entry)} />
                </g>;
              })}
              {newArrow && <path d={connectorPath(newArrow)} fill="none" stroke="#4866ed" strokeWidth="2" strokeDasharray="5 4" markerEnd="url(#holst-tip-blue)" />}
              {trace.length > 0 && <path d={smoothInk(trace)} fill="none" stroke={paints[inkColor].ink} strokeWidth="3" strokeLinecap="round" />}
            </svg>
            {nodes.filter((entry) => entry.item.data.kind !== 'stroke').map((entry) => {
              const block = blocks.get(entry.id)!;
              const placed = locate(block, blocks);
              return <div key={entry.id} role="button" tabIndex={0} aria-label={block.title} data-testid="holst-block" aria-pressed={entry.id === selection} className={`holst-tile tile-${block.kind}`}
                style={{ left: placed.x, top: placed.y, width: block.width, height: block.height, zIndex: (isContainer(block) ? 1 : entry.id === selection ? 14 : 8) + placed.depth, backgroundColor: block.kind === 'text' ? 'transparent' : paints[block.color].paper }}
                onPointerDown={(event) => beginNode(event, entry)} onDoubleClick={() => select(entry.id, true)} onKeyDown={(event) => { if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); select(entry.id, true); } }}>
                <small>{blockNames[block.kind]}</small><strong>{block.title}</strong>
                {block.image && <img draggable={false} src={`data:image/jpeg;base64,${block.image}`} alt={block.title} />}
                {block.attachment && <span className="holst-file-meta"><Icon name="file" /> {Math.ceil(block.attachment.size / 1024)} КиБ</span>}
                {block.text && <span>{block.text}</span>}
                {entry.id === selection && tool === 'select' && canChange && <button className="holst-resize" type="button" title="Изменить размер" aria-label="Изменить размер блока" onPointerDown={(event) => beginNode(event, entry, 'resize')} />}
              </div>;
            })}
          </div>
        </div>
      </div>

      <div className="holst-tools-wrap">
        <div className="holst-tools" role="toolbar" aria-label="Инструменты холста">
          {tools.map(([key, label]) => <ToolButton key={key} name={key} label={label} active={key === tool} disabled={!editableRole && key !== 'select' && key !== 'pan'} onClick={() => choose(key)} />)}
          <span className="holst-tool-divider" />
          <ToolButton name="image" label="Вставить фотографию" disabled={!canChange} onClick={() => imageInput.current?.click()} />
          <ToolButton name="file" label="Импортировать файл" disabled={!canChange} onClick={() => fileInput.current?.click()} />
          <ToolButton name="more" label="Больше инструментов" active={flyout === 'more'} onClick={() => setFlyout(flyout === 'more' ? null : 'more')} />
        </div>
        {(flyout === 'note' || flyout === 'stroke') && <div className="holst-flyout" aria-label="Палитра холста"><strong>{flyout === 'note' ? 'Стикеры' : 'Цвет карандаша'}</strong><div className="holst-swatches">{colors.map((value) => <button key={value} type="button" style={{ background: flyout === 'note' ? paints[value].paper : paints[value].ink }} title={paints[value].label} aria-label={paints[value].label} aria-pressed={value === (flyout === 'note' ? color : inkColor)} onClick={() => { if (flyout === 'note') setColor(value); else setInkColor(value); setFlyout(null); }} />)}</div></div>}
        {flyout === 'more' && <div className="holst-flyout holst-more"><strong>Больше инструментов</strong><div className="holst-tool-grid">
          {(['link', 'group', 'section'] as const).map((key) => <button key={key} type="button" disabled={!canChange} onClick={() => choose(key)}><Icon name={key} />{blockNames[key]}</button>)}
          <button type="button" disabled={!canChange} onClick={() => fileInput.current?.click()}><Icon name="file" />Файл</button>
          <button type="button" disabled={!canChange} onClick={() => imageInput.current?.click()}><Icon name="image" />Фото</button>
        </div><details><summary>Шаблоны</summary><div className="holst-template-list">{([['idea_review', 'Разбор идеи'], ['sprint_planning', 'Планирование спринта']] as const).map(([template, label]) => <button type="button" key={template} disabled={!canChange} onClick={async () => {
          const occupied = nodes.map(({ item }) => ({ ...locate(item.data, blocks), width: item.data.width, height: item.data.height }));
          const position = importPosition({ x: 92, y: 38 }, { width: 520, height: 215 }, occupied);
          const result = await submit({ operation: 'apply_template', template, position });
          if (result) { select(result.resource_id); setFlyout(null); setTool('select'); }
        }}>{label}</button>)}</div></details>
          {deleted.length > 0 && <details><summary>Удалённые блоки</summary><div className="holst-template-list">{deleted.map((entry) => <button key={entry.id} type="button" onClick={() => { select(entry.id); setFlyout(null); }}>{entry.item.data.title}</button>)}</div></details>}
        </div>}
      </div>

      {nodes.length === 0 && arrows.length === 0 && <div className="holst-empty-state"><span><Icon name="section" /></span><h2>Пустой холст</h2><p>{editableRole ? 'Выбери инструмент слева, вставь фото или перетащи файл.' : 'Участники пока ничего не добавили.'}</p></div>}

      {selected && editor && <aside className="holst-inspector" aria-label="Свойства объекта">
        <div className="holst-inspector-top"><b>{blockNames[selected.item.data.kind]}</b><ToolButton name="hide" label="Закрыть свойства" onClick={closeInspector} /></div>
        <HolstInspector key={selected.id} entry={selected} nodes={nodes} route={selected.item.data.kind === 'arrow' ? resolveRoute(selected.item.data, blocks) : undefined}
          flush={flushInspector} openWithFocus={focusText} workspace={workspace} submit={submit} busy={busy || working || Boolean(preview)} download={downloadSelected} />
      </aside>}
      <p className="holst-hint" aria-live="polite">{toolTip[tool]}</p>
      <input hidden ref={fileInput} type="file" multiple aria-label="Файлы для импорта" onChange={(event) => { const files = Array.from(event.target.files ?? []); event.target.value = ''; void importFiles(files, 'file'); }} />
      <input hidden ref={imageInput} type="file" multiple accept="image/jpeg,image/png,image/webp" aria-label="Фото для импорта" onChange={(event) => { const files = Array.from(event.target.files ?? []); event.target.value = ''; void importFiles(files, 'photo'); }} />
    </div>
  </div>;
}
