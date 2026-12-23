//! The host of a program built with wasm-bindgen, which gives a program its own memory and
//! function table. Link the program with `--growable-table`.

use js_sys::WebAssembly::{Instance, Module, Table};
use js_sys::{Object, Reflect, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};

pub(super) struct Bindgen;

fn table() -> Table {
    wasm_bindgen::function_table().unchecked_into()
}

fn instantiate(module: &[u8]) -> Result<(), JsValue> {
    let own = Object::new();
    Reflect::set(&own, &"memory".into(), &wasm_bindgen::memory())?;
    Reflect::set(&own, &"table".into(), &table())?;
    let imports = Object::new();
    Reflect::set(&imports, &"calcvba".into(), &own)?;
    Instance::new(&Module::new(&Uint8Array::from(module))?, &imports)?;
    Ok(())
}

impl super::Host for Bindgen {
    fn grow_table(&self, count: u32) -> Option<u32> {
        table().grow(count).ok()
    }

    fn instantiate(&self, module: &[u8]) -> Result<(), String> {
        instantiate(module).map_err(|error| format!("{error:?}"))
    }

    fn clear_table(&self, first: u32, count: u32) {
        let table = table();
        for place in first..first + count {
            // Leaving a function in its place only keeps it in memory.
            let _ = table.set(place, JsValue::NULL.unchecked_ref());
        }
    }
}
