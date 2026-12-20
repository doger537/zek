import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import Ajv from 'ajv';
import addFormats from 'ajv-formats';

const read = (path) => JSON.parse(readFileSync(new URL(`../${path}`, import.meta.url), 'utf8'));
const api = read('contracts/room/openapi.json');
const sync = read('contracts/room/sync.schema.json');
const ajv = new Ajv({ strict: true, allErrors: true });
addFormats(ajv);
const validate = ajv.compile(sync);
const id = '11111111-1111-4111-8111-111111111111';

for (const frame of [
  { type: 'ack', sequence: '9007199254740993' },
  { type: 'heartbeat', sequence: '3', presence: [{ member_id: id, connections: 1 }] },
  { type: 'resync_required' }, { type: 'access_revoked' },
  { type: 'event', event: { event_id: id, sequence: '1', kind: 'message.posted', aggregate_id: id, aggregate_version: '1', actor_id: id, command_id: id, payload: { type: 'post_message', text: 'hello' } } },
]) test(`Room sync accepts ${frame.type}`, () => assert.equal(validate(frame), true, ajv.errorsText(validate.errors)));

for (const frame of [
  { type: 'ack', sequence: 3 }, { type: 'ack', sequence: '-1' }, { type: 'ack', sequence: '01' },
  { type: 'ack', sequence: '1', token: 'not-allowed' },
  { type: 'heartbeat', sequence: '1', presence: [{ member_id: id, connections: 0 }] },
  { type: 'event', event: { sequence: '1' } }, { type: 'run_shell' },
]) test(`Room sync rejects invalid ${JSON.stringify(frame)}`, () => assert.equal(validate(frame), false));

test('Room OpenAPI protects all room/session routes, no credentials in parameters', () => {
  assert.equal(api.openapi, '3.1.0');
  assert.deepEqual(api.security, [{ session: [] }]);
  for (const [path, item] of Object.entries(api.paths)) {
    for (const method of ['get', 'post', 'delete']) {
      const operation = item[method];
      if (!operation) continue;
      assert.ok(operation.responses);
      if (path.includes('/rooms/')) assert.equal(operation.security, undefined);
      for (const parameter of operation.parameters ?? []) assert.ok(!/token|credential|invitation/.test(parameter.name));
    }
  }
});

test('OpenAPI references resolve within the document', () => {
  function visit(value) {
    if (!value || typeof value !== 'object') return;
    if ('$ref' in value) {
      assert.ok(value.$ref.startsWith('#/'));
      let current = api;
      for (const segment of value.$ref.slice(2).split('/')) current = current?.[segment];
      assert.ok(current, value.$ref);
    }
    for (const child of Object.values(value)) visit(child);
  }
  visit(api);
});
