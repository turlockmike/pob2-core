// Static checks for ui/dist: no external URLs, imports only ./sdk.js (no engine code), strict CSP, valid JS syntax.
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
const LOOPBACK = /^(https?|wss?):\/\/(127\.0\.0\.1|localhost|\[::1\])(:(\*|\d+))?(\/|$)/;
// @spec CAP-13#6.1, CAP-13#10.1
export function runChecks(dist) {
  const fail = [];
  const files = fs.readdirSync(dist).sort();
  const want = ['app.js', 'index.html', 'sdk.js', 'styles.css'];
  if (JSON.stringify(files) !== JSON.stringify(want)) fail.push(`dist must hold exactly ${want.join(', ')}; has ${files.join(', ')}`);
  for (const f of files) {
    const text = fs.readFileSync(path.join(dist, f), 'utf8');
    for (const m of text.matchAll(/\b[a-z][a-z0-9+.-]*:\/\/[^\s'"`)<>;]*/gi)) if (!LOOPBACK.test(m[0])) fail.push(`${f}: external URL ${m[0]}`);
    if (/(src|href)\s*=\s*["']\/\//i.test(text) || /@import|url\(\s*["']?(https?:)?\/\//i.test(text)) fail.push(`${f}: protocol-relative/remote resource`);
    if (/\beval\s*\(|new Function\s*\(|\.innerHTML\b/.test(text)) fail.push(`${f}: eval/new Function/innerHTML`);
    if (f.endsWith('.js')) {
      const specs = [...text.matchAll(/(?:^|\n)\s*(?:import|export)\s[^;]*?from\s*['"]([^'"]+)['"]/g), ...text.matchAll(/\bimport\s*\(\s*['"]([^'"]+)['"]/g)].map((m) => m[1]);
      const allowed = f === 'app.js' ? ['./sdk.js'] : [];
      for (const s of specs) if (!allowed.includes(s)) fail.push(`${f}: forbidden import ${s}`);
      if (/pob2[-_](core|wasm|sdk)\b/.test(text.replace(/@pob2\/sdk/g, ''))) fail.push(`${f}: references engine crate`);
      try { execFileSync(process.execPath, ['--check', path.join(dist, f)], { stdio: 'pipe' }); } catch (e) { fail.push(`${f}: node --check failed: ${e.stderr}`); }
    }
  }
  const html = fs.readFileSync(path.join(dist, 'index.html'), 'utf8');
  const csp = /http-equiv="Content-Security-Policy" content="([^"]+)"/.exec(html)?.[1] ?? '';
  if (!csp) fail.push('index.html: missing CSP meta');
  if (/unsafe-|\*\s|data:|https:/.test(csp.replace(/:\*/g, ''))) fail.push(`index.html: CSP too broad: ${csp}`);
  if (!/script-src 'self'/.test(csp) || !/default-src 'none'/.test(csp)) fail.push('index.html: CSP must set default-src none, script-src self');
  if (/<script(?![^>]*\bsrc=)[^>]*>/i.test(html) || /\sstyle\s*=/i.test(html)) fail.push('index.html: inline script/style');
  for (const f of fail) console.error(`FAIL ${f}`);
  console.log(fail.length ? `ui static checks: ${fail.length} failure(s)` : `ui static checks: ok (${files.length} files)`);
  return fail.length === 0;
}
if (process.argv[1] === fileURLToPath(import.meta.url)) process.exit(runChecks(path.join(path.dirname(fileURLToPath(import.meta.url)), 'dist')) ? 0 : 1);
