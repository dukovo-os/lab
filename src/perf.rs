// SPDX-FileCopyrightText: 2026 The Dukovo contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! `dukovo-lab perf export`: a machine's result file for dukovo.org's
//! performance page (Dukovo's ADR 1001).
//!
//! The page shows Dukovo's speed against Linux on the lab's machines. One
//! measurement of a machine for a release is several runs of the test
//! [`TEST`]: in each, the machine boots its Linux twin, then Dukovo, and
//! both run the same benchmark program, so the two systems take turns from
//! run to run. The export reads every run of that test on the machine with
//! the release's build, all of them: there is no window or list of runs to
//! choose, so no run can be chosen for its numbers.
//!
//! Every run is kept whole, both systems' numbers from it, and the file
//! holds the runs themselves; the page takes each side's median and range.
//! A run is thrown away only when it says nothing of either system: its
//! test did not pass the first time (a rerun never counts), its process
//! ended before it recorded the test's result, or the two systems ran the
//! CPUs at different clocks. The benchmarks time one dependent add as they
//! start (`cpu_cycle`) and as they end (`cpu_cycle_end`), and each must
//! agree between the systems within [`CLOCK_TOLERANCE`]. A run thrown away
//! is in the file, with the reason.
//!
//! The file's format, `dukovo-performance/1`, is the one `ob bench
//! --public` writes for a virtual machine, described in Dukovo's
//! `docs/performance/README.md`. It names the machine only by its machine
//! file's `[public]` table, and is built from typed fields alone, never
//! from text a run logged; before it is written, it is searched for every
//! other value the machine file holds, and one found stops the export.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::Error;
use crate::bench::{self, KitAbout};
use crate::bundle::{LinuxKitRecord, Outcome, ResultsFile, RunRecord};
use crate::machines::{Machine, Public};
use crate::{status, store};

/// The test whose runs a result file is made of.
pub const TEST: &str = "performance/public";

/// The format the file is in, as its `format` field names it.
const FORMAT: &str = "dukovo-performance/1";

/// How many runs must be kept unless told otherwise: enough for a median
/// that one slow run does not move.
pub const LEAST_RUNS: usize = 5;

/// How far apart the two systems' times for one CPU cycle may be in a kept
/// run, as a share of the slower one's: 2%, as `ob bench --public` allows.
/// Both hold the CPUs at their base clock, so a run past it is one where a
/// system did not, and its times compare clocks, not systems.
const CLOCK_TOLERANCE: f64 = 0.02;

/// The rows that say the clock a run ran at, and when each is taken.
const CLOCK_ROWS: [(&str, &str); 2] =
    [("cpu_cycle", "as the benchmarks started"), ("cpu_cycle_end", "as they ended")];

/// What the POSIX benchmarks print before their scaling rows, with the
/// number of CPUs they may run on after it.
const CPUS_LINE: &str = "posix-bench: open/close scaling on ";

/// Why a run whose process ended in the middle of the test is not kept: a
/// run writes its results as it ends, so such a run has none.
const DIED: &str = "the run's process ended before it recorded the test's result, so it has \
                    nothing to compare";

/// `dukovo-lab perf export`: writes the result file of `machine`'s runs of
/// [`TEST`] with `build` to `out`.
pub fn export_command(
    machines: &[Machine],
    store: &Path,
    machine: &str,
    build: &str,
    least: usize,
    out: &Path,
) -> Result<String, Error> {
    let Some(machine) = machines.iter().find(|known| known.name == machine) else {
        return Err(Error::Usage(format!(
            "there is no machine {machine}; `dukovo-lab machines` lists them"
        )));
    };
    let text = export(machine, &runs_of(store, &machine.name, build)?, least)?;
    scrub(&text, &private_values(machine)?)?;
    fs::write(out, &text)
        .map_err(|err| Error::Harness(format!("writing {}: {err}", out.display())))?;
    Ok(text)
}

/// One run of [`TEST`] on the machine, as the export reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub id: String,
    /// When it started, in RFC 3339.
    pub started: String,
    /// Why the run says nothing of either system, when its test did not
    /// pass the first time or its process ended in the middle of it.
    pub unfinished: Option<String>,
    /// Each system's rows: nanoseconds per operation, by name.
    pub dukovo: BTreeMap<String, f64>,
    pub linux: BTreeMap<String, f64>,
    /// How many CPUs the POSIX benchmarks found on Linux, when they said.
    pub cpus: Option<u32>,
    /// The Linux kit the run measured against, as run.json names it.
    pub kit: Option<LinuxKitRecord>,
    /// The build, as `ob lab` names it: `0.13.0 fd2a9e8`.
    pub build: String,
}

impl Run {
    /// The run `record` names, with nothing measured yet.
    fn new(record: &RunRecord) -> Run {
        Run {
            id: record.id.clone(),
            started: record.started.clone(),
            unfinished: None,
            dukovo: BTreeMap::new(),
            linux: BTreeMap::new(),
            cpus: None,
            kit: record.linux_kit.clone(),
            build: record.build.clone().unwrap_or_default(),
        }
    }
}

/// Each row's time in a program's output, from the first line that gives
/// the row: a run prints each row once, and where two programs print the
/// same row (the clock rows, which the server benchmarks print too), the
/// first is the POSIX benchmarks'.
pub fn first_rows(text: &str) -> BTreeMap<String, f64> {
    let mut rows = BTreeMap::new();
    for (name, ns) in bench::rows_of(text) {
        rows.entry(name.to_string()).or_insert(ns);
    }
    rows
}

/// The number of CPUs the POSIX benchmarks say they may run on, in a
/// console log.
fn cpus_in(text: &str) -> Option<u32> {
    text.lines().find_map(|line| {
        let (_, rest) = line.split_once(CPUS_LINE)?;
        rest.split_whitespace().next()?.parse().ok()
    })
}

/// Every run in `store` that ran [`TEST`] on `machine` with `build`, in the
/// order they ran. A run whose test did not pass the first time, or whose
/// process ended in the middle of it, is there too, as [`Run::unfinished`].
pub fn runs_of(store: &Path, machine: &str, build: &str) -> Result<Vec<Run>, Error> {
    let mut bundles = Vec::new();
    let days = store.join("runs");
    for day in read_dir(&days)? {
        bundles.extend(read_dir(&day)?);
    }
    let mut runs = Vec::new();
    for bundle in bundles {
        let Some(record) = store::read_run(&bundle) else { continue };
        if record.build.as_deref() != Some(build)
            || !record.tests.iter().any(|test| test == TEST)
            || !record.machines.iter().any(|known| known.name == machine)
        {
            continue;
        }
        if let Some(run) = read_run(&bundle, &record, machine)? {
            runs.push(run);
        } else if died_in_test(store, &bundle, &record.id, machine) {
            runs.push(Run { unfinished: Some(DIED.into()), ..Run::new(&record) });
        }
    }
    runs.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(runs)
}

/// The folders in `dir`, or none when it does not exist.
fn read_dir(dir: &Path) -> Result<Vec<PathBuf>, Error> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(Error::Harness(format!("reading {}: {err}", dir.display()))),
    };
    Ok(entries.flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).collect())
}

/// Whether run `id`, in `bundle`, began [`TEST`] on `machine` and then
/// died, its process ending before the run did. It is one of the machine's
/// runs of the test all the same, so the file names it. A run still going
/// is not, nor is one that never began the test on the machine, as when
/// another machine of its pool took the test.
fn died_in_test(store: &Path, bundle: &Path, id: &str, machine: &str) -> bool {
    // The lock first, as `status` reads a run: a run writes its end to
    // run.json before it lets go of its lock, so a run.json with no end,
    // read once the lock is free, is a dead run's.
    if store::is_running(store, id)
        || store::read_run(bundle).is_none_or(|record| record.ended.is_some())
    {
        return false;
    }
    status::read_events(bundle).iter().any(|event| {
        event["event"] == "test-started" && event["test"] == TEST && event["machine"] == machine
    })
}

/// The run in `bundle`, whose run.json is `record`, as [`TEST`] ran on
/// `machine`; none when the test has no result there (the run is still
/// going, or ended before it recorded one).
fn read_run(bundle: &Path, record: &RunRecord, machine: &str) -> Result<Option<Run>, Error> {
    let path = bundle.join("results.json");
    let Ok(text) = fs::read_to_string(&path) else { return Ok(None) };
    let results: ResultsFile = serde_json::from_str(&text)
        .map_err(|err| Error::Harness(format!("{}: {err}", path.display())))?;
    let Some(result) =
        results.results.iter().find(|result| result.test == TEST && result.machine == machine)
    else {
        return Ok(None);
    };
    let mut run = Run::new(record);
    // The reason is the lab's own text, which may name the lab's
    // machines and network, so the file gives only what came out.
    let unfinished = match result.result {
        Outcome::Pass => None,
        Outcome::Fail => Some("the test failed on this run, so it measured nothing to compare"),
        Outcome::Error => Some("the lab broke during this run, so it measured nothing to compare"),
        Outcome::Skip => Some("the test was skipped on this run"),
    };
    if let Some(why) = unfinished {
        run.unfinished = Some(why.into());
        return Ok(Some(run));
    }
    // Each measure step's note holds every row its program printed.
    for note in result.steps.iter().filter_map(|step| step.note.as_deref()) {
        for (name, ns) in first_rows(note) {
            run.dukovo.entry(name).or_insert(ns);
        }
    }
    let twin = result
        .boot
        .map(|boot| bundle.join("logs").join(machine).join(format!("linux-boot-{boot}.log")));
    match twin.map(|log| fs::read(&log)) {
        Some(Ok(bytes)) => {
            // A serial line can carry a stray byte; the rows are ASCII.
            let text = String::from_utf8_lossy(&bytes);
            run.linux = first_rows(&text);
            run.cpus = cpus_in(&text);
        }
        _ => run.unfinished = Some("Linux's console log of this run is missing".into()),
    }
    Ok(Some(run))
}

/// Why `run` cannot be kept, if it cannot: its test did not pass, a system
/// printed no time for a CPU cycle as the benchmarks started or ended, or
/// the two systems' times at either are further apart than
/// [`CLOCK_TOLERANCE`].
pub fn why_not_kept(run: &Run) -> Option<String> {
    if let Some(why) = &run.unfinished {
        return Some(why.clone());
    }
    CLOCK_ROWS.into_iter().find_map(|(row, when)| {
        let cycle = |rows: &BTreeMap<String, f64>| rows.get(row).copied().filter(|&ns| ns > 0.0);
        let (Some(dukovo), Some(linux)) = (cycle(&run.dukovo), cycle(&run.linux)) else {
            return Some(format!(
                "a system printed no time for a CPU cycle {when}, so its clock is unknown"
            ));
        };
        let apart = (dukovo - linux).abs() / dukovo.max(linux);
        (apart > CLOCK_TOLERANCE).then(|| {
            format!(
                "the clocks differed {when}: a CPU cycle took {dukovo:.3} ns on Dukovo and \
                 {linux:.3} ns on Linux, {:.1}% apart, more than the {:.0}% allowed",
                apart * 100.0,
                CLOCK_TOLERANCE * 100.0
            )
        })
    })
}

/// A result file, as Dukovo's `docs/performance/README.md` describes it.
#[derive(Serialize)]
struct ResultFile<'a> {
    format: &'static str,
    measured: String,
    machine: MachineBlock<'a>,
    dukovo: Dukovo<'a>,
    linux: &'a KitAbout,
    method: Method,
    clock: Clock,
    source: Source<'a>,
    discarded: Vec<Discarded>,
    rows: Vec<Row>,
}

#[derive(Serialize)]
struct MachineBlock<'a> {
    label: &'a str,
    class: &'a str,
    cpu: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpus: Option<u32>,
    memory: &'a str,
}

#[derive(Serialize)]
struct Dukovo<'a> {
    version: &'a str,
    commit: &'a str,
}

#[derive(Serialize)]
struct Method {
    /// How many runs are kept, each of both systems.
    runs: usize,
    /// How the CPUs' speed was set: both systems held them at base.
    clock: &'static str,
    clock_tolerance: f64,
}

#[derive(Serialize)]
struct Clock {
    dukovo_ns: Vec<f64>,
    linux_ns: Vec<f64>,
    dukovo_end_ns: Vec<f64>,
    linux_end_ns: Vec<f64>,
}

#[derive(Serialize)]
struct Source<'a> {
    /// Every run the file was made from, kept or not, in order.
    run_ids: Vec<&'a str>,
}

#[derive(Serialize)]
struct Discarded {
    /// The run's number among [`Source::run_ids`], from 1.
    run: usize,
    reason: String,
}

#[derive(Serialize)]
struct Row {
    name: String,
    dukovo_ns: Vec<f64>,
    linux_ns: Vec<f64>,
}

/// Each kept run's time for `row` on one system, in run order.
fn samples(kept: &[&Run], row: &str, side: fn(&Run) -> &BTreeMap<String, f64>) -> Vec<f64> {
    kept.iter().filter_map(|run| side(run).get(row).copied()).collect()
}

fn dukovo_rows(run: &Run) -> &BTreeMap<String, f64> {
    &run.dukovo
}

fn linux_rows(run: &Run) -> &BTreeMap<String, f64> {
    &run.linux
}

/// The result file of `machine` from `runs`, every run of [`TEST`] on it
/// with one build, in order: all of them are in the file, kept or with
/// the reason they were not. Fails, writing nothing, when the machine has
/// no public label, fewer than `least` runs are kept, or the kept runs did
/// not measure one Linux kit that says what it is.
pub fn export(machine: &Machine, runs: &[Run], least: usize) -> Result<String, Error> {
    let Some(public) = &machine.public else {
        return Err(Error::Usage(format!(
            "{} has no [public] table in its machine file, and dukovo.org names a machine only \
             by its public label (see docs/machine-files.md)",
            machine.name
        )));
    };
    let Some(last) = runs.last() else {
        return Err(Error::Usage(format!(
            "no run of {TEST} on {} with this build is in the store",
            machine.name
        )));
    };
    let mut kept: Vec<&Run> = Vec::new();
    let mut discarded = Vec::new();
    for (number, run) in runs.iter().enumerate() {
        match why_not_kept(run) {
            Some(reason) => discarded.push(Discarded { run: number + 1, reason }),
            None => kept.push(run),
        }
    }
    if kept.len() < least {
        let reasons: Vec<String> = discarded
            .iter()
            .map(|discard| format!("run {}: {}", runs[discard.run - 1].id, discard.reason))
            .collect();
        return Err(Error::Usage(format!(
            "only {} of the {} runs of {TEST} on {} can be kept, and {least} are needed: run the \
             test again with the same build, and every run counts ({})",
            kept.len(),
            runs.len(),
            machine.name,
            reasons.join("; ")
        )));
    }
    let about = one_kit(&kept)?;
    let (version, commit) = last.build.split_once(' ').ok_or_else(|| {
        Error::Usage(format!(
            "the build \"{}\" is not a version and a commit, as `ob lab` names a build",
            last.build
        ))
    })?;
    let measured = kept.last().map_or(&last.started, |run| &run.started);
    let mut names: Vec<&String> = kept
        .iter()
        .flat_map(|run| run.dukovo.keys())
        .filter(|name| !name.starts_with("cpu_cycle"))
        .filter(|name| kept.iter().any(|run| run.linux.contains_key(*name)))
        .collect();
    names.sort_unstable();
    names.dedup();
    let file = ResultFile {
        format: FORMAT,
        measured: measured.chars().take(10).collect(),
        machine: machine_block(public, &kept),
        dukovo: Dukovo { version, commit: commit.trim() },
        linux: about,
        method: Method { runs: kept.len(), clock: "base", clock_tolerance: CLOCK_TOLERANCE },
        clock: Clock {
            dukovo_ns: samples(&kept, CLOCK_ROWS[0].0, dukovo_rows),
            linux_ns: samples(&kept, CLOCK_ROWS[0].0, linux_rows),
            dukovo_end_ns: samples(&kept, CLOCK_ROWS[1].0, dukovo_rows),
            linux_end_ns: samples(&kept, CLOCK_ROWS[1].0, linux_rows),
        },
        source: Source { run_ids: runs.iter().map(|run| run.id.as_str()).collect() },
        discarded,
        rows: names
            .into_iter()
            .map(|name| Row {
                name: name.clone(),
                dukovo_ns: samples(&kept, name, dukovo_rows),
                linux_ns: samples(&kept, name, linux_rows),
            })
            .collect(),
    };
    let mut text = serde_json::to_string_pretty(&file)
        .map_err(|err| Error::Harness(format!("writing the result file: {err}")))?;
    text.push('\n');
    Ok(text)
}

/// What the kept runs measured against: one kit, which says what Linux it
/// is.
fn one_kit<'a>(kept: &[&'a Run]) -> Result<&'a KitAbout, Error> {
    let mut kits = Vec::new();
    for run in kept {
        let Some(kit) = &run.kit else {
            return Err(Error::Usage(format!(
                "run {} names no Linux kit in its run.json: it was run without --linux, or by \
                 a dukovo-lab from before kits were recorded",
                run.id
            )));
        };
        kits.push((run, kit));
    }
    let (first, kit) = kits[0];
    if let Some((other, _)) = kits.iter().find(|(_, other)| other.id != kit.id) {
        return Err(Error::Usage(format!(
            "runs {} and {} measured against different Linux kits: a result file compares one \
             Linux, so measure every run with the same kit",
            first.id, other.id
        )));
    }
    kit.about.as_ref().ok_or_else(|| {
        Error::Usage(format!(
            "the Linux kit of run {} does not say what Linux it is ([about] in its kit.toml, \
             which `ob lab` writes for the pinned Ubuntu kernel)",
            first.id
        ))
    })
}

/// The file's `machine`: the public table, and the CPUs Linux's POSIX
/// benchmarks found in the kept runs, when they all said the same.
fn machine_block<'a>(public: &'a Public, kept: &[&Run]) -> MachineBlock<'a> {
    let cpus = kept
        .first()
        .and_then(|run| run.cpus)
        .filter(|&cpus| kept.iter().all(|run| run.cpus == Some(cpus)));
    MachineBlock {
        label: &public.label,
        class: public.class.as_str(),
        cpu: &public.cpu,
        cpus,
        memory: &public.memory,
    }
}

/// Every value in `machine`'s machine file that is not for the public to
/// see, with where it is: each string outside `[public]`, and the
/// machine's name.
fn private_values(machine: &Machine) -> Result<Vec<(String, String)>, Error> {
    let mut values = vec![("the machine's name".to_string(), machine.name.clone())];
    let Some(file) = &machine.file else { return Ok(values) };
    let text = fs::read_to_string(file)
        .map_err(|err| Error::Harness(format!("reading {}: {err}", file.display())))?;
    let table: toml::Table =
        toml::from_str(&text).map_err(|err| Error::Usage(format!("{}: {err}", file.display())))?;
    for (key, value) in &table {
        if key != "public" {
            strings_in(key, value, &mut values);
        }
    }
    Ok(values)
}

/// The strings in `value`, at `key`, each with its key.
fn strings_in(key: &str, value: &toml::Value, into: &mut Vec<(String, String)>) {
    match value {
        toml::Value::String(text) => into.push((key.to_string(), text.clone())),
        toml::Value::Array(items) => items.iter().for_each(|item| strings_in(key, item, into)),
        toml::Value::Table(table) => {
            for (inner, item) in table {
                strings_in(&format!("{key}.{inner}"), item, into);
            }
        }
        _ => {}
    }
}

/// Fails when `text` holds any of the `private` values of 4 characters or
/// more, in any case, naming where the value is from and not the value.
pub fn scrub(text: &str, private: &[(String, String)]) -> Result<(), Error> {
    let text = text.to_lowercase();
    let found: Vec<&str> = private
        .iter()
        .filter(|(_, value)| value.trim().len() >= 4)
        .filter(|(_, value)| text.contains(&value.trim().to_lowercase()))
        .map(|(key, _)| key.as_str())
        .collect();
    if found.is_empty() {
        return Ok(());
    }
    Err(Error::Usage(format!(
        "the result file would hold what the machine file says in {}, which dukovo.org must \
         not show: nothing was written",
        found.join(", ")
    )))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::testing::TempDir;

    const BUILD: &str = "1.0.0-alpha.2 3fa9c1d";
    const KIT: &str = "5e3b";

    /// A store of runs of [`TEST`] on `optiplex-1`, which the tests add to.
    struct Store {
        dir: TempDir,
        made: u32,
    }

    /// How one run in the store came out.
    struct Made {
        result: &'static str,
        /// Each system's clock as the benchmarks started and ended, in ns.
        dukovo_clock: (f64, f64),
        linux_clock: (f64, f64),
        /// The fork row on each system.
        fork: (f64, f64),
        build: &'static str,
        kit: Value,
    }

    impl Made {
        fn good(fork: (f64, f64)) -> Made {
            Made {
                result: "pass",
                dukovo_clock: (0.3125, 0.3126),
                linux_clock: (0.3124, 0.3125),
                fork,
                build: BUILD,
                kit: kit(KIT, true),
            }
        }
    }

    fn kit(id: &str, about: bool) -> Value {
        let about = about.then(|| {
            json!({
                "distribution": "Ubuntu 26.04 LTS",
                "kernel": "7.0.0-48-generic",
                "packages": [{ "name": "linux-image-unsigned-7.0.0-48-generic_7.0.0-48.48_amd64.deb", "sha256": "ab".repeat(32) }],
            })
        });
        json!({ "id": id, "about": about })
    }

    impl Store {
        fn new(label: &str) -> Store {
            Store { dir: TempDir::new(label), made: 0 }
        }

        /// Adds a run made as `made` says, a minute after the one before.
        fn add(&mut self, made: &Made) -> String {
            let (id, bundle) = self.begin(made);
            let dukovo = format!(
                "clock: Dukovo 3.20 GHz, Linux 3.20 GHz\nDukovo printed:\n\
                 BENCH name=cpu_cycle_cold ns=0.5 iterations=1\n\
                 BENCH name=cpu_cycle ns={} iterations=1\n\
                 BENCH name=posix_fork_wait ns={} iterations=2000\n\
                 BENCH name=posix_only_on_dukovo ns=7 iterations=1\n\
                 BENCH name=cpu_cycle_end ns={} iterations=1\n",
                made.dukovo_clock.0, made.fork.0, made.dukovo_clock.1
            );
            let results = json!({
                "schema": 1, "run": id,
                "results": [{
                    "test": TEST, "machine": "optiplex-1", "result": made.result,
                    "reason": (made.result != "pass").then_some("ssh to 10.77.0.2 refused"),
                    "milliseconds": 1, "boot": 2, "log": null, "screenshots": [],
                    "steps": [{ "step": "measure", "result": "pass", "milliseconds": 1, "note": dukovo }],
                }],
            });
            self.dir.write(&format!("{bundle}/results.json"), &results.to_string());
            let linux = format!(
                "linux-bench: CPU frequency: held at 3200 MHz\n\
                 BENCH name=cpu_cycle ns={} iterations=1\n\
                 BENCH name=posix_fork_wait ns={} iterations=2000\n\
                 posix-bench: open/close scaling on 4 CPUs\n\
                 BENCH name=cpu_cycle_end ns={} iterations=1\n\
                 BENCH name=cpu_cycle ns=9 iterations=1\n\
                 BENCH name=nginx_requests ns=40000 iterations=1\n",
                made.linux_clock.0, made.fork.1, made.linux_clock.1
            );
            self.dir.write(&format!("{bundle}/logs/optiplex-1/linux-boot-2.log"), &linux);
            id
        }

        /// Adds a run that has no results: its process died, or it is
        /// still going. Its test began on optiplex-1 when `began`.
        fn add_unended(&mut self, began: bool) -> String {
            let (id, bundle) = self.begin(&Made::good((1.0, 1.0)));
            let machine = if began { "optiplex-1" } else { "optiplex-2" };
            let event = json!({ "event": "test-started", "machine": machine, "test": TEST });
            self.dir.write(&format!("{bundle}/events.jsonl"), &format!("{event}\n"));
            id
        }

        /// Writes the run.json of a run of [`TEST`] with `made`'s build and
        /// kit, a minute after the one before, and gives its id and bundle.
        fn begin(&mut self, made: &Made) -> (String, String) {
            self.made += 1;
            let id = format!("20261208-10{:02}00-{:04x}", self.made, self.made);
            let bundle = format!("runs/2026-12-08/{id}");
            let run = json!({
                "schema": 1, "id": id, "harness": "dukovo-lab 0.1.0",
                "started": format!("2026-12-08T10:{:02}:00Z", self.made), "ended": null,
                "build": made.build, "image": "dukovo.img",
                "machines": [{ "name": "optiplex-1", "about": "the office desktop", "driver": "amt" }],
                "tests": [TEST], "summary": null, "linux_kit": made.kit,
            });
            self.dir.write(&format!("{bundle}/run.json"), &run.to_string());
            (id, bundle)
        }

        fn runs(&self) -> Vec<Run> {
            runs_of(self.dir.path(), "optiplex-1", BUILD).unwrap()
        }
    }

    /// The lab's own QEMU machine, under another name, with a public label
    /// and a machine file holding `private`.
    fn machine(dir: &TempDir, private: &str) -> Machine {
        let mut machine = crate::machines::load(Path::new("/nonexistent")).unwrap().remove(0);
        machine.name = "optiplex-1".into();
        machine.file = Some(dir.write(
            "machines/optiplex-1.toml",
            &format!(
                "about = \"Dell OptiPlex 7040 on the bench\"\ndriver = \"amt\"\n{private}\n\
                 [public]\nlabel = \"Office desktop\"\nclass = \"desktop\"\n\
                 cpu = \"Intel Core i5-6500\"\nmemory = \"16 GiB\"\n"
            ),
        ));
        machine.public = Some(
            toml::from_str(
                "label = \"Office desktop\"\nclass = \"desktop\"\ncpu = \"Intel Core i5-6500\"\n\
                 memory = \"16 GiB\"\n",
            )
            .unwrap(),
        );
        machine
    }

    #[test]
    fn a_row_printed_twice_keeps_its_first_time() {
        let rows = first_rows(
            "BENCH name=cpu_cycle ns=0.31 iterations=1\n[ 9.1] BENCH name=cpu_cycle ns=0.62 iterations=1\n\
             BENCH name=broken ns=nan iterations=1\n",
        );
        assert_eq!(rows.get("cpu_cycle"), Some(&0.31));
        assert!(!rows.contains_key("broken"));
    }

    #[test]
    fn every_run_with_the_build_is_read_in_order_and_others_are_not() {
        let mut store = Store::new("perf-runs-of");
        let first = store.add(&Made::good((100.0, 110.0)));
        store.add(&Made { build: "1.0.0-alpha.1 0000000", ..Made::good((1.0, 1.0)) });
        let third = store.add(&Made::good((101.0, 111.0)));
        // A run still going has no results.json yet.
        std::fs::create_dir_all(store.dir.path().join("runs/2026-12-08/20261208-109900-ffff"))
            .unwrap();
        let runs = store.runs();
        assert_eq!(runs.iter().map(|run| run.id.as_str()).collect::<Vec<_>>(), [first, third]);
        assert_eq!(runs[0].dukovo.get("posix_fork_wait"), Some(&100.0));
        assert_eq!(runs[0].linux.get("posix_fork_wait"), Some(&110.0));
        // The server benchmarks print the clock again; the first counts.
        assert_eq!(runs[0].linux.get("cpu_cycle"), Some(&0.3124));
        assert_eq!(runs[0].cpus, Some(4));
    }

    #[test]
    fn a_run_is_kept_only_when_it_finished_with_both_clocks_alike() {
        let mut store = Store::new("perf-kept");
        store.add(&Made::good((1.0, 1.0)));
        let mut run = store.runs().remove(0);
        assert_eq!(why_not_kept(&run), None);
        run.linux.insert("cpu_cycle".into(), 0.40);
        run.dukovo.insert("cpu_cycle".into(), 0.58);
        let why = why_not_kept(&run).unwrap();
        assert!(why.contains("differed as the benchmarks started"), "{why}");
        assert!(why.contains("0.580 ns on Dukovo and 0.400 ns on Linux, 31.0% apart"), "{why}");
        run.dukovo.insert("cpu_cycle".into(), 0.40);
        run.linux.insert("cpu_cycle_end".into(), 0.45);
        assert!(why_not_kept(&run).unwrap().contains("differed as they ended"));
        run.linux.remove("cpu_cycle_end");
        assert!(why_not_kept(&run).unwrap().contains("no time for a CPU cycle as they ended"));
        run.unfinished = Some("the test failed on this run".into());
        assert_eq!(why_not_kept(&run).as_deref(), Some("the test failed on this run"));
    }

    #[test]
    fn a_failed_run_says_how_it_came_out_and_not_the_labs_reason() {
        let mut store = Store::new("perf-failed");
        store.add(&Made { result: "fail", ..Made::good((1.0, 1.0)) });
        store.add(&Made { result: "error", ..Made::good((1.0, 1.0)) });
        let runs = store.runs();
        let reasons: Vec<String> = runs.iter().filter_map(why_not_kept).collect();
        assert_eq!(
            reasons,
            [
                "the test failed on this run, so it measured nothing to compare",
                "the lab broke during this run, so it measured nothing to compare",
            ]
        );
        assert!(runs.iter().all(|run| run.dukovo.is_empty()));
    }

    #[test]
    fn a_run_that_died_in_the_test_is_named_and_one_still_going_is_not() {
        let mut store = Store::new("perf-died");
        let first = store.add(&Made::good((100.0, 110.0)));
        let died = store.add_unended(true);
        // Another machine of a pool took the test in this run.
        store.add_unended(false);
        let going = store.add_unended(true);
        let running = store::Running::start(store.dir.path(), &going, &["optiplex-1"]).unwrap();
        let runs = store.runs();
        running.end();
        assert_eq!(runs.iter().map(|run| run.id.as_str()).collect::<Vec<_>>(), [first, died]);
        assert_eq!(why_not_kept(&runs[1]).as_deref(), Some(DIED));
        assert!(runs[1].dukovo.is_empty() && runs[1].linux.is_empty());
    }

    #[test]
    fn the_file_holds_every_run_and_the_rows_both_systems_measured() {
        let dir = TempDir::new("perf-file");
        let mut store = Store::new("perf-file-store");
        let mut ids = vec![store.add(&Made { result: "fail", ..Made::good((1.0, 1.0)) })];
        for fork in [(100.0, 110.0), (102.0, 112.0)] {
            ids.push(store.add(&Made::good(fork)));
        }
        ids.push(store.add(&Made { linux_clock: (0.40, 0.40), ..Made::good((50.0, 200.0)) }));
        for fork in [(101.0, 111.0), (99.0, 109.0)] {
            ids.push(store.add(&Made::good(fork)));
        }
        let machine = machine(&dir, "");
        let runs = store.runs();
        let short = export(&machine, &runs, LEAST_RUNS).unwrap_err();
        assert!(
            matches!(&short, Error::Usage(why) if why.contains("only 4 of the 6 runs")
                && why.contains(&format!("run {}: the clocks differed", ids[3]))),
            "{short:?}"
        );
        ids.push(store.add(&Made::good((100.0, 110.0))));
        let text = export(&machine, &store.runs(), LEAST_RUNS).unwrap();
        let file: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(file["format"], "dukovo-performance/1");
        assert_eq!(file["measured"], "2026-12-08");
        assert_eq!(
            file["machine"],
            json!({ "label": "Office desktop", "class": "desktop", "cpu": "Intel Core i5-6500", "cpus": 4, "memory": "16 GiB" })
        );
        assert_eq!(file["dukovo"], json!({ "version": "1.0.0-alpha.2", "commit": "3fa9c1d" }));
        assert_eq!(file["linux"]["kernel"], "7.0.0-48-generic");
        assert_eq!(file["method"], json!({ "runs": 5, "clock": "base", "clock_tolerance": 0.02 }));
        assert_eq!(file["source"]["run_ids"], json!(ids));
        assert_eq!(file["discarded"][0]["run"], 1);
        assert_eq!(file["discarded"][1]["run"], 4);
        assert_eq!(file["clock"]["linux_ns"], json!(vec![0.3124; 5]));
        assert_eq!(
            file["rows"],
            json!([{
                "name": "posix_fork_wait",
                "dukovo_ns": [100.0, 102.0, 101.0, 99.0, 100.0],
                "linux_ns": [110.0, 112.0, 111.0, 109.0, 110.0],
            }])
        );
        assert!(!text.contains("10.77.0.2"), "the lab's reason is not in the file");
    }

    #[test]
    fn the_export_refuses_a_machine_or_kit_that_cannot_be_named() {
        let dir = TempDir::new("perf-refuse");
        let five = |kit: Value| {
            let mut store = Store::new("perf-refuse-store");
            for _ in 0..4 {
                store.add(&Made::good((1.0, 1.0)));
            }
            store.add(&Made { kit, ..Made::good((1.0, 1.0)) });
            store.runs()
        };
        let mut machine = machine(&dir, "");
        let refused = |machine: &Machine, runs: &[Run], says: &str| {
            let err = export(machine, runs, LEAST_RUNS).unwrap_err();
            assert!(matches!(&err, Error::Usage(why) if why.contains(says)), "{err:?}");
        };
        refused(&machine, &five(kit("9999", true)), "different Linux kits");
        refused(&machine, &five(Value::Null), "names no Linux kit");
        let unnamed: Vec<Run> = five(kit(KIT, true))
            .into_iter()
            .map(|run| Run { kit: Some(serde_json::from_value(kit(KIT, false)).unwrap()), ..run })
            .collect();
        refused(&machine, &unnamed, "does not say what Linux it is");
        refused(&machine, &[], "no run of performance/public");
        machine.public = None;
        refused(&machine, &five(kit(KIT, true)), "no [public] table");
    }

    #[test]
    fn a_value_of_the_machine_file_found_in_the_file_stops_the_export() {
        let dir = TempDir::new("perf-scrub");
        let machine = machine(&dir, "[amt]\naddress = \"10.77.0.10\"\ndisk = \"FI66N028\"\n");
        let private = private_values(&machine).unwrap();
        assert!(private.iter().any(|(key, value)| key == "amt.disk" && value == "FI66N028"));
        assert!(private.iter().all(|(key, _)| !key.starts_with("public")));
        assert!(scrub("{\"label\": \"Office desktop\"}", &private).is_ok());
        let err = scrub("{\"cpu\": \"fi66n028\", \"x\": \"Optiplex-1\"}", &private).unwrap_err();
        let Error::Usage(why) = err else { panic!("{err:?}") };
        assert!(why.contains("the machine's name, amt.disk"), "{why}");
        assert!(!why.to_lowercase().contains("fi66n028"), "the value itself is not shown: {why}");
        // Short values ("amt") are words of the file's own vocabulary.
        assert!(scrub("{\"driver\": \"amt\"}", &private).is_ok());
    }
}
