/// Every test named here runs on each engine, given its backend.
macro_rules! on_each_engine {
    ($($name:ident)*) => {
        mod interpreter {
            $(#[test] fn $name() { super::$name(calcvba_host::Backend::Interpreter); })*
        }
        // Under WASI and on Windows on ARM nothing can park a JIT run.
        #[cfg(all(
            feature = "jit",
            not(any(target_os = "wasi", all(windows, target_arch = "aarch64")))
        ))]
        mod jit {
            $(#[test] fn $name() { super::$name(calcvba_host::Backend::Jit); })*
        }
        /// On a page, where a JIT run can park only if the program was entered for that.
        #[cfg(all(target_family = "wasm", target_os = "unknown"))]
        mod browser {
            $(#[wasm_bindgen_test::wasm_bindgen_test]
            async fn $name() {
                let run = calcvba_wasm_code::coroutine::enter(|| {
                    super::$name(calcvba_host::Backend::Jit);
                });
                wasm_bindgen_futures::JsFuture::from(run).await.unwrap();
            })*
        }
    };
}
