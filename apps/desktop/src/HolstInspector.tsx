import { useEffect, useLayoutEffect, useRef, useState, type MutableRefObject } from 'react';
import { WorkspaceDiscussion } from './WorkspaceDiscussion';
import { boundedPoint, isConnectable, isContainer, paints } from './holst-geometry';
import { colors, editable, versionOf, type Block, type BlockEntry, type Connector, type Submit, type Workspace } from './workspace';

const dimensions = [['x', 'X', 0, 2200], ['y', 'Y', 0, 1600], ['width', 'Ширина блока', 140, 520], ['height', 'Высота блока', 90, 420]] as const;

interface Props {
  entry: BlockEntry;
  nodes: BlockEntry[];
  route?: Connector;
  openWithFocus: number;
  flush: MutableRefObject<() => void>;
  workspace: Workspace;
  submit: Submit;
  busy: boolean;
  download: () => Promise<void>;
}

export function HolstInspector({ entry, nodes, route, openWithFocus, flush, workspace, submit, busy, download }: Props) {
  const [draft, setDraft] = useState(entry.item.data);
  const [base, setBase] = useState(entry.version);
  const [dirty, setDirty] = useState(false);
  const [failed, setFailed] = useState(false);
  const [copyStatus, setCopyStatus] = useState('');
  const enabled = editable(workspace.role) && !entry.deleted;
  const conflict = dirty && entry.version !== base;
  const saving = useRef(false);
  const save = useRef<() => Promise<void>>(async () => {});
  const text = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => {
    const run = () => { void save.current(); };
    flush.current = run;
    return () => { if (flush.current === run) flush.current = () => {}; };
  }, [flush]);

  useEffect(() => {
    if (!dirty) { setDraft(entry.item.data); setBase(entry.version); }
  }, [entry.item.data, entry.version, dirty]);
  useEffect(() => { if (openWithFocus && enabled) text.current?.focus(); }, [openWithFocus, enabled]);
  function change(update: Partial<Block>) {
    setDraft((last) => ({ ...last, ...update })); setDirty(true); setFailed(false);
  }
  function reset() {
    setDraft(entry.item.data); setBase(entry.version); setDirty(false); setFailed(false);
  }
  save.current = async () => {
    if (!enabled || !dirty || conflict || saving.current || busy || !draft.title.trim()) return;
    saving.current = true;
    try {
      const receipt = await submit({ operation: 'update_block', ...versionOf(entry), expected_version: base, block: draft });
      if (receipt) { setBase(receipt.version); setDirty(false); }
      else setFailed(true);
    } finally { saving.current = false; }
  };
  useEffect(() => {
    if (!enabled || !dirty || conflict || failed || busy || !draft.title.trim()) return;
    const timer = setTimeout(() => void save.current(), 550);
    return () => clearTimeout(timer);
  }, [draft, enabled, dirty, conflict, failed, busy]);

  const containers = nodes.filter((node) => node.id !== entry.id && isContainer(node.item.data));
  const canDescribe = draft.kind !== 'stroke' && draft.kind !== 'arrow';
  const address = draft.kind === 'link' ? linkAddress(draft.text) : null;
  return <div className="holst-inspector-body">
    {!entry.deleted && <>
      <label>Заголовок блока<input value={draft.title} disabled={!enabled || busy} maxLength={200} onChange={(event) => change({ title: event.target.value })} /></label>
      {canDescribe && <label>{draft.kind === 'link' ? 'Адрес и описание ссылки' : 'Текст блока'}<textarea ref={text} value={draft.text} disabled={!enabled || busy} rows={4} maxLength={3000} onChange={(event) => change({ text: event.target.value })} /></label>}
      {address && <><button type="button" className="secondary" onClick={async () => {
        try { await navigator.clipboard.writeText(address); setCopyStatus('Адрес скопирован.'); }
        catch { setCopyStatus('Скопируй адрес из поля.'); }
      }}>Копировать адрес</button>{copyStatus && <span className="hint" role="status">{copyStatus}</span>}</>}
      {draft.attachment && <button type="button" className="secondary" onClick={() => void download()}>Скачать вложение</button>}
      {route && <><label>Форма стрелки<select value={(draft.connector ?? route).style} disabled={!enabled || busy} onChange={(event) => {
        const actual = draft.connector ?? route;
        change({ connector: { ...actual, start: boundedPoint(actual.start), end: boundedPoint(actual.end), bend: boundedPoint(actual.bend), style: event.target.value as Connector['style'] } });
      }}><option value="elbow">Скруглённое колено</option><option value="curve">Плавная кривая</option><option value="straight">Прямая</option></select></label>
        <div className="geometry-fields">{(['from', 'to'] as const).map((endpoint) => <label key={endpoint}>{endpoint === 'from' ? 'От блока' : 'К блоку'}<select value={draft[endpoint] ?? ''} disabled={!enabled || busy} onChange={(event) => {
          const actual = draft.connector ?? route;
          change({ [endpoint]: event.target.value || null, connector: { ...actual, start: boundedPoint(actual.start), end: boundedPoint(actual.end), bend: boundedPoint(actual.bend) } });
        }}><option value="">Свободная точка</option>{nodes.filter((candidate) => isConnectable(candidate.item.data) && candidate.id !== draft[endpoint === 'from' ? 'to' : 'from']).map((candidate) => <option key={candidate.id} value={candidate.id}>{candidate.item.data.title}</option>)}</select></label>)}</div>
        <p className="hint">Тяни синие ручки на холсте для переноса концов и изгиба.</p>
      </>}
      {draft.kind !== 'arrow' && draft.kind !== 'stroke' && <details><summary>Расположение и размер</summary><div className="geometry-fields">{dimensions.map(([field, label, min, max]) => <label key={field}>{label}<input type="number" min={min} max={max} value={draft[field]} disabled={!enabled || busy} onChange={(event) => change({ [field]: Number(event.target.value) })} /></label>)}</div>
        {containers.length > 0 && <label>Группа или секция<select value={draft.parent ?? ''} disabled={!enabled || busy} onChange={(event) => change({ parent: event.target.value || undefined, x: 18, y: 60 })}><option value="">На холсте</option>{containers.map((container) => <option key={container.id} value={container.id}>{container.item.data.title}</option>)}</select></label>}
      </details>}
      <div className="holst-color-field"><span>Цвет</span><div className="holst-swatches small">{colors.map((color) => <button type="button" key={color} title={paints[color].label} aria-label={`Цвет: ${paints[color].label}`} aria-pressed={color === draft.color} disabled={!enabled || busy} style={{ background: paints[color].paper }} onClick={() => change({ color })} />)}</div></div>
      {dirty && <p className="hint">{conflict ? 'Объект изменён. Черновик не перезаписал новую версию.' : failed ? 'Автосохранение не подтверждено.' : 'Ожидает автосохранения…'}</p>}
      {dirty && <div className="holst-inline"><button type="button" className="secondary" onClick={reset} disabled={busy}>Вернуть актуальную версию</button><button type="button" className="secondary" onClick={() => void save.current()} disabled={busy || conflict || !draft.title.trim()}>Сохранить блок</button></div>}
      {enabled && !dirty && <button type="button" className="secondary holst-delete" disabled={busy} onClick={() => void submit({ operation: 'delete_block', ...versionOf(entry) })}>Удалить объект</button>}
    </>}
    {entry.deleted && <p className="hint">Объект удалён. Отменить своё последнее удаление можно сверху.</p>}
    <WorkspaceDiscussion workspace={workspace} entry={entry} submit={submit} busy={busy} />
  </div>;
}

function linkAddress(text: string) {
  try {
    const url = new URL(text.split('\n')[0]?.trim() ?? '');
    return (url.protocol === 'http:' || url.protocol === 'https:') && !url.username && !url.password ? url.href : null;
  } catch { return null; }
}
