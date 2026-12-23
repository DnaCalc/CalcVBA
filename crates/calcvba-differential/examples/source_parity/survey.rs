//! Run every reviewed module on both engines: `source_parity survey`.
//!
//! The suites are the tracked modules, projects and workbooks of this repository, those of a DNA
//! Calc checkout, and the workbooks of the macro corpus whose SHA-256 is on its triage-clean
//! list. Each distinct project runs in its own Bubblewrap sandbox: no network, no home folder,
//! read-only input, limited memory and time.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use serde_json::{Value, json};

const MEMORY: u64 = 8 << 30;
/// A run that prints nothing for this long is stopped.
const SILENCE: Duration = Duration::from_secs(60);
/// Results that need an explanation. Every other status is the same on both engines.
const UNEQUAL: &[&str] = &[
    "different",
    "vm3-stopped",
    "jit-stopped",
    "jit-refused",
    "crashed",
    "timeout",
];

#[derive(Clone)]
struct Job {
    suite: &'static str,
    /// Name in the report.
    name: String,
    input: PathBuf,
    /// Folders and files the sandbox shows, at their own paths.
    visible: Vec<PathBuf>,
}

struct Options {
    out: PathBuf,
    jobs: usize,
    calcvba: PathBuf,
    dnacalc: Option<PathBuf>,
    corpus: Option<PathBuf>,
    only: Vec<String>,
    wasm: Option<WasmWorker>,
}

struct WasmWorker {
    node: PathBuf,
    module: PathBuf,
    root: PathBuf,
}

fn options(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let calcvba = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(|err| err.to_string())?;
    let present = |path: PathBuf| path.is_dir().then_some(path);
    let mut options = Options {
        out: calcvba.join("temp/parity-survey"),
        jobs: std::thread::available_parallelism().map_or(2, |count| (count.get() / 2).max(1)),
        dnacalc: present(calcvba.join("../DnaCalc")),
        corpus: std::env::home_dir().and_then(|home| present(home.join("corpus-macro"))),
        calcvba,
        only: Vec::new(),
        wasm: None,
    };
    let mut args = args;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--out" => options.out = value()?.into(),
            "--jobs" => options.jobs = value()?.parse().map_err(|_| "--jobs needs a number")?,
            "--dnacalc" => options.dnacalc = Some(value()?.into()),
            "--corpus" => options.corpus = Some(value()?.into()),
            "--only" => options.only.push(value()?),
            "--wasm" => {
                let path = value()?;
                let module = fs::canonicalize(&path).map_err(|err| format!("{path}: {err}"))?;
                if !module.is_file() {
                    return Err(format!("--wasm needs a file: {path}"));
                }
                let node = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                    .map(|dir| dir.join("node"))
                    .find(|node| node.is_file())
                    .ok_or("node not found on PATH")?;
                options.wasm = Some(WasmWorker {
                    node,
                    module,
                    root: options.calcvba.clone(),
                });
            }
            _ => return Err(format!("unknown option {arg}")),
        }
    }
    for path in [&mut options.dnacalc, &mut options.corpus]
        .into_iter()
        .flatten()
    {
        *path = path
            .canonicalize()
            .map_err(|err| format!("{}: {err}", path.display()))?;
    }
    Ok(options)
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn tracked(root: &Path) -> Result<Vec<PathBuf>, String> {
    let listed = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z"])
        .output()
        .map_err(|err| err.to_string())?;
    if !listed.status.success() {
        return Err(format!("git ls-files failed in {}", root.display()));
    }
    Ok(String::from_utf8_lossy(&listed.stdout)
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect())
}

fn write_list(folder: &Path, number: usize, list: &Value) -> Result<PathBuf, String> {
    let path = folder.join(format!("{number}.json"));
    fs::write(&path, list.to_string()).map_err(|err| err.to_string())?;
    Ok(path)
}

/// The tracked inputs of one repository. A module beside a project file runs in that project,
/// one beside loose class modules runs with them, and a `project.json` sample as it lists.
fn repository(
    suite: &'static str,
    root: &Path,
    lists: &Path,
    jobs: &mut Vec<Job>,
) -> Result<(), String> {
    // Vendored projects carry no triage verdict, so they never run.
    let files: Vec<PathBuf> = tracked(root)?
        .into_iter()
        .filter(|file| !file.starts_with(".external"))
        .collect();
    let project_folders: BTreeSet<&Path> = files
        .iter()
        .filter(|file| matches!(extension(file).as_str(), "basproj" | "vbp"))
        .filter_map(|file| file.parent())
        .collect();
    let samples: Vec<&PathBuf> = files
        .iter()
        .filter(|file| {
            file.ends_with("project.json") && file.to_string_lossy().contains("tests/corpus/")
        })
        .collect();
    let mut support: BTreeMap<&Path, Vec<&PathBuf>> = BTreeMap::new();
    for file in &files {
        if extension(file) == "cls" || file.ends_with("ProbeFmt.bas") {
            support
                .entry(file.parent().unwrap_or(Path::new("")))
                .or_default()
                .push(file);
        }
    }
    let mut add = |name: &Path, input: PathBuf, extra: Option<PathBuf>| {
        jobs.push(Job {
            suite,
            name: name.to_string_lossy().into_owned(),
            input,
            visible: std::iter::once(root.to_owned()).chain(extra).collect(),
        });
    };
    let mut class_folders = BTreeSet::new();
    for (number, file) in files.iter().enumerate() {
        let folder = file.parent().unwrap_or(Path::new(""));
        let in_project = folder
            .ancestors()
            .any(|folder| !folder.as_os_str().is_empty() && project_folders.contains(folder));
        let in_sample = samples.iter().any(|sample| {
            sample
                .parent()
                .is_some_and(|parent| file.starts_with(parent))
        });
        match extension(file).as_str() {
            "basproj" | "vbp" | "xlsm" | "xlsb" | "xls" | "xlam" => {
                add(file, root.join(file), None);
            }
            "bas" | "cls" if in_project || in_sample => {}
            "bas" => match support.get(folder) {
                Some(beside) if !beside.contains(&file) => {
                    let modules: Vec<_> = std::iter::once(file)
                        .chain(beside.iter().copied())
                        .map(|module| root.join(module))
                        .collect();
                    let list = write_list(lists, number, &json!({"modules": modules}))?;
                    add(file, list.clone(), Some(list));
                }
                _ => add(file, root.join(file), None),
            },
            "cls" if class_folders.insert(folder) => {
                let modules: Vec<_> = support[folder]
                    .iter()
                    .map(|module| root.join(module))
                    .collect();
                let list = write_list(lists, number, &json!({"modules": modules}))?;
                add(file, list.clone(), Some(list));
            }
            "json" if samples.contains(&file) => {
                let read = |path: &Path| -> Result<Value, String> {
                    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
                    serde_json::from_str(&text).map_err(|err| err.to_string())
                };
                let sample = read(&root.join(file))?;
                let modules: Vec<_> = sample["modules"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|module| Some(root.join(folder).join(module["path"].as_str()?)))
                    .collect();
                let formulas: Vec<Value> = sample["cases"]
                    .as_str()
                    .and_then(|cases| read(&root.join(folder).join(cases)).ok())
                    .and_then(|cases| {
                        Some(
                            cases
                                .as_array()?
                                .iter()
                                .map(|case| case["formula"].clone())
                                .collect(),
                        )
                    })
                    .unwrap_or_default();
                let list = write_list(
                    lists,
                    number,
                    &json!({"modules": modules, "formulas": formulas,
                        "references": sample["references"]}),
                )?;
                add(file, list.clone(), Some(list));
            }
            _ => {}
        }
    }
    Ok(())
}

/// The corpus workbooks on the triage-clean list, by the content they have now. A workbook that
/// is not on the list is never opened.
fn corpus(root: &Path, jobs: &mut Vec<Job>) -> Result<(), String> {
    let read =
        |name: &str| fs::read_to_string(root.join(name)).map_err(|err| format!("{name}: {err}"));
    let clean: BTreeSet<String> = read("clean.sha")?
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let mut files = Vec::new();
    for shard in fs::read_dir(root.join("wb")).map_err(|err| err.to_string())? {
        let shard = shard.map_err(|err| err.to_string())?.path();
        for file in fs::read_dir(shard).map_err(|err| err.to_string())? {
            files.push(file.map_err(|err| err.to_string())?.path());
        }
    }
    files.sort();
    let mut met = BTreeSet::new();
    for batch in files.chunks(200) {
        let sums = Command::new("sha256sum")
            .args(batch)
            .output()
            .map_err(|err| err.to_string())?;
        for line in String::from_utf8_lossy(&sums.stdout).lines() {
            let Some((sum, path)) = line.split_once("  ") else {
                continue;
            };
            if clean.contains(sum) && met.insert(sum.to_owned()) {
                let input = PathBuf::from(path);
                jobs.push(Job {
                    suite: "corpus",
                    name: sum.to_owned(),
                    visible: vec![input.clone()],
                    input,
                });
            }
        }
    }
    println!(
        "corpus: {} of {} triage-clean workbooks are here",
        met.len(),
        clean.len()
    );
    Ok(())
}

fn sandboxed(visible: &BTreeSet<&PathBuf>, wasm: Option<&WasmWorker>) -> Result<Command, String> {
    let mut command = Command::new("prlimit");
    // V8 reserves a large range of inaccessible addresses. Limit writable data there.
    let limit = if wasm.is_some() { "--data" } else { "--as" };
    command
        .arg(format!("{limit}={MEMORY}"))
        .arg("--core=0")
        .arg("bwrap");
    command.args(["--unshare-all", "--die-with-parent", "--clearenv"]);
    command.args(["--setenv", "TZ", "UTC", "--setenv", "LANG", "C.UTF-8"]);
    for folder in ["/usr", "/lib", "/lib64", "/bin"] {
        command.args(["--ro-bind", folder, folder]);
    }
    command.args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]);
    for path in visible {
        command.arg("--ro-bind").arg(path).arg(path);
    }
    if let Some(wasm) = wasm {
        command.arg("--ro-bind").arg(&wasm.node).arg("/node");
        command
            .arg("--ro-bind")
            .arg(&wasm.module)
            .arg("/worker.wasm");
        for file in ["scripts/run-wasm.mjs", "examples/browser/code.mjs"] {
            command
                .arg("--ro-bind")
                .arg(wasm.root.join(file))
                .arg(format!("/{file}"));
        }
        command.args([
            "--",
            "/node",
            "--no-warnings",
            "/scripts/run-wasm.mjs",
            "/worker.wasm",
        ]);
    } else {
        let runner = std::env::current_exe().map_err(|err| err.to_string())?;
        command.arg("--ro-bind").arg(runner).arg("/runner");
        command.args(["--", "/runner"]);
    }
    Ok(command)
}

/// The project key of each input, read in the sandbox.
fn digests(jobs: &[Job]) -> Result<Vec<Option<String>>, String> {
    let mut command = sandboxed(&jobs.iter().flat_map(|job| &job.visible).collect(), None)?;
    command.arg("digest");
    command.args(jobs.iter().map(|job| &job.input));
    let output = command
        .stderr(Stdio::null())
        .output()
        .map_err(|err| err.to_string())?;
    let found: Vec<Option<String>> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| (!line.is_empty()).then(|| line.to_owned()))
        .collect();
    if found.len() == jobs.len() {
        return Ok(found);
    }
    if jobs.len() == 1 {
        return Ok(vec![None]);
    }
    // One of them ended the process.
    let (left, right) = jobs.split_at(jobs.len() / 2);
    let mut found = digests(left)?;
    found.extend(digests(right)?);
    Ok(found)
}

/// A refusal naming a procedure is followed by another compile without its body.
fn ends_project(row: &Value) -> bool {
    match row["status"].as_str() {
        Some("input" | "compile") => true,
        Some("jit-refused") => row.get("procedure").is_none(),
        _ => false,
    }
}

#[test]
fn only_a_project_wide_refusal_ends_the_worker() {
    assert!(!ends_project(
        &json!({"status": "jit-refused", "procedure": "Skipped"})
    ));
    assert!(ends_project(&json!({"status": "jit-refused"})));
}

/// Run one project, starting again after the run that ended the process.
fn run(job: &Job, wasm: Option<&WasmWorker>) -> Result<Vec<Value>, String> {
    let mut rows = Vec::new();
    let mut first = 0;
    let mut lost = 0;
    // A run stopped for taking too long, which starts again with few steps.
    let mut slow = None;
    loop {
        let mut child = sandboxed(&job.visible.iter().collect(), wasm)?
            .arg("worker")
            .arg(&job.input)
            .arg(first.to_string())
            .args((slow == Some(first)).then_some("few"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| err.to_string())?;
        let (sender, lines) = mpsc::channel();
        let stdout = child.stdout.take().expect("a piped output");
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let stderr = child.stderr.take().expect("a piped error output");
        let errors = std::thread::spawn(move || {
            // Node puts the cause before the stack trace.
            let mut first = Vec::new();
            let mut last = VecDeque::new();
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if first.len() < 6 {
                    first.push(line);
                    continue;
                }
                last.push_back(line);
                if last.len() > 6 {
                    last.pop_front();
                }
            }
            first.extend(last);
            first.join("\n")
        });
        let mut begun = json!({"begin": "compile"});
        let mut ended = false;
        let silent = loop {
            match lines.recv_timeout(SILENCE) {
                Ok(line) => {
                    let Ok(row) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    if row.get("begin").is_some() {
                        begun = row;
                    } else if row.get("done").is_some() {
                        ended = true;
                    } else if row.get("status").is_some() {
                        if row.get("run").is_some() {
                            // A failure between this result and the next begin
                            // must not be attributed to the completed run.
                            begun = Value::Null;
                        } else if ends_project(&row) {
                            ended = true;
                        }
                        // After a restart the project's own rows come again.
                        if rows.is_empty()
                            || lost == 0 && slow.is_none()
                            || row.get("run").is_some()
                        {
                            rows.push(row);
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => break true,
                Err(mpsc::RecvTimeoutError::Disconnected) => break false,
            }
        };
        if silent {
            let _ = child.kill();
        }
        let status = child.wait().map_err(|err| err.to_string())?;
        let _ = reader.join();
        let errors = errors.join().unwrap_or_default();
        if ended {
            if status.success() {
                return Ok(rows);
            }
            begun = Value::Null;
        }
        let run = begun["run"].as_u64();
        if silent
            && let Some(run) = run
            && slow != Some(run as usize)
        {
            first = run as usize;
            slow = Some(first);
            continue;
        }
        if begun.is_null() {
            begun = json!({"begin": "exit"});
        }
        begun["status"] = json!(if silent { "timeout" } else { "crashed" });
        begun["reason"] = json!(format!("{status}: {errors}"));
        rows.push(begun);
        lost += 1;
        match run {
            Some(run) if lost < 25 => first = run as usize + 1,
            _ => return Ok(rows),
        }
    }
}

fn report(counts: &BTreeMap<&str, BTreeMap<String, usize>>, projects: &BTreeMap<&str, usize>) {
    for (suite, statuses) in counts {
        println!("{suite}: {} projects", projects.get(suite).unwrap_or(&0));
        for (status, count) in statuses {
            println!("  {status:28} {count}");
        }
    }
}

/// True when every run is equal on both engines.
pub fn main(args: impl Iterator<Item = String>) -> Result<bool, String> {
    let options = options(args)?;
    fs::create_dir_all(&options.out).map_err(|err| err.to_string())?;
    let lists = options.out.join("lists");
    fs::create_dir_all(&lists).map_err(|err| err.to_string())?;
    let mut jobs = Vec::new();
    let folder = |name: &str| -> Result<PathBuf, String> {
        let folder = lists.join(name);
        fs::create_dir_all(&folder).map_err(|err| err.to_string())?;
        Ok(folder)
    };
    repository("calcvba", &options.calcvba, &folder("calcvba")?, &mut jobs)?;
    match &options.dnacalc {
        Some(root) => repository("dnacalc", root, &folder("dnacalc")?, &mut jobs)?,
        None => println!("dnacalc: no checkout (--dnacalc)"),
    }
    match &options.corpus {
        Some(root) => corpus(root, &mut jobs)?,
        None => println!("corpus: no workbooks (--corpus)"),
    }
    if !options.only.is_empty() {
        jobs.retain(|job| {
            options
                .only
                .iter()
                .any(|only| job.suite == only || job.name.contains(only.as_str()))
        });
    }
    println!("{} inputs", jobs.len());

    // Equal projects run once.
    let batches: Mutex<VecDeque<(usize, &[Job])>> =
        Mutex::new(jobs.chunks(40).enumerate().collect());
    let keys = Mutex::new(BTreeMap::new());
    parallel(options.jobs, || {
        while let Some((number, batch)) = next(&batches) {
            let found = digests(batch)?;
            keys.lock().unwrap().insert(number, found);
        }
        Ok(())
    })?;
    let keys: Vec<Option<String>> = keys.into_inner().unwrap().into_values().flatten().collect();
    let mut met = BTreeSet::new();
    let mut input_counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let mut distinct = VecDeque::new();
    for (job, key) in jobs.iter().zip(&keys) {
        let count = input_counts.entry(job.suite).or_default();
        count.0 += 1;
        if key.as_ref().is_none_or(|key| met.insert(key.clone())) {
            count.1 += 1;
            distinct.push_back(job);
        }
    }
    for (suite, (inputs, projects)) in &input_counts {
        println!("{suite}: {inputs} inputs, {projects} distinct projects");
    }

    let total = distinct.len();
    let distinct = Mutex::new(distinct);
    let rows_path = options.out.join("rows.jsonl");
    let unequal_path = options.out.join("unequal.jsonl");
    let create = |path: &Path| File::create(path).map_err(|err| err.to_string());
    let files = Mutex::new((create(&rows_path)?, create(&unequal_path)?, 0_usize));
    let counts: Mutex<BTreeMap<&str, BTreeMap<String, usize>>> = Mutex::default();
    let projects: Mutex<BTreeMap<&str, usize>> = Mutex::default();
    parallel(options.jobs, || {
        while let Some(job) = next(&distinct) {
            let rows = run(job, options.wasm.as_ref())?;
            let mut files = files.lock().unwrap();
            let mut counts = counts.lock().unwrap();
            *projects.lock().unwrap().entry(job.suite).or_default() += 1;
            for mut row in rows {
                row["suite"] = json!(job.suite);
                row["input"] = json!(job.name);
                let status = row["status"].as_str().unwrap_or_default().to_owned();
                if UNEQUAL.contains(&status.as_str()) {
                    writeln!(files.1, "{row}").map_err(|err| err.to_string())?;
                }
                *counts
                    .entry(job.suite)
                    .or_default()
                    .entry(status)
                    .or_default() += 1;
                writeln!(files.0, "{row}").map_err(|err| err.to_string())?;
            }
            files.2 += 1;
            if files.2.is_multiple_of(100) {
                println!("{} of {total} projects", files.2);
            }
        }
        Ok(())
    })?;
    let counts = counts.into_inner().unwrap();
    report(&counts, &projects.into_inner().unwrap());
    let unequal: usize = counts
        .values()
        .flat_map(|statuses| {
            UNEQUAL
                .iter()
                .filter_map(|status| statuses.get(*status).copied())
        })
        .sum();
    println!(
        "{unequal} unequal results; every row is in {}",
        rows_path.display()
    );
    Ok(unequal == 0)
}

fn next<T>(queue: &Mutex<VecDeque<T>>) -> Option<T> {
    queue.lock().unwrap().pop_front()
}

fn parallel(threads: usize, work: impl Fn() -> Result<(), String> + Sync) -> Result<(), String> {
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads.max(1)).map(|_| scope.spawn(&work)).collect();
        workers
            .into_iter()
            .try_for_each(|worker| worker.join().map_err(|_| "a survey thread failed")?)
    })
}
