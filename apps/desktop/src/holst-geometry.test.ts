import { describe, expect, it } from 'vitest';
import { connectorPath, importPosition, inkBlock, locate, newBlock, resolveRoute } from './holst-geometry';

describe('Holst connectors and ink', () => {
  it('keeps a legacy arrow pinned to moving nested blocks', () => {
    const first = { ...newBlock('idea', { x: 20, y: 30 }, 'slate'), parent: 'group' };
    const target = newBlock('note', { x: 450, y: 140 }, 'amber');
    const group = newBlock('group', { x: 50, y: 10 }, 'slate');
    const nodes = new Map([['first', first], ['target', target], ['group', group]]);
    const edge = { ...newBlock('arrow', { x: 0, y: 0 }, 'slate'), from: 'first', to: 'target' };
    expect(locate(first, nodes)).toEqual({ x: 70, y: 40, depth: 1 });
    const before = resolveRoute(edge, nodes);
    expect(before.style).toBe('elbow');
    expect(before.start).toEqual({ x: 265, y: 95 });
    nodes.set('group', { ...group, x: 100 });
    expect(resolveRoute(edge, nodes).start.x).toBe(315);
  });

  it('changes a rounded route when its bend moves and keeps a curve handle on the path', () => {
    const route = { start: { x: 0, y: 30 }, end: { x: 150, y: 110 }, bend: { x: 70, y: 55 }, style: 'elbow' as const };
    expect(connectorPath(route)).toContain('Q');
    expect(connectorPath({ ...route, bend: { x: 104, y: 55 } })).not.toBe(connectorPath(route));
    expect(connectorPath({ ...route, style: 'straight' })).toBe('M 0 30 L 150 110');
    expect(connectorPath({ ...route, style: 'curve' })).toBe('M 0 30 Q 65 40 150 110');
  });

  it('stores bounded relative ink coordinates so a stroke can move with its block', () => {
    const stroke = inkBlock([{ x: 10, y: 22 }, { x: 180, y: 52 }, { x: 100, y: 30 }], 'rose');
    expect(stroke).toMatchObject({ kind: 'stroke', x: 10, y: 22, width: 171, height: 31 });
    expect(stroke.ink?.[0]).toEqual({ x: 0, y: 0 });
    expect(stroke.ink?.every(({ x, y }) => x >= 0 && y >= 0 && x <= 1000 && y <= 1000)).toBe(true);
  });

  it('puts a file next to an existing image rather than under it', () => {
    const size = { width: 235, height: 110 };
    expect(importPosition({ x: 480, y: 310 }, size, [{ x: 480, y: 310, width: 255, height: 200 }])).toEqual({ x: 223, y: 310 });
  });
});
