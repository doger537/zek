import assert from 'node:assert/strict';
import test from 'node:test';
import { basename } from 'node:path';
import { inspectEnvironment, parseVswhereOutput, probe, versionAtLeast } from './check-environment.mjs';

test('Node version comparison is numeric and includes patch version', () => {
  for (const version of ['20.18.1', 'v20.18.2', '20.19.0', '22.0.0', '100.0.0']) assert.equal(versionAtLeast(version, '20.18.1'), true, version);
  for (const version of ['20.18.0', '20.9.9', '18.20.8', 'not-a-version', '20.18', '20.18.1-beta']) assert.equal(versionAtLeast(version, '20.18.1'), false, version);
});

test('vswhere detection accepts only complete launchable installations', () => {
  assert.deepEqual(parseVswhereOutput('\uFEFF' + JSON.stringify([
    { installationPath: 'C:\\BuildTools', isComplete: true, isLaunchable: true },
    { installationPath: 'C:\\Broken', isComplete: false, isLaunchable: true },
    { installationPath: 'C:\\Pending', isComplete: true, isLaunchable: false },
    null,
  ])), ['C:\\BuildTools']);
  for (const value of ['', '[]', '{}', 'null', 'not-json']) assert.deepEqual(parseVswhereOutput(value), []);
});

test('probe runs a known executable without shell', () => {
  const result = probe(process.execPath, ['--version']);
  assert.equal(result.ok, true);
  assert.match(result.output, /^v\d+\.\d+\.\d+$/);
});

test('probe fails explicitly for an absent executable', () => {
  const result = probe('local-ai-studio-test-deliberately-absent-executable', ['--version']);
  assert.equal(result.ok, false);
  assert.equal(result.reason, 'not found');
});

test('missing Rust cannot be reported as a successful preflight', () => {
  const result = inspectEnvironment({
    platform: 'linux', nodeVersion: '20.18.1', env: {},
    run: (executable) => ({ ok: !['rustc', 'cargo'].includes(basename(executable)), output: 'test-version', reason: 'not found' }),
  });
  assert.equal(result.ok, false);
  assert.equal(result.checks.find((check) => check.name === 'rustc').ok, false);
  assert.equal(result.checks.find((check) => check.name === 'cargo').ok, false);
});

test('old Node causes a failing result even when tool probes pass', () => {
  const result = inspectEnvironment({ platform: 'darwin', nodeVersion: '18.20.8', env: {}, run: () => ({ ok: true, output: 'test-version' }) });
  assert.equal(result.ok, false);
  assert.equal(result.checks[0].ok, false);
});

test('unsupported platforms fail closed', () => {
  const result = inspectEnvironment({ platform: 'unsupported-test-platform', env: {}, run: () => ({ ok: true, output: 'test-version' }) });
  assert.equal(result.ok, false);
});
