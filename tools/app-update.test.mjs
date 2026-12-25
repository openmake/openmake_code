// tools/app-smoke/update.cjs 의 약속. 실행: node --test tools/
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';

const ROOT = path.resolve(import.meta.dirname, '..');
const FILES = ['tools/app-smoke/update.cjs', 'tools/release.mjs', 'crates/omk-app-core/src/identity.rs'];

test('러너 밖에서는 시키지 않으면 소스를 고치지 않는다', (t) => {
  // 사본에서 돌린다 — 막지 못하면 이 시험이 작업 트리를 고친다.
  const copy = fs.mkdtempSync(path.join(os.tmpdir(), 'omk-app-update-'));
  t.after(() => fs.rmSync(copy, { recursive: true, force: true }));
  for (const f of FILES) {
    fs.mkdirSync(path.join(copy, path.dirname(f)), { recursive: true });
    fs.copyFileSync(path.join(ROOT, f), path.join(copy, f));
  }
  const source = () => fs.readFileSync(path.join(copy, FILES[2]), 'utf8');
  const before = source();
  const key = (env, ...more) => {
    const r = spawnSync(process.execPath, [FILES[0], 'key', path.join(copy, 'out'), ...more], { cwd: copy, env: { ...process.env, GITHUB_ACTIONS: '', ...env }, encoding: 'utf8' });
    return [r.status, r.stdout + r.stderr];
  };
  const [status, said] = key({ CI: 'true' });
  assert.equal(status, 1);
  assert.match(said, /--patch-source[^]*git checkout -- crates\/omk-app-core\/src\/identity\.rs/);
  assert.equal(source(), before);
  assert(!fs.existsSync(path.join(copy, 'out')));
  for (const [env, more] of [[{}, ['--patch-source']], [{ GITHUB_ACTIONS: 'true' }, []]]) {
    fs.writeFileSync(path.join(copy, FILES[2]), before);
    const [ok, text] = key(env, ...more);
    assert.equal(ok, 0, text);
    assert.notEqual(source(), before);
    assert.match(text, /되돌린다: git checkout/);
  }
});
