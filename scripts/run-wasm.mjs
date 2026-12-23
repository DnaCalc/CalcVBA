// Runs a WASI program or Rust test binary of this repository in Node, and instantiates the
// WebAssembly that CalcVBA's JIT writes while it runs. Cargo starts it as the target's runner:
//
//   CARGO_TARGET_WASM32_WASIP1_RUNNER="node scripts/run-wasm.mjs" \
//   RUSTFLAGS="-Clink-arg=--export-table -Clink-arg=--growable-table" \
//   cargo test -p calcvba-jit --target wasm32-wasip1
//
// A failed Rust test ends a WebAssembly program. So the tests of a binary run in several
// processes, and after a failure the rest goes on in a new one. TESTS_AT_ONCE sets how many.
// With CALCVBA_WASM_DUMP=<folder> every module that the JIT writes is saved there.
// The program sees CALCVBA_WASM_ROOT (/) as its root and current folder.
// A test that prints nothing for SECONDS_PER_TEST (60) counts as failed.
import { spawn } from "node:child_process";
import { readFileSync, writeFileSync, writeSync } from "node:fs";
import { availableParallelism } from "node:os";
import { WASI } from "node:wasi";
import { codeImports } from "../examples/browser/code.mjs";

const [path, ...args] = process.argv.slice(2);

if (process.env.CALCVBA_WASM_CHILD || !isTestBinary(path) || args.includes("--list")) {
    run(path, args);
} else {
    await test(path, args);
}

function isTestBinary(path) {
    return /[/\\]deps[/\\][^/\\]+-[0-9a-f]{16}\.wasm$/.test(path);
}

function run(path, args) {
    let program;
    let modules = 0;
    const calcvba_code = codeImports(() => program);
    const dump = process.env.CALCVBA_WASM_DUMP;
    if (dump) {
        const { instantiate } = calcvba_code;
        calcvba_code.instantiate = (start, length, ...rest) => {
            const bytes = new Uint8Array(program.memory.buffer, start >>> 0, length);
            writeFileSync(`${dump}/${process.pid}-${++modules}.wasm`, bytes);
            return instantiate(start, length, ...rest);
        };
    }
    const wasi = new WASI({
        version: "preview1",
        args: [path, ...args],
        env: process.env,
        preopens: { "/": process.env.CALCVBA_WASM_ROOT ?? "/" },
        returnOnExit: true,
    });
    const module = new WebAssembly.Module(readFileSync(path));
    const imports = { ...wasi.getImportObject(), calcvba_code };
    // Node 22 can crash if V8 collects garbage inside a direct WASI fast
    // callback (even path_filestat_get while libtest looks for terminfo).
    // Enter WASI through a JavaScript frame so V8 can walk the stack.
    if (process.versions.node.startsWith("22.")) {
        const wasiImports = imports.wasi_snapshot_preview1;
        for (const [name, call] of Object.entries(wasiImports)) {
            wasiImports[name] = (...args) => call(...args);
        }
    }
    const instance = new WebAssembly.Instance(module, imports);
    program = instance.exports;
    process.exitCode = wasi.start(instance);
}

function child(path, args, onLine) {
    return new Promise(resolve => {
        const env = { ...process.env, CALCVBA_WASM_CHILD: "1" };
        const node = ["--no-warnings", ...process.execArgv, process.argv[1], path, ...args];
        const process_ = spawn(process.execPath, node, { env });
        let errors = "";
        let rest = "";
        const seconds = Number(process.env.SECONDS_PER_TEST ?? 60);
        const timer = setTimeout(() => {
            errors += `no result within ${seconds} seconds\n`;
            process_.kill();
        }, seconds * 1000);
        process_.stdout.on("data", data => {
            timer.refresh();
            const lines = (rest + data).split("\n");
            rest = lines.pop();
            lines.forEach(onLine);
        });
        process_.stderr.on("data", data => (errors += data));
        process_.on("close", code => {
            clearTimeout(timer);
            if (rest) onLine(rest);
            resolve({ code, errors });
        });
    });
}

async function test(path, args) {
    const names = [];
    const { code, errors } = await child(path, [...args, "--list"], line => {
        const name = line.match(/^(.*): test$/);
        if (name) names.push(name[1]);
    });
    if (code !== 0) throw new Error(errors);
    const all = names.length;
    const failed = [];
    let passed = 0;
    let ignored = 0;
    const options = args.filter(arg => arg.startsWith("--") && arg !== "--exact");
    const work = async () => {
        let mine = [];
        while (mine.length > 0 || names.length > 0) {
            if (mine.length === 0) mine = names.splice(0, 40);
            const waiting = new Set(mine);
            let current;
            const end = await child(path, [...mine, "--exact", "--test-threads=1", "--nocapture", ...options], line => {
                const start = line.match(/^test (\S+)(?: - should panic)? \.\.\. ?(.*)$/);
                if (start) current = start[1];
                const result = start ? start[2] : line;
                if (current && /^(ok|ignored)\b/.test(result)) {
                    if (result.startsWith("ok")) passed++;
                    else ignored++;
                    waiting.delete(current);
                    current = undefined;
                }
            });
            if (end.code !== 0 && current === undefined && waiting.size === mine.length) {
                current = mine[0];
            }
            if (current) {
                waiting.delete(current);
                failed.push(current);
                console.log(`---- ${current}\n${end.errors.slice(0, 3000)}`);
            }
            mine = [...waiting];
        }
    };
    const count = Number(process.env.TESTS_AT_ONCE ?? availableParallelism());
    await Promise.all(Array.from({ length: count }, work));
    failed.sort();
    writeSync(1, `${failed.map(name => `FAILED ${name}\n`).join("")}`);
    writeSync(1, `${all} tests: ${passed} passed, ${failed.length} failed, ${ignored} ignored\n`);
    process.exitCode = failed.length > 0 ? 1 : 0;
}
