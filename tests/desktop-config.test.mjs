import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8');
const config = JSON.parse(read('apps/desktop/src-tauri/tauri.conf.json'));
const capability = JSON.parse(read('apps/desktop/src-tauri/capabilities/main-runtime.json'));

test('desktop IPC capability is local and restricted to explicit runtime/room commands', () => {
  assert.deepEqual(config.app.security.capabilities, ['main-runtime']);
  assert.deepEqual(capability.webviews, ['main']);
  assert.equal(capability.windows, undefined);
  const commands = ['get_runtime_info', 'list_local_rooms', 'create_local_room', 'local_room_snapshot', 'local_workspace', 'local_attachment', 'execute_local_room_command', 'network_state', 'remote_workspace', 'remote_import_file', 'remote_attachment', 'start_host', 'stop_host', 'create_invitation', 'revoke_invitations', 'join_remote', 'remote_command', 'leave_remote', 'refresh_remote_session', 'forget_remote', 'ai_profile', 'save_ai_profile', 'forget_ai_profile', 'ask_ai', 'ai_settings', 'ai_pool'];
  commands.push('planning_generate', 'planning_suggest');
  commands.push('bridge_task', 'bridge_mcp_config', 'bridge_control', 'bridge_preview', 'bridge_publish', 'bridge_submissions');
  commands.push('integration_prepare', 'integration_runs', 'integration_approve', 'integration_conflicts', 'integration_resolve');
  commands.push('integration_batch_options', 'integration_batch_prepare', 'integration_batch_runs', 'integration_batch_approve', 'integration_batch_conflicts', 'integration_batch_resolve');
  commands.push('execution_environment', 'execution_status', 'execution_probe', 'execution_cancel', 'execution_cleanup');
  commands.push('execution_plan_prepare', 'execution_plans');
  commands.push('execution_run_start', 'execution_run_status', 'execution_run_cancel', 'execution_run_recover');
  commands.push('integration_review_result', 'integration_review_preview', 'integration_review_submit');
  commands.push('integration_publish_preview', 'integration_publish_apply', 'integration_publish_history', 'integration_publish_recover');
  commands.push('development_engine', 'development_checkout', 'development_bind', 'development_unbind', 'development_files', 'development_read', 'development_diff', 'development_run', 'development_stop');
  commands.push('development_preview_open', 'development_preview_layout', 'development_preview_close');
  assert.deepEqual(capability.permissions, commands.map((command) => `allow-${command.replaceAll('_', '-')}`));
  assert.equal(capability.remote, undefined);
  assert.equal(config.app.withGlobalTauri, undefined);
  const build = read('apps/desktop/src-tauri/build.rs');
  for (const command of commands) assert.ok(build.includes(`"${command}"`));
  assert.match(build, /AppManifest::new\(\)/);
});

test('production CSP blocks frames, external fetches and unsafe scripts in the main webview', () => {
  const csp = config.app.security.csp;
  assert.match(csp, /connect-src ipc: http:\/\/ipc\.localhost/);
  assert.match(csp, /frame-src 'none'/);
  assert.match(csp, /object-src 'none'/);
  assert.doesNotMatch(csp, /unsafe-inline|unsafe-eval|\*|https:/);
});

test('development server and WebView URL bind to loopback, not the LAN', () => {
  assert.equal(config.build.devUrl, 'http://127.0.0.1:1420');
  assert.match(read('apps/desktop/vite.config.ts'), /host: '127\.0\.0\.1'/);
  assert.equal(config.bundle.active, false);
});
