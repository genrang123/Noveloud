// Run this body in Pi codemode from the repository root. All writes are disposable.
const created = await tools.bash({ command: 'mkdir -p native/target/agent-eval && mktemp -d native/target/agent-eval/pi-XXXXXXXX' });
const root = created.output.trim();
if (created.exit_code || !/^native\/target\/agent-eval\/pi-[a-zA-Z0-9]+$/.test(root)) throw Error('fixture setup');
const cases = JSON.parse(await tools.read({path: 'native/tools/agent_eval/cases.json'}));
const checks = {};
const expected = {
    catalog: 'ENOENT', build: 'ENOENT', busy: 'ENOENT', short: 'beyond end of file',
    dupe: 'must be unique', spaces: 'must match exactly', capture: 'store is full',
};
for (const {id, files, trace, size} of cases.filter(c => Object.hasOwn(expected, c.id))) {
    const sub = root + '/' + id + '/';
    const safe = name => /^[a-z0-9._/-]+$/i.test(name) && !name.includes('..') && !name.startsWith('/');
    if (!Object.keys(files || {}).every(safe) || (trace[0] === 'read' && !safe(trace[1]))) throw Error('unsafe fixture');
    for (const [name, content] of Object.entries(files || {})) {
        await tools.write({path: sub + name, content});
    }
    const [tool, a, b] = trace;
    try {
        if (tool === 'read') await tools.read({path: sub + a, ...(b ? {offset: b} : {})});
        if (tool === 'edit') await tools.edit({path: sub + Object.keys(files)[0], edits: [{oldText: a, newText: b}]});
        if (tool === 'cache') {
            // The aggregate cap and the smaller individual value cap are independent.
            for (let i = 0; i < 8; i++) store(root + i, 'x'.repeat(size / 8));
        }
        checks[id] = false;
    } catch (e) {
        checks[id] = String(e).includes(expected[id]);
    } finally {
        if (tool === 'cache') for (let i = 0; i < 8; i++) store(root + i, undefined);
    }
}
return {checks, root};
