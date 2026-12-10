// Node as a host for scripts/host-probes.py. One run per process:
//
//   node host-probes-node.mjs wasi <module.wasm> <time zone> <folder> <args...>
//       a wasm32-wasip1 command under node:wasi, with <folder> preopened as /c
//   node host-probes-node.mjs worker <site folder> <job.json>
//       one runVba call of examples/browser (copied to <site folder> with the browser worker's
//       module); the job is { source, options }. The worker runs in a Node worker thread with
//       stand-ins for what a browser gives it: postMessage, fetch of its own module, IndexedDB.
import { readFileSync } from "node:fs";
import { webcrypto } from "node:crypto";
import { pathToFileURL } from "node:url";
import { Worker as Thread, isMainThread, parentPort, workerData } from "node:worker_threads";

async function wasi([wasm, zone, folder, ...args]) {
    const { WASI } = await import("node:wasi");
    const host = new WASI({
        version: "preview1",
        args: ["calcvba-run-modules", ...args],
        env: { TZ: zone, TMPDIR: "/c/Temp", HOME: "/c" },
        preopens: { "/c": folder },
        returnOnExit: true,
    });
    const module = await WebAssembly.compile(readFileSync(wasm));
    const instance = await WebAssembly.instantiate(module, host.getImportObject());
    process.exitCode = host.start(instance);
}

async function worker([site, job]) {
    globalThis.Worker = class {
        constructor(url) {
            this.thread = new Thread(new URL(import.meta.url), { workerData: String(url) });
            this.thread.on("message", data => this.onmessage?.({ data }));
            this.thread.on("error", error => this.onerror?.({ message: String(error) }));
        }
        postMessage(data) {
            this.thread.postMessage(data);
        }
        terminate() {
            this.thread.terminate();
        }
    };
    const { runVba } = await import(new URL("runner.mjs", pathToFileURL(`${site}/`)));
    const { source, options } = JSON.parse(readFileSync(job, "utf8"));
    try {
        process.stdout.write(await runVba(source, options));
    } catch (error) {
        const stage = error?.stage;
        process.stderr.write(`node worker: ${stage ?? "setup"}: ${error?.message ?? error}`);
        process.exitCode = { compile: 2, execution: 3, portability: 4 }[stage] ?? 1;
    }
}

// The parts of IndexedDB worker.mjs uses, in memory: a run's store starts empty.
function memoryIndexedDB() {
    const later = (target, event) => setTimeout(() => target[event]?.());
    return {
        open() {
            const request = {};
            const values = new Map();
            request.result = {
                createObjectStore() {},
                close() {},
                transaction() {
                    const transaction = {
                        objectStore: () => ({
                            get(key) {
                                const read = { result: values.get(key) };
                                setTimeout(() => {
                                    read.onsuccess?.();
                                    later(transaction, transaction.error ? "onabort" : "oncomplete");
                                });
                                return read;
                            },
                            put(value, key) {
                                values.set(key, value);
                            },
                        }),
                        abort() {
                            transaction.error = new Error("aborted");
                        },
                    };
                    return transaction;
                },
            };
            setTimeout(() => {
                request.onupgradeneeded?.();
                request.onsuccess?.();
            });
            return request;
        },
    };
}

async function workerThread() {
    globalThis.self = globalThis;
    self.crypto ??= webcrypto;
    self.postMessage = (data, transfer) => parentPort.postMessage(data, transfer);
    self.fetch = async url => new Response(readFileSync(new URL(url)));
    self.indexedDB = memoryIndexedDB();
    await import(workerData);
    parentPort.on("message", data => self.onmessage({ data }));
}

if (isMainThread) {
    const [host, ...args] = process.argv.slice(2);
    await { wasi, worker }[host](args);
} else {
    await workerThread();
}
