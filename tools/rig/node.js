// The rig's "node" target (tools/test_rig.py): what Electron apps and
// Chromium itself lean on, a line for each: "rig: NAME ok" or "FAILED why".
// Written straight to stderr, since console.log is one of the things tested.
const fs = require('fs'), net = require('net');
const waiting = new Set(['timer', 'worker', 'tcp', 'pipe', 'fork']);
function report(name, why) {
    fs.writeSync(2, `rig: ${name} ${why ? 'FAILED ' + why : 'ok'}\n`);
    waiting.delete(name);
    if (!waiting.size) process.exit(0);
}
function check(name, f) {
    try { report(name, f() ? '' : 'wrong answer'); } catch (e) { report(name, e.message); }
}
const once = (name) => (why) => { if (waiting.has(name)) report(name, why && (why.message || why)); };
process.on('uncaughtException', (e) => fs.writeSync(2, `rig: uncaught ${e.message}\n`));

if (process.argv[2] === 'child') {
    process.on('message', (m) => { process.send(m + 1); process.disconnect(); });
} else {
    console.log('rig: console.log ok');
    check('jit', () => { let s = 0; for (let i = 0; i < 2e7; i++) s += i; return s === 199999990000000; });
    check('wasm', () => new WebAssembly.Instance(new WebAssembly.Module(new Uint8Array([
        0, 97, 115, 109, 1, 0, 0, 0, 1, 7, 1, 96, 2, 127, 127, 1, 127, 3, 2, 1, 0,
        7, 7, 1, 3, 97, 100, 100, 0, 0, 10, 9, 1, 7, 0, 32, 0, 32, 1, 106, 11]))).exports.add(2, 3) === 5);
    check('fs', () => {
        const file = require('path').join(require('os').tmpdir(), 'rig');
        fs.writeFileSync(file + '1', 'hi');
        fs.renameSync(file + '1', file + '2');
        return fs.readFileSync(file + '2', 'utf8') === 'hi';
    });
    setTimeout(once('timer'), 50);

    const worker = once('worker');
    new (require('worker_threads').Worker)('require("worker_threads").parentPort.postMessage(42)', { eval: true })
        .on('message', (m) => worker(m === 42 ? '' : 'wrong answer')).on('error', worker);

    // An echo over 127.0.0.1, and over a named pipe.
    const echo = (name, address, where) => {
        const done = once(name);
        const server = net.createServer((c) => c.pipe(c)).on('error', done);
        server.listen(...address, () => {
            const c = net.connect(where(server), () => c.write('echo'));
            c.on('data', (d) => { done(String(d) === 'echo' ? '' : 'wrong answer'); c.end(); }).on('error', done);
        });
    };
    echo('tcp', [0, '127.0.0.1'], (s) => ({ port: s.address().port, host: '127.0.0.1' }));
    echo('pipe', ['\\\\.\\pipe\\rig'], () => ({ path: '\\\\.\\pipe\\rig' }));

    const fork = once('fork');
    try {
        const child = require('child_process').fork(__filename, ['child']);
        child.on('message', (m) => fork(m === 42 ? '' : 'wrong answer')).on('error', fork)
            .on('exit', (code) => fork(`the child exited with ${code}`));
        child.send(41);
    } catch (e) { fork(e); }

    setTimeout(() => { for (const name of [...waiting]) report(name, 'no answer'); }, 40000);
}
