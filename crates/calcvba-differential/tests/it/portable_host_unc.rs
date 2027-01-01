//! ww33's unc1 probe (`conformance/excel-measurements/portable-host-ww33/unc1.bas`, Excel
//! 16.0.20625) on Linux in windows-faithful mode, with `C:` and the administrative share
//! `\\localhost\C$` mounted on the same scratch folder, as they are one drive on Windows. The
//! whole answer line is compared with Excel's row in `excel-answers.tsv`.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use calcvba_differential::{Canon, Executor, run_with_engine_setup};
use calcvba_hal::{HostPolicy, model::native_host_profile};

fn excel_answer(probe: &str) -> &'static str {
    include_str!("../../../../conformance/excel-measurements/portable-host-ww33/excel-answers.tsv")
        .lines()
        .find_map(|line| line.strip_prefix(probe)?.strip_prefix("\tcompile=ok\t"))
        .unwrap()
}

#[test]
fn unc_paths_on_a_mounted_share_match_excel_ww33_unc1() {
    let source =
        include_str!("../../../../conformance/excel-measurements/portable-host-ww33/unc1.bas")
            .replace(
                "Public Function Main() As String",
                "Public Function Probe() As String",
            )
            .replace("    Main = out", "    Probe = out");
    let source = format!(
        "{source}\r\nPublic Sub Main()\r\n    Dim answer As String\r\n    answer = Probe()\r\nEnd Sub\r\n"
    );
    for executor in [Executor::Vm3, Executor::Jit] {
        let root = std::env::temp_dir().join(format!(
            "calcvba-ww33-unc1-{executor:?}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(root.join("Work/DnaCalc/codex-runs/ww33/scratch/fso")).unwrap();
        let outcome = run_with_engine_setup(executor, &source, &|engine| {
            engine.set_hal_profile(native_host_profile());
            engine.set_host_policy(HostPolicy::native());
            engine.set_portability_mode(calcvba_symbol::portability::Mode::WindowsFaithful);
            let policy = engine
                .host_policy()
                .clone()
                .with_windows_drive_root('C', &root)
                .with_windows_unc_root("localhost", "C$", &root);
            engine.set_host_policy(policy);
        });
        std::fs::remove_dir_all(&root).unwrap();
        let values = outcome
            .result
            .unwrap_or_else(|why| panic!("{executor:?}: {why}"));
        assert_eq!(
            values.last(),
            Some(&Canon::Str(excel_answer("unc1").to_owned())),
            "{executor:?}"
        );
    }
}
