// 문서의 bash 블록은 macOS 의 대화형 zsh 에 그대로 붙여 넣어도 돌아야 한다. 실행: node --test tools/
// zsh 는 대화형일 때 `#` 를 설명으로 읽지 않아 앞의 값 매기기가 버려지거나 설명의 낱말이 인자로 간다. `[--옵션]` 은 파일 이름 꼴로 읽고 멈춘다.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';

const ROOT = path.resolve(import.meta.dirname, '..');
// 여기서 고치지 않는 사본은 보지 않는다.
const docs = execFileSync('git', ['ls-files', '*.md', ':!contracts', ':!vendor'], { cwd: ROOT, encoding: 'utf8' })
  .split('\n').filter(Boolean);

/** bash 블록의 줄 가운데 zsh 에서 깨지는 것 — `줄 번호: 글`. */
function broken(text) {
  let lang = null;
  return text.split(/\r?\n/).flatMap((line, i) => {
    const fence = /^\s*```(\w*)/.exec(line);
    if (fence) lang = lang === null ? fence[1] : null;
    if (fence || lang !== 'bash') return [];
    const bare = line.replace(/'[^']*'|"[^"]*"/g, '""');
    return /(^|\s)(#|\[-)/.test(bare) ? [`${i + 1}: ${line}`] : [];
  });
}

test('붙여 넣는 블록에 설명과 [--옵션] 이 없다', () => {
  assert.ok(docs.includes('README.md') && docs.includes('crates/omk-cli/README.md'));
  const found = docs.flatMap((f) => broken(fs.readFileSync(path.join(ROOT, f), 'utf8')).map((l) => `${f}:${l}`));
  assert.deepEqual(found, []);
});

test('깨지는 줄만 가려낸다', () => {
  const block = (lang, line) => broken(`글 # 글\n\`\`\`${lang}\n${line}\n\`\`\`\n# 제목`);
  for (const bad of ['V=1   # 판 번호', '# 첫 줄', 'a rsi [--dir .]']) assert.equal(block('bash', bad).length, 1, bad);
  for (const ok of ['grep "# x" a', "sed 's|# ||'", 'echo a#b', '[ -f a ] && b']) assert.deepEqual(block('bash', ok), [], ok);
  assert.deepEqual(block('powershell', '$V = 1   # 판 번호'), []);
});
