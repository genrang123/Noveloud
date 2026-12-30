// Use the same QuickJS parser as Pi. Only a fixture literal enters this VM.
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';

const require = createRequire(process.argv[2] || import.meta.url);
const { QuickJS } = require('quickjs-wasi');
const vm = await QuickJS.create({ wasm: readFileSync(require.resolve('quickjs-wasi/quickjs.wasm')) });
const expression = readFileSync(0, 'utf8');
try {
    const value = vm.evalCode('(' + expression + ')');
    console.log(JSON.stringify({ value: value.toString() }));
} catch (error) {
    console.log(JSON.stringify({ error: error.name + ': ' + error.message }));
}
