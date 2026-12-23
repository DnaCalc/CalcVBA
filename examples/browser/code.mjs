// The imports that let CalcVBA's JIT run its code on WebAssembly (crates/calcvba-wasm-code).
// `program` gives the exports of the running program, which must export its memory and its
// function table: link it with --export-table and --growable-table.
export function codeImports(program) {
    return {
        grow(count) {
            try {
                return program().__indirect_function_table.grow(count);
            } catch {
                return -1;
            }
        },
        // 0, or the length of the message that says what was wrong.
        instantiate(start, length, message, room) {
            const { memory, __indirect_function_table: table } = program();
            const bytes = new Uint8Array(memory.buffer, start >>> 0, length).slice();
            try {
                new WebAssembly.Instance(new WebAssembly.Module(bytes), { calcvba: { memory, table } });
                return 0;
            } catch (error) {
                const text = new TextEncoder().encode(String(error)).slice(0, room);
                new Uint8Array(memory.buffer, message >>> 0, room).set(text);
                return text.length;
            }
        },
        clear(first, count) {
            const table = program().__indirect_function_table;
            for (let place = first; place < first + count; place++) table.set(place, null);
        },
    };
}
