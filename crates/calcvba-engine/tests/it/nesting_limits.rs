//! Sources that nest without end are refused, and `GoSub`s that never return raise error 28:
//! a workbook must not take down the program that opens or runs it.
use calcvba_engine::{Engine, HostConfig};

/// What a debug build needs for the deepest source the parser admits.
const STACK: usize = 32 << 20;

fn on_a_thread<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap()
}

fn sources(depth: usize) -> Vec<(&'static str, String)> {
    let main = |body: String| {
        format!(
            "Public result As String\r\nFunction f(x)\r\nf = x\r\nEnd Function\r\n\
             Sub Main()\r\nDim x\r\n{body}\r\nresult = \"ran\"\r\nEnd Sub\r\n"
        )
    };
    vec![
        ("operators", main(format!("x = 1{}", " + 1".repeat(depth)))),
        (
            "parentheses",
            main(format!("x = {}1{}", "(".repeat(depth), ")".repeat(depth))),
        ),
        ("signs", main(format!("x = {}1", "- ".repeat(depth)))),
        (
            "calls",
            main(format!("x = {}1{}", "f(".repeat(depth), ")".repeat(depth))),
        ),
        (
            "blocks",
            main(format!(
                "{}x = 1\r\n{}",
                "If True Then\r\n".repeat(depth),
                "End If\r\n".repeat(depth)
            )),
        ),
    ]
}

fn run(config: HostConfig, source: &str) -> Result<String, String> {
    Engine::new(config)
        .execute_source_with_variant_snapshot_clean(source)
        .map(|values| {
            values
                .iter()
                .find_map(|value| value.as_bstr().map(|text| text.to_string()))
                .unwrap_or_default()
        })
        .map_err(|error| format!("{error:?}"))
}

#[test]
fn a_source_nested_without_end_is_refused_and_a_deep_one_runs() {
    on_a_thread(|| {
        for (shape, source) in sources(300) {
            for config in [HostConfig::vm3(), HostConfig::jit()] {
                assert_eq!(run(config, &source).as_deref(), Ok("ran"), "{shape}");
            }
        }
        for (shape, source) in sources(100_000) {
            let refused = run(HostConfig::vm3(), &source).unwrap_err();
            assert!(
                refused.contains("too many nested"),
                "{shape}: {refused:.300}"
            );
        }
    });
}

#[test]
fn gosubs_that_never_return_raise_out_of_stack_space() {
    let source = "Public result As String\r\nSub Main()\r\nOn Error GoTo Failed\r\n\
                  Again:\r\nGoSub Again\r\nExit Sub\r\n\
                  Failed:\r\nresult = Err.Number & \" \" & Err.Description\r\nEnd Sub\r\n";
    for config in [HostConfig::vm3(), HostConfig::jit()] {
        assert_eq!(run(config, source).as_deref(), Ok("28 Out of stack space"));
    }
}
