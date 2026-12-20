import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import Ajv from 'ajv';
import addFormats from 'ajv-formats';

const schema = JSON.parse(readFileSync(new URL('../contracts/lasp/v0.1.schema.json', import.meta.url), 'utf8'));
const examples = JSON.parse(readFileSync(new URL('../contracts/lasp/v0.1.examples.json', import.meta.url), 'utf8'));
// Conditional required keys are declared on the parent envelope, not the subschema.
const ajv = new Ajv({ strict: true, strictRequired: false, allErrors: true });
addFormats(ajv);
const validate = ajv.compile(schema);
const fixture = (name) => structuredClone(examples.find((example) => example.name === name).message);
const taskId = '77777777-7777-4777-8777-777777777777';
const attemptId = '99999999-9999-4999-8999-999999999999';
const submissionId = 'dddddddd-dddd-4ddd-8ddd-dddddddddddd';
const task = { task_id: taskId, attempt_id: attemptId };

function expectValid(message) {
  assert.equal(validate(message), true, ajv.errorsText(validate.errors, { separator: '\n' }));
}

function expectInvalid(message) {
  assert.equal(validate(message), false, 'Expected rejection by the wire schema');
}

function request(operation, payload) {
  return { ...fixture('start-request'), operation, payload: structuredClone(payload) };
}

function response(operation, payload) {
  return { ...fixture('start-response'), operation, payload: structuredClone(payload) };
}

for (const example of examples) {
  test(`documented fixture: ${example.name}`, () => expectValid(example.message));
}

const requests = {
  connect: fixture('connect-request').payload,
  get_tasks: { limit: 25 },
  get_context: { ...task, scope: ['task', 'contracts', 'files'] },
  task_started: { task_id: taskId, expected_task_version: '3' },
  progress_update: { ...task, progress: null, message: 'Running checks; no percentage available.' },
  submit_result: { ...task, summary: 'See attached artifacts.', artifact_ids: [submissionId], test_report_ids: [] },
  submit_changes: fixture('changes-request').payload,
  request_review: { ...task, change_set_id: submissionId },
  task_completed: { ...task, submission_id: submissionId },
  heartbeat: { last_received_sequence: '9007199254740993', active_attempt_ids: [attemptId] },
  cancel_task: { ...task, reason: 'User requested cancellation.' },
  error_report: { ...task, code: 'TOOL_FAILED', message: 'Check exited with a nonzero status.' },
};

for (const [operation, payload] of Object.entries(requests)) {
  test(`request operation: ${operation}`, () => {
    const message = request(operation, payload);
    if (operation === 'connect') delete message.session_id;
    expectValid(message);
  });
  test(`reject unknown payload field: ${operation}`, () => {
    const message = request(operation, { ...payload, unexpected: true });
    if (operation === 'connect') delete message.session_id;
    expectInvalid(message);
  });
  test(`rejected response: ${operation}`, () => {
    expectValid(response(operation, { status: 'rejected', error: { code: 'FORBIDDEN', message: 'Access denied.', retryable: false } }));
  });
}

test('every declared request operation has a positive and negative fixture', () => {
  assert.deepEqual(Object.keys(requests).sort(), [...schema.definitions.requestOperation.enum].sort());
});

const accepted = {
  connect: fixture('connect-response').payload,
  get_tasks: { status: 'accepted', tasks: [{ task_id: taskId, title: 'Create room storage', task_version: '3' }], next_cursor: null },
  get_context: { status: 'accepted', bundle_id: submissionId, instructions: 'Implement the assigned task only.', artifact_ids: [], source_versions: [{ resource_type: 'task', resource_id: taskId, version: '3' }], token_budget: 4000 },
  task_started: fixture('start-response').payload,
  progress_update: { status: 'accepted', lease_expires_at: '2026-12-19T18:32:00Z' },
};

for (const operation of schema.definitions.requestOperation.enum) {
  test(`accepted response: ${operation}`, () => expectValid(response(operation, accepted[operation] ?? { status: 'accepted', resource_id: submissionId })));
}

for (const operation of ['task_available', 'task_cancelled', 'session_revoked', 'resync_required']) {
  test(`host event: ${operation}`, () => {
    const payload = operation === 'task_available' ? { task_id: taskId, task_version: '4' }
      : operation === 'task_cancelled' ? { ...task, reason: 'Cancelled.' } : { reason: 'State changed.' };
    expectValid({ ...fixture('cancellation-event'), operation, payload });
  });
}

const mutations = [
  ['unknown protocol version', (m) => { m.version = '9.9'; }],
  ['wrong protocol', (m) => { m.protocol = 'mcp'; }],
  ['unknown operation', (m) => { m.operation = 'run_shell'; }],
  ['unknown envelope field', (m) => { m.api_key = 'synthetic-not-a-secret'; }],
  ['invalid UUID', (m) => { m.agent_id = 'not-a-uuid'; }],
  ['missing room', (m) => { delete m.room_id; }],
  ['missing session after connect', (m) => { delete m.session_id; }],
  ['request with correlation_id', (m) => { m.correlation_id = taskId; }],
  ['request with event sequence', (m) => { m.event_sequence = '1'; }],
  ['numeric version counter', (m) => { m.payload.expected_task_version = 3; }],
  ['negative version counter', (m) => { m.payload.expected_task_version = '-1'; }],
  ['noncanonical version counter', (m) => { m.payload.expected_task_version = '03'; }],
  ['exponent version counter', (m) => { m.payload.expected_task_version = '1e3'; }],
  ['status bypass in task_started', (m) => { m.payload.status = 'Done'; }],
  ['event disguised as request', (m) => { m.operation = 'task_cancelled'; m.payload = { ...task, reason: 'Cancelled.' }; }],
  ['null payload', (m) => { m.payload = null; }],
];

for (const [name, mutate] of mutations) {
  test(`reject ${name}`, () => {
    const message = fixture('start-request');
    mutate(message);
    expectInvalid(message);
  });
}

for (const path of ['../secret', 'src/../../secret', './main.rs', 'src/./main.rs', '/etc/passwd', 'C:/Windows/file', 'C:\\Windows\\file', '\\\\server\\share', '.git/config', 'src/.GIT/config', 'src//file.rs', 'src/file.rs/', 'src/evil\u0000.rs', 'src/line\nfeed.rs']) {
  test(`reject unsafe declared path ${JSON.stringify(path)}`, () => {
    const message = fixture('changes-request');
    message.payload.change_set.changed_files = [path];
    expectInvalid(message);
  });
}

for (const path of ['src/main.rs', 'src/модуль.rs', 'docs/file with spaces.md', '.github/workflows/check.yml', 'src/my..file.ts']) {
  test(`accept relative declared path ${path}`, () => {
    const message = fixture('changes-request');
    message.payload.change_set.changed_files = [path];
    expectValid(message);
  });
}

test('accept 64-character Git object IDs', () => {
  const message = fixture('changes-request');
  message.payload.change_set.head_commit = 'a'.repeat(64);
  expectValid(message);
});

for (const commit of ['abc123', 'z'.repeat(40), 'a'.repeat(41), 'a'.repeat(65)]) {
  test(`reject invalid Git object ID shape (${commit.length} characters)`, () => {
    const message = fixture('changes-request');
    message.payload.change_set.head_commit = commit;
    expectInvalid(message);
  });
}

test('connect requires both resume fields or neither', () => {
  const message = fixture('connect-request');
  message.payload.resume_session_id = taskId;
  expectInvalid(message);
  message.payload.resume_after_sequence = '100';
  expectValid(message);
  delete message.payload.resume_session_id;
  expectInvalid(message);
});

test('connect request cannot assert an existing session as authenticated', () => {
  const message = fixture('connect-request');
  message.session_id = taskId;
  expectInvalid(message);
});

test('accepted connect response requires a new session identifier', () => {
  const message = fixture('connect-response');
  delete message.session_id;
  expectInvalid(message);
});

test('rejected connect response may omit session identifier', () => {
  const message = response('connect', { status: 'rejected', error: { code: 'UNSUPPORTED_VERSION', message: 'No common version.', retryable: false } });
  delete message.session_id;
  expectValid(message);
});

test('response must have correlation ID and cannot have event sequence', () => {
  const message = fixture('changes-ack');
  delete message.correlation_id;
  expectInvalid(message);
  message.correlation_id = taskId;
  message.event_sequence = '1';
  expectInvalid(message);
});

test('generic ACK cannot stand in for operation-specific results', () => {
  for (const operation of ['connect', 'get_tasks', 'get_context', 'task_started', 'progress_update']) expectInvalid(response(operation, { status: 'accepted' }));
});

test('invalid lease date is rejected', () => {
  const message = fixture('start-response');
  message.payload.lease_expires_at = 'tomorrow';
  expectInvalid(message);
});

test('task query can recover an owned active attempt after reconnect', () => {
  const payload = structuredClone(accepted.get_tasks);
  payload.tasks[0].active_attempt = { attempt_id: attemptId, lease_expires_at: '2026-12-19T18:32:00Z' };
  expectValid(response('get_tasks', payload));
  delete payload.tasks[0].active_attempt.lease_expires_at;
  expectInvalid(response('get_tasks', payload));
});

test('events require sequence as string, not imprecise Number', () => {
  const message = fixture('cancellation-event');
  delete message.event_sequence;
  expectInvalid(message);
  message.event_sequence = 9007199254740992;
  expectInvalid(message);
});

test('event cannot carry response correlation ID', () => {
  const message = fixture('cancellation-event');
  message.correlation_id = taskId;
  expectInvalid(message);
});

test('percentages are real bounded values or explicitly unavailable', () => {
  for (const progress of [0, 42.5, 100, null]) expectValid(request('progress_update', { ...task, progress, message: 'Reported by executor.' }));
  for (const progress of [-1, 101, '50']) expectInvalid(request('progress_update', { ...task, progress, message: 'Invalid.' }));
});

test('task completion cannot set Done or omit submission evidence reference', () => {
  expectInvalid(request('task_completed', { ...task }));
  expectInvalid(request('task_completed', { ...task, submission_id: submissionId, status: 'Done' }));
});

test('lists are bounded and unique', () => {
  expectInvalid(request('get_tasks', { limit: 101 }));
  expectInvalid(request('heartbeat', { last_received_sequence: '0', active_attempt_ids: [attemptId, attemptId] }));
  const message = fixture('changes-request');
  message.payload.change_set.changed_files = ['src/a.rs', 'src/a.rs'];
  expectInvalid(message);
});

test('diagnostic task and attempt references must be paired', () => {
  expectValid(request('error_report', { code: 'ERROR', message: 'No task involved.' }));
  expectInvalid(request('error_report', { code: 'ERROR', message: 'Missing attempt.', task_id: taskId }));
});

test('text lengths are enforced without pretending to enforce UTF-8 frame size', () => {
  expectInvalid(request('progress_update', { ...task, progress: null, message: 'x'.repeat(2001) }));
  expectInvalid(request('submit_result', { ...task, summary: '', artifact_ids: [], test_report_ids: [] }));
});

test('published JSON fixture frames stay within the proposed byte limit', () => {
  for (const { message } of examples) assert.ok(Buffer.byteLength(JSON.stringify(message), 'utf8') <= 262144);
});
