//! A stack of its own for a run that may park, through JavaScript promises (JSPI).
//!
//! An export wrapped in `WebAssembly.promising` runs on a stack of its own, and a call of an import
//! wrapped in `WebAssembly.Suspending` leaves that stack until the promise it gives is resolved.
//! No JavaScript may be between the two, so [`enter`] has to be the way into the program for
//! everything that starts or resumes a coroutine: that waits too, for as long as the coroutine
//! runs. The promises resolve at once, so no message or timer comes in between.
//!
//! The engine changes only its own stack. The stack in memory that Rust uses, and the one of
//! compiled code, are changed here, by the functions of a small module ([`glue`]).

/// Whether a coroutine can start here: the browser has JSPI, the program is linked with
/// `--export=__stack_pointer`, and it was entered with [`enter`].
pub fn available() -> bool {
    imp::available()
}

pub use imp::Coroutine;
#[cfg(feature = "bindgen-host")]
pub use imp::enter;
pub use imp::park;

#[cfg(not(feature = "bindgen-host"))]
mod imp {
    /// Only a program built with wasm-bindgen has coroutines so far.
    pub struct Coroutine(std::convert::Infallible);

    pub fn available() -> bool {
        false
    }

    impl Coroutine {
        pub fn new(_: Box<dyn FnOnce()>) -> Option<Self> {
            None
        }

        pub fn resume(&mut self) -> bool {
            match self.0 {}
        }
    }

    pub fn park() {
        unreachable!("no coroutine runs");
    }
}

#[cfg(feature = "bindgen-host")]
mod imp {
    use crate::stack::{RUST, Spare, main_stack};
    use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array, WebAssembly};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use wasm_bindgen::prelude::*;

    /// A stack in memory for Rust, as large as the program's own.
    struct RustStack(Vec<u128>);

    impl RustStack {
        fn new() -> Self {
            let (low, high) = main_stack();
            Self(Vec::with_capacity((high - low) / 16))
        }

        fn ends(&self) -> (usize, usize) {
            let low = self.0.as_ptr() as usize;
            (low, low + self.0.capacity() * 16)
        }
    }

    /// What runs on a stack of its own, and the promises that others wait for.
    struct Segment {
        body: Cell<Option<Box<dyn FnOnce()>>>,
        rust: RustStack,
        /// The stack for compiled code, unless it goes on where the one that entered it is.
        compiled: RefCell<Option<Spare>>,
        /// Lets the one who started or resumed it go on: 0 when it parked, 1 when it ended,
        /// 2 when it trapped.
        resumer: Cell<Option<Function>>,
        /// Lets it go on itself.
        wake: Cell<Option<Function>>,
        ended: Cell<bool>,
        /// Why it can never end.
        trap: RefCell<String>,
    }

    pub struct Coroutine(Rc<Segment>);

    /// The functions of the glue module, as places in the program's table. They take the segment
    /// that is started, resumed or parked.
    #[derive(Clone, Copy)]
    struct Glue {
        start: Suspends,
        resume: Suspends,
        park: Suspends,
    }

    type Suspends = extern "C" fn(*const Segment) -> i32;

    thread_local! {
        /// `None` before the first use; `Some(None)` where there is no JSPI.
        static GLUE: Cell<Option<Option<Glue>>> = const { Cell::new(None) };
        /// `WebAssembly.promising` of the glue's `run`.
        static RUN: RefCell<Option<Function>> = const { RefCell::new(None) };
        /// What runs, if it is on a stack of its own, which it can leave then.
        static CURRENT: RefCell<Option<Rc<Segment>>> = const { RefCell::new(None) };
        /// A stack for the next [`enter`].
        static ENTRY: RefCell<Option<RustStack>> = const { RefCell::new(None) };
    }

    impl Segment {
        fn new(body: Box<dyn FnOnce()>, rust: RustStack, compiled: Option<Spare>) -> Rc<Self> {
            Rc::new(Self {
                body: Cell::new(Some(body)),
                rust,
                compiled: RefCell::new(compiled),
                resumer: Cell::new(None),
                wake: Cell::new(None),
                ended: Cell::new(false),
                trap: RefCell::default(),
            })
        }

        /// The segment that JavaScript or the glue passes on.
        fn from_address(address: *const Self) -> Rc<Self> {
            // SAFETY: it is the address of a segment in an `Rc`, which whoever started or resumed it
            // keeps until it parks or ends.
            unsafe {
                Rc::increment_strong_count(address);
                Rc::from_raw(address)
            }
        }

        /// Its code runs from here on, until it [leaves](Self::leave). In between other code may
        /// run, which finds everything as it was outside.
        fn arrive(self: &Rc<Self>) {
            CURRENT.set(Some(Rc::clone(self)));
            RUST.set(Some(self.rust.ends()));
            if let Some(compiled) = &mut *self.compiled.borrow_mut() {
                compiled.exchange();
            }
        }

        fn leave(&self) {
            CURRENT.set(None);
            RUST.set(None);
            if let Some(compiled) = &mut *self.compiled.borrow_mut() {
                compiled.exchange();
            }
        }

        /// Run it from its start, on its own stack, until it parks or ends. The promise resolves,
        /// or fails when it trapped, with the body.
        fn run(self: &Rc<Self>) -> Result<JsValue, JsValue> {
            let run = RUN.with_borrow(Clone::clone).expect("the glue is there");
            let address = Rc::as_ptr(self) as u32;
            let top = self.rust.ends().1 as u32;
            run.call2(&JsValue::NULL, &address.into(), &top.into())
        }
    }

    fn current() -> Option<Rc<Segment>> {
        CURRENT.with_borrow(Clone::clone)
    }

    fn property(object: &JsValue, name: &str) -> Option<JsValue> {
        Reflect::get(object, &name.into())
            .ok()
            .filter(|value| !value.is_undefined())
    }

    fn glue() -> Option<Glue> {
        if let Some(glue) = GLUE.get() {
            return glue;
        }
        let glue = make_glue();
        GLUE.set(Some(glue));
        glue
    }

    /// An import that leaves the stack of the WebAssembly that calls it.
    fn suspending(kind: &Function, import: fn(Rc<Segment>) -> Promise) -> Option<JsValue> {
        let import = Closure::<dyn Fn(u32) -> Promise>::new(move |address: u32| {
            import(Segment::from_address(address as *const Segment))
        });
        Reflect::construct(kind, &Array::of1(&import.into_js_value())).ok()
    }

    /// A promise that `slot` resolves.
    fn promise(slot: &Cell<Option<Function>>) -> Promise {
        Promise::new(&mut |resolve, _| slot.set(Some(resolve)))
    }

    /// Resolve the promise of `slot`, once.
    fn resolve(slot: &Cell<Option<Function>>, value: i32) {
        if let Some(promise) = slot.take() {
            let _ = promise.call1(&JsValue::NULL, &value.into());
        }
    }

    fn start(segment: Rc<Segment>) -> Promise {
        let left = promise(&segment.resumer);
        let result = segment.run();
        let ended = Closure::once_into_js(move |error: JsValue| {
            if segment.ended.get() {
                return resolve(&segment.resumer, 1);
            }
            *segment.trap.borrow_mut() = format!("{error:?}");
            resolve(&segment.resumer, 2);
        });
        let ended: &Function = ended.unchecked_ref();
        match result {
            Ok(result) => {
                let then: Function = property(&result, "then")
                    .expect("a promise has it")
                    .unchecked_into();
                let _ = then.call2(&result, ended, ended);
            }
            Err(error) => {
                let _ = ended.call1(&JsValue::NULL, &error);
            }
        }
        left
    }

    fn resume(segment: Rc<Segment>) -> Promise {
        let left = promise(&segment.resumer);
        resolve(&segment.wake, 0);
        left
    }

    fn leave(segment: Rc<Segment>) -> Promise {
        let woken = promise(&segment.wake);
        resolve(&segment.resumer, 0);
        woken
    }

    fn make_glue() -> Option<Glue> {
        let api = property(&js_sys::global(), "WebAssembly")?;
        let kind: Function = property(&api, "Suspending")?.dyn_into().ok()?;
        let promising: Function = property(&api, "promising")?.dyn_into().ok()?;
        let stack_pointer = property(&wasm_bindgen::exports(), "__stack_pointer")?;

        let own = Object::new();
        for (name, value) in [
            ("sp", stack_pointer),
            ("table", wasm_bindgen::function_table()),
            ("start", suspending(&kind, start)?),
            ("resume", suspending(&kind, resume)?),
            ("park", suspending(&kind, leave)?),
        ] {
            Reflect::set(&own, &name.into(), &value).ok()?;
        }
        let imports = Object::new();
        Reflect::set(&imports, &"calcvba".into(), &own).ok()?;
        let module = WebAssembly::Module::new(&Uint8Array::from(super::glue().as_slice())).ok()?;
        let instance = WebAssembly::Instance::new(&module, &imports).ok()?;
        let exports: JsValue = instance.exports().into();
        let run = promising
            .call1(&JsValue::NULL, &property(&exports, "run")?)
            .ok()?;
        RUN.set(Some(run.unchecked_into()));

        let table: WebAssembly::Table = wasm_bindgen::function_table().unchecked_into();
        let first = table.grow(3).ok()?;
        for (place, name) in (first..).zip(["start", "resume", "park"]) {
            table
                .set(place, property(&exports, name)?.unchecked_ref())
                .ok()?;
        }
        // SAFETY: a function pointer is a place in the table, and the functions there have this type.
        let at = |place: u32| unsafe { std::mem::transmute::<usize, Suspends>(place as usize) };
        Some(Glue {
            start: at(first),
            resume: at(first + 1),
            park: at(first + 2),
        })
    }

    pub fn available() -> bool {
        CURRENT.with_borrow(Option::is_some) && glue().is_some()
    }

    /// The place in the program's table of what the glue's `run` calls on the new stack.
    pub(super) fn body_place() -> i32 {
        extern "C" fn run_body(segment: *const Segment) {
            let segment = Segment::from_address(segment);
            let body = segment.body.take().expect("it starts once");
            segment.arrive();
            body();
            segment.leave();
            segment.ended.set(true);
        }
        run_body as extern "C" fn(*const Segment) as usize as i32
    }

    impl Coroutine {
        pub fn new(body: Box<dyn FnOnce()>) -> Option<Self> {
            available().then(|| Self(Segment::new(body, RustStack::new(), Some(Spare::new()))))
        }

        /// Run it until it parks (`false`) or ends (`true`). It must not have ended before.
        pub fn resume(&mut self) -> bool {
            let glue = glue().expect("a coroutine exists");
            let outer = current().expect("a coroutine is resumed from inside `enter`");
            let body = self.0.body.take();
            let starts = body.is_some();
            self.0.body.set(body);
            outer.leave();
            let told = if starts {
                (glue.start)(Rc::as_ptr(&self.0))
            } else {
                (glue.resume)(Rc::as_ptr(&self.0))
            };
            outer.arrive();
            assert!(told < 2, "a coroutine trapped: {}", self.0.trap.borrow());
            self.0.ended.get()
        }
    }

    pub fn park() {
        let segment = current().expect("only a coroutine parks");
        let glue = glue().expect("a coroutine runs");
        segment.leave();
        (glue.park)(Rc::as_ptr(&segment));
        segment.arrive();
    }

    /// Run `body` where it can start and resume coroutines. While it waits for one, this returns to
    /// the browser, whose next message or timer still comes only after `body`; microtasks may come
    /// before. The promise resolves when `body` has ended.
    ///
    /// From inside another one it is a plain call, in which no coroutine starts or goes on: the
    /// JavaScript between the two could not wait.
    pub fn enter(body: impl FnOnce() + 'static) -> Promise {
        let outer = CURRENT.take();
        if outer.is_some() || glue().is_none() {
            body();
            CURRENT.set(outer);
            return Promise::resolve(&JsValue::UNDEFINED);
        }
        let stack = ENTRY.take().unwrap_or_else(RustStack::new);
        let segment = Segment::new(Box::new(body), stack, None);
        let ended = match segment.run() {
            Ok(ended) => ended,
            Err(error) => return Promise::reject(&error),
        };
        let done = Closure::once_into_js(move |_: JsValue| {
            ENTRY.set(Rc::into_inner(segment).map(|segment| segment.rust));
        });
        let then: Function = property(&ended, "then")
            .expect("a promise has it")
            .unchecked_into();
        then.call1(&ended, &done)
            .map_or_else(|error| Promise::reject(&error), JsCast::unchecked_into)
    }
}

/// The module between the program and its suspending imports.
///
/// ```text
/// run(segment, top)     found = sp; sp = top; body(segment); sp = found
/// start, resume, park   s = sp; sp = found; import(...); found = sp; sp = s
/// ```
///
/// `sp` is where Rust's stack in memory is used up to. `found` is what it was when the code that
/// runs came onto the engine: JavaScript and what it calls go on there.
#[cfg(feature = "bindgen-host")]
fn glue() -> Vec<u8> {
    use wasm_encoder::{
        CodeSection, ConstExpr, EntityType, ExportKind, ExportSection, Function, FunctionSection,
        GlobalSection, GlobalType, ImportSection, Module, RefType, TableType, TypeSection, ValType,
    };
    let i32_ = ValType::I32;
    let global = GlobalType {
        val_type: i32_,
        mutable: true,
        shared: false,
    };
    let (sp, found) = (0, 1);
    let mut types = TypeSection::new();
    types.ty().function([i32_], [i32_]);
    types.ty().function([i32_, i32_], []);
    types.ty().function([i32_], []);
    let mut imports = ImportSection::new();
    imports.import("calcvba", "sp", EntityType::Global(global));
    imports.import(
        "calcvba",
        "table",
        EntityType::Table(TableType {
            element_type: RefType::FUNCREF,
            table64: false,
            minimum: 0,
            maximum: None,
            shared: false,
        }),
    );
    let mut functions = FunctionSection::new();
    let mut exports = ExportSection::new();
    let mut code = CodeSection::new();
    for (index, name) in (0..).zip(["start", "resume", "park"]) {
        imports.import("calcvba", name, EntityType::Function(0));
        functions.function(0);
        exports.export(name, ExportKind::Func, 3 + index);
        let mut function = Function::new([(1, i32_)]);
        function
            .instructions()
            .global_get(sp)
            .local_set(1)
            .global_get(found)
            .global_set(sp)
            .local_get(0)
            .call(index)
            .global_get(sp)
            .global_set(found)
            .local_get(1)
            .global_set(sp)
            .end();
        code.function(&function);
    }
    functions.function(1);
    exports.export("run", ExportKind::Func, 6);
    let mut function = Function::new([]);
    function
        .instructions()
        .global_get(sp)
        .global_set(found)
        .local_get(1)
        .global_set(sp)
        .local_get(0)
        .i32_const(imp::body_place())
        .call_indirect(0, 2)
        .global_get(found)
        .global_set(sp)
        .end();
    code.function(&function);
    let mut globals = GlobalSection::new();
    globals.global(global, &ConstExpr::i32_const(0));
    let mut module = Module::new();
    module
        .section(&types)
        .section(&imports)
        .section(&functions)
        .section(&globals)
        .section(&exports)
        .section(&code);
    module.finish()
}
