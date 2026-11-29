// Build ui/dist/ (index.html, app.js, sdk.js, styles.css) by bundling ui/src/*.js in topological order; then run static checks.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const srcDir = path.join(here, 'src');
const dist = path.join(here, 'dist');

/** Public API modules whose `export` declarations are preserved verbatim in ui/dist/app.js. */
const PUBLIC_MODULES = ['format.js', 'tree.js', 'calcs.js', 'sweeps.js', 'phase10.js'];
/** Internal UI modules whose `export` keywords only share symbols across ui/src/*.js. */
const INTERNAL_MODULES = ['render_core.js', 'render_tree.js', 'render_panels.js', 'render_sweeps.js', 'render_phase10.js', 'app.js'];
const MODULE_ORDER = [...PUBLIC_MODULES, ...INTERNAL_MODULES];

const SDK_IMPORT_RE = /^import\s*\{([^}]+)\}\s*from\s*['"](?:\.\.\/\.\.\/sdk\/ts\/src\/index\.js|\.\/sdk\.js)['"];\s*$/gm;
const LOCAL_IMPORT_RE = /^import\s+[^;]*?from\s*['"]\.\/[^'"]+['"];\s*$/gm;
const LOCAL_REEXPORT_RE = /^export\s+(?:\*|\{[^}]*\})\s+from\s*['"]\.\/[^'"]+['"];\s*$/gm;

/** Bundle all ui/src/*.js modules into a single ES module importing only `./sdk.js`. */
// @spec CAP-13#6.1, CAP-13#10.1
export function bundleApp(dir = srcDir) {
  const onDisk = fs.readdirSync(dir).filter((f) => f.endsWith('.js')).sort();
  const listed = [...MODULE_ORDER].sort();
  if (JSON.stringify(onDisk) !== JSON.stringify(listed)) {
    throw new Error(`ui/src/*.js mismatch: on disk [${onDisk.join(', ')}] vs build.mjs [${listed.join(', ')}]`);
  }

  const sdkSyms = new Set();
  const sections = [];
  let appHeader = '';

  for (const mod of MODULE_ORDER) {
    let text = fs.readFileSync(path.join(dir, mod), 'utf8').replace(/\r\n/g, '\n');

    if (mod === 'app.js') {
      const m = text.match(/^(?:\/\/[^\n]*\n)+/);
      if (m) {
        appHeader = m[0].trimEnd();
        text = text.slice(m[0].length);
      }
    } else {
      text = text.replace(/^\/\/[^\n]*\n/, '');
    }

    for (const m of text.matchAll(SDK_IMPORT_RE)) {
      for (const s of m[1].split(',')) {
        const name = s.trim();
        if (name) sdkSyms.add(name);
      }
    }

    text = text
      .replace(SDK_IMPORT_RE, '')
      .replace(LOCAL_IMPORT_RE, '')
      .replace(LOCAL_REEXPORT_RE, '');

    if (INTERNAL_MODULES.includes(mod)) {
      text = text.replace(/^export\s+(?=(?:async\s+)?function\b|const\b|let\b|var\b|class\b)/gm, '');
    }

    sections.push(text.trim());
  }

  const sdkImport = `import {\n  ${[...sdkSyms].sort().join(', ')},\n} from './sdk.js';`;
  const sep = '\n\n// ---------------------------------------------------------------------------\n\n';
  return `${appHeader}\n\n${sdkImport}\n\n${sections.join(sep)}\n`;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  fs.rmSync(dist, { recursive: true, force: true });
  fs.mkdirSync(dist);
  for (const f of ['index.html', 'styles.css']) fs.copyFileSync(path.join(srcDir, f), path.join(dist, f));
  fs.writeFileSync(path.join(dist, 'app.js'), bundleApp(srcDir));
  fs.copyFileSync(path.join(here, '..', 'sdk', 'ts', 'src', 'index.js'), path.join(dist, 'sdk.js'));
  const { runChecks } = await import('./check.mjs');
  process.exit(runChecks(dist) ? 0 : 1);
}
