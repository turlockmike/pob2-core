// Build ui/dist/ (index.html, app.js, sdk.js, styles.css) by copying sources verbatim; then run static checks.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
const here = path.dirname(fileURLToPath(import.meta.url));
const dist = path.join(here, 'dist');
fs.rmSync(dist, { recursive: true, force: true });
fs.mkdirSync(dist);
for (const f of ['index.html', 'app.js', 'styles.css']) fs.copyFileSync(path.join(here, 'src', f), path.join(dist, f));
fs.copyFileSync(path.join(here, '..', 'sdk', 'ts', 'src', 'index.js'), path.join(dist, 'sdk.js'));
const { runChecks } = await import('./check.mjs');
process.exit(runChecks(dist) ? 0 : 1);
