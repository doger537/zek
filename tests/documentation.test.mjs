import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

const root = fileURLToPath(new URL('../', import.meta.url));

function markdownFiles(directory) {
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const path = join(directory, entry.name);
    return entry.isDirectory() ? markdownFiles(path) : entry.name.endsWith('.md') ? [path] : [];
  });
}

test('source requirements snapshot remains byte-for-byte unchanged', () => {
  const content = readFileSync(join(root, 'docs/requirements/master-prompt.txt'));
  const digest = createHash('sha256').update(content).digest('hex').toUpperCase();
  assert.equal(digest, 'E2D4F5CDE884D2E9C8957F484511D01C02043BA28D7A7C641E89015453F91E9D');
});

test('local Markdown document links resolve to existing files', () => {
  const paths = [join(root, 'README.md'), join(root, 'AGENTS.md'), ...markdownFiles(join(root, 'docs'))];
  for (const path of paths) {
    const content = readFileSync(path, 'utf8');
    for (const match of content.matchAll(/\[[^\]]*\]\(([^)]+)\)/g)) {
      const link = match[1];
      if (/^(?:https?:|mailto:|#)/.test(link)) continue;
      const target = resolve(dirname(path), decodeURIComponent(link.split('#')[0]));
      assert.ok(existsSync(target), `${path}: broken link ${link}`);
    }
  }
});

test('dependency manifest and lockfile agree on exact direct dev dependency versions', () => {
  const manifest = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'));
  const lock = JSON.parse(readFileSync(join(root, 'package-lock.json'), 'utf8'));
  assert.deepEqual(lock.packages[''].devDependencies, manifest.devDependencies);
  for (const [name, version] of Object.entries(manifest.devDependencies)) {
    assert.match(version, /^\d+\.\d+\.\d+$/);
    assert.equal(lock.packages[`node_modules/${name}`].version, version);
  }
});
