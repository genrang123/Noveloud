// Parse only. Never evaluate browser scripts, resolve imports or run build tools.
import { readFileSync } from 'node:fs';
import { extname } from 'node:path';
import { Script, SourceTextModule, compileFunction } from 'node:vm';

for (const filename of process.argv.slice(2)) {
  const source = readFileSync(filename, 'utf8');
  try {
    switch (extname(filename).toLowerCase()) {
      case '.mjs':
        new SourceTextModule(source, { identifier: filename });
        break;
      case '.cjs':
        compileFunction(source, ['exports', 'require', 'module', '__filename', '__dirname'], { filename });
        break;
      case '.js':
        // The shipped bundle and component scripts run as classic browser scripts.
        new Script(source, { filename });
        break;
      default:
        throw new Error('Unknown JavaScript file extension');
    }
  } catch (error) {
    console.error('[web-e2e] Syntax check failed for ' + filename);
    throw error;
  }
}
