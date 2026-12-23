// SPDX-FileCopyrightText: 2026 The Dukovo contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! `dukovo-lab`, the Dukovo Lab harness: runs Dukovo's lab tests on QEMU
//! and on real machines, and writes what happened as a results bundle.
//!
//! The commands are thin: [`suite`] reads test files, [`machines`] reads
//! machine files, [`run`] runs tests on machines through their
//! [`driver`]s, [`bundle`] writes what came out, [`status`] reads it back
//! and [`ui`] serves the runner page. Every command can answer in JSON
//! (`--json`), never prompts, and exits with a documented status (see
//! [`HELP`]), so scripts and agents drive it as a person does; the runner
//! page itself works by running these commands. docs/ holds the manual.

mod amt;
mod bench;
mod browser;
mod bundle;
mod capture;
mod ch9329;
mod clock;
mod des;
mod driver;
mod findings;
mod fleet;
mod grid;
mod hash;
mod health;
mod http;
mod ipmi_sol;
mod link;
mod load;
mod machines;
mod netboot;
mod netlog;
mod notify;
mod output;
mod peer;
mod perf;
mod png;
mod qmp;
mod redfish;
mod redirection;
mod redteam;
mod resume;
mod run;
mod schedule;
mod screen;
mod send;
mod serial;
mod shelly;
mod sol;
mod ssh;
mod status;
mod stop;
mod store;
mod suite;
mod twins;
mod ui;
mod units;
mod vnc;
mod wsman;
mod zone;

#[cfg(test)]
mod testing;

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use machines::{Control, Machine, Who};
use status::State;
use suite::{Fit, Preset, Step, Test};

const HELP: &str = "\
dukovo-lab: run Dukovo's lab tests on QEMU and real machines

Usage: dukovo-lab [options] <command> [arguments]

Commands:
  list [<test or category>...]
                   The tests by category, and how each fits each machine
  show <test>      What a test checks, its steps, its time limit, its file
  machines         The machines and who does each of their controls
  grid             The latest result of each test on each machine and pool,
                   with its class and its last 14 results
  fleet            Each machine: its health check, whether it is benched
                   or busy, and the steps waiting for a person
  machines check [<machine>...]
                   Checks what runs on real machines need: AMT, the
                   serial port, the lab network, net boot and the key; and
                   the programs the tests run on this PC
  run <test or category>... | --all | --preset <name> | --resume <run>
                   Runs tests on one or more machines at once, and writes
                   a results bundle; --resume runs what a stopped run
                   did not finish
  status [<run>]   How a run is going, or how it went (default: the run
                   going now, else the last)
  stop [<run>]     Stops a run part way; what it did not finish is skipped
  done [<run>] --machine <name>
                   Says a person did the step a run waits for on a machine
  results [<run>]  A run's results: each test on each machine, and why
  runs             The runs so far, newest first
  findings [<finding>]
                   What failed, each failure with the runs it came back
                   in (default: those still open); or one finding
  send <finding>... | --all | --run <run>
                   Sends findings, and the latest runs they failed
                   in, to the lab-results repository, where they are
                   worked on
  schedule         The schedules: when each runs next and how it went last
  schedule save <name> <test or category>... | --all | --preset <name>
                   (--at <HH:MM> [--days <mon,...>] | --each-build)
                   Makes a schedule, or changes it: tests that run by
                   themselves at a time (in Mountain Time) or on each new
                   build on main, on the lab's own Dukovo checkout
  schedule remove | pause | resume | start <name>
                   Removes, pauses or resumes a schedule, or starts it now
  schedule install Puts in place the systemd timer that starts schedules
  schedule tick    What the timer runs each minute: starts those due
  ui               Serves the runner page on this PC, for a browser here;
                   --share <address> also serves it read only on a phone
  notify --test    Sends a test notice to the ntfy topic in notify.toml
  key              Makes the lab key, once, and prints its public key's path
  perf export --machine <name> --build <text> --out <file>
                   Writes the machine's result file for dukovo.org's
                   performance page from every run of performance/public
                   with that build
  help             This text

Options:
  --tests <dir>    The test folder (default: lab/tests)
  --config <dir>   The configuration folder: machines/ and the lab key
                   (default: ~/.config/dukovo-lab)
  --store <dir>    Where results bundles go (default: ~/.local/share/dukovo-lab)
  --json           Answer in JSON; `run` prints one JSON object per line
  --version        Print the version

Options for run:
  --image <file>   The image under test (from `ob image --lab`)
  --linux <dir>    The Linux kit performance tests hold Dukovo to (`ob lab`
                   builds it in out/lab-linux)
  --kit <name=dir> A further Linux kit, for the performance tests whose kit
                   key names it; may be given more than once
  --redteam <dir>  The red-team kit, the Linux that tests with attacker =
                   \"linux\" attack from (`ob lab redteam-kit` builds it)
  --fonts <dir>    The console's PSF fonts, for steps that read the screen
                   (`ob lab` gives Dukovo's)
  --browsers <dir> The browser kit, for steps that drive a browser (`ob lab`
                   builds it in out/lab-browsers)
  --stick <file>   The install stick's image, for tests that boot it (`ob
                   lab` builds it with `ob image`)
  --dvd <file>     The install DVD's ISO, for tests that boot it (`ob lab`
                   builds it with `ob image --iso`)
  --ob <file>      Dukovo's ob, whose `ob disc-drive` holds a music CD in a
                   QEMU machine's emulated USB CD drive (`ob lab` gives its
                   own)
  --machine <a,b>  The machines to run on (default: qemu). Each runs every
                   test; pool:<name> is a pool of machines that share the
                   tests out among them, such as qemu,pool:optiplex
  --build <text>   The build's name for the bundle, such as \"0.13.0 fd2a9e8\"
  --all            Every test
  --preset <name>  The tests of a preset in presets.toml
  --resume <run>   Run the tests that run did not finish, on its machines,
                   with its options; needs its image and build
  --with-person    Also run Needs you tests, asking a person to do their steps
  --canary         Run on a canary machine, with updates/canary-start as the
                   only test; for `ob lab canary`, which installs a canary
  --no-rerun       Do not run a test that failed once more before the run
                   ends (on another machine of its pool, else afresh on the
                   same one); a rerun that passes marks the failure flaky
  --detach         Start the run in the background, print its id and return
  --notify         Send the notice of notify.toml when the run ends

Options for other commands:
  --wait           status: wait until the run ends
  --failed         results: only what failed or broke
  --limit <n>      runs: how many (default 20)
  --port <n>       ui: the port on 127.0.0.1 (default 7420)
  --no-open        ui: do not open a browser
  --share <addr>   ui: also listen read only on this address, the lab PC's
                   Tailscale one, for the phone view (the page prints a
                   second key for it, kept in the configuration folder)
  --new-share-key  ui: make a new share key, for when its link has leaked
  --test           notify: send a test notice
  --run <run>      findings: those of a run; send: a run and its findings
  --all            findings: every finding, closed ones too;
                   send: every finding not sent yet, and its runs
  --not-a-bug      findings <finding>: says it is not a bug; it stays so
                   and is not offered to send again
  --note <text>    with --not-a-bug: why
  --reopen         findings <finding>: takes back --not-a-bug
  --class <class>  findings <finding>: gives it a class (lab, dukovo, flaky,
                   known or test) in every run it fails in; auto goes back
                   to the class the lab works out
  --results <dir>  send: the lab-results clone (default: lab-results in
                   the store)
  --out <file>     perf export: where the result file goes
  --runs <n>       perf export: the fewest runs to keep (default 5)

Options for schedule save (and --machine, --preset, --all as for run):
  --at <HH:MM>     The time it runs, 24-hour, in the lab's zone
  --days <a,b>     The days it runs on, such as sun or mon,wed,fri
                   (default: every day)
  --each-build     Runs on each new commit on Dukovo's main instead
  --send           Sends its findings to lab-results when it ends (default)
  --hold           Holds its findings for a person to send from the page
  --title <text>   What to call it, such as \"Full run\"

Exit status:
  0  every test that ran passed (tests may be skipped)
  1  a test failed
  2  a bad argument, test file or machine file
  3  the harness or a machine broke, so some results say nothing about Dukovo
  4  a machine the run needs is busy with another run; nothing ran
status and results exit as the run did (0, 1 or 3; 3 for a run that died),
or 0 while it is going. schedule start exits 4 when that schedule is
already going.
";

/// Why a command did not finish.
#[derive(Debug)]
pub enum Error {
    /// A bad argument or file: exit status 2.
    Usage(String),
    /// The harness or a machine broke: exit status 3.
    Harness(String),
    /// A machine the run needs is busy with another run: exit status 4.
    Busy(String),
}

/// The command line, read.
#[derive(Default)]
struct Arguments {
    command: Option<String>,
    names: Vec<String>,
    tests: Option<PathBuf>,
    config: Option<PathBuf>,
    store: Option<PathBuf>,
    image: Option<PathBuf>,
    /// The Linux kit performance tests hold Dukovo to.
    linux: Option<PathBuf>,
    /// Further Linux kits, by name.
    kits: BTreeMap<String, PathBuf>,
    /// The red-team kit, the attacker's Linux.
    redteam: Option<PathBuf>,
    /// The console's fonts, for reading the screen.
    fonts: Option<PathBuf>,
    /// The browser kit, for steps that drive a browser.
    browsers: Option<PathBuf>,
    /// The install stick's image.
    stick: Option<PathBuf>,
    /// The install DVD's ISO.
    dvd: Option<PathBuf>,
    /// Dukovo's ob, for music CDs in QEMU.
    ob: Option<PathBuf>,
    machine: Option<String>,
    build: Option<String>,
    preset: Option<String>,
    /// The id a detached run's parent chose for it.
    run_id: Option<String>,
    port: Option<u16>,
    /// ui: the address to serve the read-only page on, besides 127.0.0.1.
    share: Option<String>,
    /// ui: replace the kept share key.
    new_share_key: bool,
    limit: Option<usize>,
    all: bool,
    json: bool,
    detach: bool,
    wait: bool,
    with_person: bool,
    /// run: run on a canary machine.
    canary: bool,
    /// run: do not run a failed test once more.
    no_rerun: bool,
    failed: bool,
    no_open: bool,
    /// run: send a notice when it ends.
    notify: bool,
    /// notify: send a test notice.
    test_notice: bool,
    /// findings and send: a run.
    run: Option<String>,
    /// send: the lab-results clone.
    results: Option<PathBuf>,
    /// perf export: where the result file goes.
    out: Option<PathBuf>,
    /// perf export: the fewest runs to keep.
    runs: Option<usize>,
    note: Option<String>,
    not_a_bug: bool,
    reopen: bool,
    /// findings <finding>: the class a person gives it.
    class: Option<String>,
    /// schedule save: when, which days, or each build; send or hold.
    at: Option<String>,
    days: Option<String>,
    each_build: bool,
    send: bool,
    hold: bool,
    title: Option<String>,
    /// run: the schedule that started it.
    schedule: Option<String>,
    /// run: the run whose unfinished tests this run runs.
    resume: Option<String>,
}

fn main() -> ExitCode {
    let arguments = match parse(std::env::args().skip(1)) {
        Ok(arguments) => arguments,
        Err(err) => return fail(&err, false),
    };
    let json = arguments.json;
    match dispatch(&arguments) {
        Ok(status) => ExitCode::from(status),
        Err(err) => fail(&err, json),
    }
}

/// Prints `err` and gives its exit status.
fn fail(err: &Error, json: bool) -> ExitCode {
    let (message, status) = match err {
        Error::Usage(message) => (message, 2),
        Error::Harness(message) => (message, 3),
        Error::Busy(message) => (message, 4),
    };
    if json {
        println!("{}", json!({ "error": message, "status": status }));
    } else {
        eprintln!("dukovo-lab: {message}");
    }
    ExitCode::from(status)
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Arguments, Error> {
    let mut arguments = Arguments::default();
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .ok_or_else(|| Error::Usage(format!("{name} needs a value; see `dukovo-lab help`")))
        };
        match arg.as_str() {
            "--tests" => arguments.tests = Some(value("--tests")?.into()),
            "--config" => arguments.config = Some(value("--config")?.into()),
            "--store" => arguments.store = Some(value("--store")?.into()),
            "--image" => arguments.image = Some(value("--image")?.into()),
            "--linux" => arguments.linux = Some(value("--linux")?.into()),
            "--kit" => {
                let (name, dir) = named_kit(&value("--kit")?)?;
                if arguments.kits.insert(name.clone(), dir).is_some() {
                    return Err(Error::Usage(format!("--kit names \"{name}\" twice")));
                }
            }
            "--redteam" => arguments.redteam = Some(value("--redteam")?.into()),
            "--fonts" => arguments.fonts = Some(value("--fonts")?.into()),
            "--browsers" => arguments.browsers = Some(value("--browsers")?.into()),
            "--stick" => arguments.stick = Some(value("--stick")?.into()),
            "--dvd" => arguments.dvd = Some(value("--dvd")?.into()),
            "--ob" => arguments.ob = Some(value("--ob")?.into()),
            "--machine" => arguments.machine = Some(value("--machine")?),
            "--build" => arguments.build = Some(value("--build")?),
            "--preset" => arguments.preset = Some(value("--preset")?),
            "--run-id" => arguments.run_id = Some(value("--run-id")?),
            "--port" => arguments.port = Some(number(&value("--port")?, "--port")?),
            "--share" => arguments.share = Some(value("--share")?),
            "--limit" => arguments.limit = Some(number(&value("--limit")?, "--limit")?),
            "--run" => arguments.run = Some(value("--run")?),
            "--results" => arguments.results = Some(value("--results")?.into()),
            "--out" => arguments.out = Some(value("--out")?.into()),
            "--runs" => arguments.runs = Some(number(&value("--runs")?, "--runs")?),
            "--note" => arguments.note = Some(value("--note")?),
            "--class" => arguments.class = Some(value("--class")?),
            "--at" => arguments.at = Some(value("--at")?),
            "--days" => arguments.days = Some(value("--days")?),
            "--title" => arguments.title = Some(value("--title")?),
            "--schedule" => arguments.schedule = Some(value("--schedule")?),
            "--resume" => arguments.resume = Some(value("--resume")?),
            "--each-build" => arguments.each_build = true,
            "--send" => arguments.send = true,
            "--hold" => arguments.hold = true,
            "--not-a-bug" => arguments.not_a_bug = true,
            "--reopen" => arguments.reopen = true,
            "--all" => arguments.all = true,
            "--json" => arguments.json = true,
            "--detach" => arguments.detach = true,
            "--wait" => arguments.wait = true,
            "--with-person" => arguments.with_person = true,
            "--canary" => arguments.canary = true,
            "--no-rerun" => arguments.no_rerun = true,
            "--failed" => arguments.failed = true,
            "--no-open" => arguments.no_open = true,
            "--notify" => arguments.notify = true,
            "--new-share-key" => arguments.new_share_key = true,
            "--test" => arguments.test_notice = true,
            "--help" | "-h" => arguments.command = Some("help".into()),
            "--version" | "-V" => arguments.command = Some("version".into()),
            flag if flag.starts_with('-') => {
                return Err(Error::Usage(format!("unknown option {flag}; see `dukovo-lab help`")));
            }
            _ if arguments.command.is_none() => arguments.command = Some(arg),
            _ => arguments.names.push(arg),
        }
    }
    Ok(arguments)
}

/// An option's value read as a number.
fn number<T: std::str::FromStr>(text: &str, name: &str) -> Result<T, Error> {
    text.parse().map_err(|_| Error::Usage(format!("{name} takes a number, not \"{text}\"")))
}

/// Runs the command; gives the exit status.
fn dispatch(arguments: &Arguments) -> Result<u8, Error> {
    match arguments.command.as_deref() {
        None | Some("help") => {
            print!("{HELP}");
            Ok(0)
        }
        Some("version") => {
            println!("dukovo-lab {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        Some("list") => list(arguments),
        Some("show") => show(arguments),
        Some("machines") => list_machines(arguments),
        Some("grid") => show_grid(arguments),
        Some("fleet") => show_fleet(arguments),
        Some("run") => run_tests(arguments),
        Some("status") => show_status(arguments),
        Some("stop") => stop_run(arguments),
        Some("done") => say_done(arguments),
        Some("results") => show_results(arguments),
        Some("runs") => list_runs(arguments),
        Some("findings") => show_findings(arguments),
        Some("send") => send_findings(arguments),
        Some("schedule") => schedule::command(arguments),
        Some("ui") => ui::serve(arguments),
        Some("notify") => notify::command(arguments),
        Some("key") => make_key(arguments),
        Some("perf") => perf_command(arguments),
        Some(other) => Err(Error::Usage(format!("no command \"{other}\"; see `dukovo-lab help`"))),
    }
}

/// A folder under the home folder, for the defaults.
fn home(relative: &str) -> Result<PathBuf, Error> {
    std::env::var_os("HOME").map(|home| Path::new(&home).join(relative)).ok_or_else(|| {
        Error::Usage("HOME is not set; give the folders with --config and --store".into())
    })
}

impl Arguments {
    fn tests_dir(&self) -> PathBuf {
        self.tests.clone().unwrap_or_else(|| "lab/tests".into())
    }

    fn config_dir(&self) -> Result<PathBuf, Error> {
        self.config.clone().map_or_else(|| home(".config/dukovo-lab"), Ok)
    }

    fn store_dir(&self) -> Result<PathBuf, Error> {
        self.store.clone().map_or_else(|| home(".local/share/dukovo-lab"), Ok)
    }

    fn load_tests(&self) -> Result<Vec<Test>, Error> {
        suite::load(&self.tests_dir())
    }

    fn load_machines(&self) -> Result<Vec<Machine>, Error> {
        machines::load(&self.config_dir()?.join("machines"))
    }

    fn load_presets(&self, tests: &[Test]) -> Result<Vec<Preset>, Error> {
        suite::load_presets(&self.tests_dir(), tests)
    }

    /// The one run a command names, if it names one.
    fn run_name(&self) -> Result<Option<&str>, Error> {
        match self.names.as_slice() {
            [] => Ok(None),
            [id] => Ok(Some(id)),
            _ => Err(Error::Usage("name one run".into())),
        }
    }
}

/// How a test fits each machine, as JSON.
fn fits_json(test: &Test, machines: &[&Machine]) -> Value {
    let fits: Vec<Value> = machines
        .iter()
        .map(|machine| {
            let (fit, controls) = match test.fit(machine) {
                Fit::Runs => ("runs", Vec::new()),
                Fit::NeedsPerson(controls) => ("needs-person", controls),
                Fit::Lacks(controls) => ("lacks", controls),
            };
            json!({ "machine": machine.name, "fit": fit, "controls": controls })
        })
        .collect();
    Value::Array(fits)
}

fn test_json(test: &Test, machines: &[&Machine]) -> Value {
    let steps: Vec<Value> = test
        .steps
        .iter()
        .map(|step| json!({ "step": step.describe(), "control": step.control() }))
        .collect();
    json!({
        "id": test.id,
        "category": test.category,
        "about": test.about,
        "time": units::format_duration(test.time),
        "fresh": test.fresh,
        "own_boot": test.own_boot,
        "small_root": test.small_root,
        "only_by_name": test.only_by_name,
        "boot": match test.boot {
            suite::Boot::Image => "image",
            suite::Boot::Stick { .. } => "stick",
            suite::Boot::Dvd { .. } => "dvd",
        },
        "file": test.file,
        "controls": test.controls(),
        "machines": fits_json(test, machines),
        "steps": steps,
    })
}

/// `show --json`: the test as `list` has it, and what the runner page's
/// Tests view adds: the programs it needs on the lab PC, how it fits each
/// pool, how long it took last time on each machine, and its newest
/// results.
fn test_detail_json(arguments: &Arguments, test: &Test, machines: &[&Machine]) -> Value {
    let mut value = test_json(test, machines);
    value["host_needs"] = json!(test.host_needs);
    let pools: Vec<Value> = machines
        .iter()
        .filter_map(|machine| machine.pool.as_deref())
        .fold(Vec::new(), |mut pools, pool| {
            if !pools.contains(&pool) {
                pools.push(pool);
            }
            pools
        })
        .into_iter()
        .filter_map(|pool| {
            // A pool's machines have the same controls, so one stands for all.
            let first = machines
                .iter()
                .find(|machine| machine.pool.as_deref() == Some(pool) && !machine.spare)?;
            let mut fit = fits_json(test, &[first]);
            fit[0]["machine"] = json!(format!("{}{pool}", machines::POOL_PREFIX));
            Some(fit[0].clone())
        })
        .collect();
    value["pools"] = Value::Array(pools);
    let Ok(store) = arguments.store_dir() else { return value };
    let typical = status::typical_durations(&store, None);
    let last: serde_json::Map<String, Value> = machines
        .iter()
        .filter_map(|machine| {
            let ms = typical.get(&(machine.name.clone(), test.id.clone()))?;
            Some((machine.name.clone(), json!(ms)))
        })
        .collect();
    value["last_milliseconds"] = Value::Object(last);
    value["history"] = json!(grid::history(&store, &test.id, 30));
    value
}

/// `grid`: the latest result of each test on each machine and pool.
fn show_grid(arguments: &Arguments) -> Result<u8, Error> {
    let tests = arguments.load_tests()?;
    let machines = arguments.load_machines()?;
    let grid = grid::grid(&arguments.store_dir()?, &tests, &machines);
    if arguments.json {
        println!("{}", serde_json::to_string(&grid).expect("the grid always serializes"));
        return Ok(0);
    }
    for row in grid.rows.iter().filter(|row| row.failing) {
        for (column, cell) in row.cells.iter().filter(|(_, cell)| cell.streak > 0) {
            let class = cell.class.map_or("", findings::Class::word);
            println!(
                "{:<32} {:<14} {:<7} {:<8} {}",
                row.test,
                column,
                cell.state,
                class,
                cell.reason.as_deref().unwrap_or_default()
            );
        }
    }
    println!(
        "{} tests on {} columns, from {} runs",
        grid.rows.len(),
        grid.columns.len(),
        grid.runs
    );
    Ok(0)
}

/// `fleet`: each machine's health and what it is doing.
fn show_fleet(arguments: &Arguments) -> Result<u8, Error> {
    let machines = arguments.load_machines()?;
    let fleet = fleet::fleet(&arguments.store_dir()?, &machines);
    if arguments.json {
        println!("{}", serde_json::to_string(&fleet).expect("the fleet always serializes"));
        return Ok(0);
    }
    for machine in &fleet.machines {
        let state = match (&machine.benched, &machine.doing) {
            (Some(benched), _) => format!("benched: {}", benched.reason),
            (None, Some(doing)) => format!("busy with run {}", doing.run),
            (None, None) => "idle".into(),
        };
        println!("{}: {state}", machine.name);
        if let Some(health) = &machine.health {
            println!("  {}", health.line);
        }
    }
    for wait in &fleet.waiting {
        println!(
            "NEEDS YOU on {}: {} ({}); once done, run `{}`",
            wait.step.machine, wait.step.step, wait.step.test, wait.step.done
        );
    }
    Ok(0)
}

/// `list`: the tests by category.
fn list(arguments: &Arguments) -> Result<u8, Error> {
    let tests = arguments.load_tests()?;
    let all_machines = arguments.load_machines()?;
    let machines: Vec<&Machine> = match &arguments.machine {
        Some(names) => machines::select(&all_machines, names)?,
        None => machines::test_machines(&all_machines),
    };
    let picked = if arguments.names.is_empty() {
        tests.iter().collect()
    } else {
        suite::select(&tests, &arguments.names)?
    };
    let presets = arguments.load_presets(&tests)?;
    let categories = suite::load_categories(&arguments.tests_dir())?;
    if arguments.json {
        // How long each test took last time, by machine, for time estimates.
        let typical = arguments
            .store_dir()
            .map(|store| status::typical_durations(&store, None))
            .unwrap_or_default();
        let tests: Vec<Value> = picked
            .iter()
            .map(|test| {
                let mut value = test_json(test, &machines);
                let last: serde_json::Map<String, Value> = machines
                    .iter()
                    .filter_map(|machine| {
                        let key = (machine.name.clone(), test.id.clone());
                        typical.get(&key).map(|&ms| (machine.name.clone(), json!(ms)))
                    })
                    .collect();
                value["last_milliseconds"] = Value::Object(last);
                value
            })
            .collect();
        println!("{}", json!({ "tests": tests, "categories": categories, "presets": presets }));
        return Ok(0);
    }
    for category in &categories {
        let in_category: Vec<&&Test> =
            picked.iter().filter(|test| test.category == category.id).collect();
        if in_category.is_empty() {
            continue;
        }
        println!("{}", category.title);
        for test in in_category {
            let by_name = if test.only_by_name { " (only by name)" } else { "" };
            println!(
                "  {:<32} {:>4}  {}{by_name}",
                test.id,
                units::format_duration(test.time),
                test.about
            );
            for machine in &machines {
                if let Some(reason) = test.fit(machine).skip_reason() {
                    println!("  {:<32}       on {}: {reason}", "", machine.name);
                }
            }
        }
    }
    if !presets.is_empty() {
        println!("Presets (run --preset <name>)");
        for preset in &presets {
            println!("  {:<32} {} test(s)  {}", preset.name, preset.tests.len(), preset.title);
        }
    }
    Ok(0)
}

/// `show`: one test in full.
fn show(arguments: &Arguments) -> Result<u8, Error> {
    let [name] = arguments.names.as_slice() else {
        return Err(Error::Usage(
            "show takes one test, such as `dukovo-lab show boot/reaches-ready`".into(),
        ));
    };
    let tests = arguments.load_tests()?;
    let test = tests.iter().find(|test| test.id == *name).ok_or_else(|| {
        Error::Usage(format!("no test named \"{name}\"; `dukovo-lab list` lists them"))
    })?;
    let all_machines = arguments.load_machines()?;
    let machines = machines::test_machines(&all_machines);
    if arguments.json {
        println!("{}", test_detail_json(arguments, test, &machines));
        return Ok(0);
    }
    println!("{}: {}", test.id, test.about);
    println!("File: {}", test.file.display());
    // An attack test's boot has the private network, a card test's the
    // card reader (USB or SD), a disc test's the optical drive, a floppy
    // test's the floppy drive and a CompactFlash test's the card, that no
    // other test may find: never shared.
    let controls = test.controls();
    let alone = [
        machines::Control::Attack,
        machines::Control::Card,
        machines::Control::Sd,
        machines::Control::Disc,
        machines::Control::Burner,
        machines::Control::Floppy,
        machines::Control::Cf,
    ]
    .iter()
    .any(|control| controls.contains(control));
    let boot = if test.fresh || test.small_root || test.own_boot || alone {
        "a boot of its own"
    } else {
        "shares a boot with the test before when it can"
    };
    println!("Time limit: {}, boot included; {boot}", units::format_duration(test.time));
    let controls: Vec<&str> = test.controls().iter().map(|control| control.name()).collect();
    println!("Controls: {}", controls.join(", "));
    println!("Steps:");
    for (index, step) in test.steps.iter().enumerate() {
        println!("  {}. {}", index + 1, step.describe());
    }
    println!("Machines:");
    for machine in machines {
        let fit = test.fit(machine).skip_reason().unwrap_or_else(|| "runs".into());
        println!("  {}: {fit}", machine.name);
    }
    Ok(0)
}

/// `machines`: each machine and its controls.
fn list_machines(arguments: &Arguments) -> Result<u8, Error> {
    match arguments.names.split_first() {
        Some((first, names)) if first == "check" => return check_machines(arguments, names),
        Some((other, _)) => {
            return Err(Error::Usage(format!(
                "no machines command \"{other}\"; see `dukovo-lab help`"
            )));
        }
        None => {}
    }
    let machines = arguments.load_machines()?;
    if arguments.json {
        println!("{}", json!({ "machines": machines }));
        return Ok(0);
    }
    for machine in &machines {
        let file =
            machine.file.as_ref().map_or("built in".into(), |file| file.display().to_string());
        println!("{}: {} ({file})", machine.name, machine.about);
        if machine.role == machines::Role::Canary {
            println!("  role: canary, which only `ob lab canary` runs on");
        }
        if machine.secure_boot {
            println!("  secure boot: yes (docs/machine-files.md says what that means here)");
        }
        if let Some(public) = &machine.public {
            println!("  public: {}", public.line());
        }
        if let Some(pool) = &machine.pool {
            let spare = if machine.spare { ", a spare a run on the pool leaves out" } else { "" };
            println!("  pool: {pool}{spare}");
        }
        for who in [machines::Who::Driver, machines::Who::Person, machines::Who::None] {
            let controls: Vec<&str> = machine
                .controls
                .iter()
                .filter(|(_, w)| **w == who)
                .map(|(c, _)| c.name())
                .collect();
            if !controls.is_empty() {
                let label = match who {
                    machines::Who::Driver => "by its driver",
                    machines::Who::Person => "by a person",
                    machines::Who::None => "cannot",
                };
                println!("  {label}: {}", controls.join(", "));
            }
        }
    }
    Ok(0)
}

/// `machines check`: what a run on each real machine (or those named)
/// needs, checked without changing anything.
fn check_machines(arguments: &Arguments, names: &[String]) -> Result<u8, Error> {
    let all_machines = arguments.load_machines()?;
    let machines: Vec<&Machine> = if names.is_empty() {
        machines::test_machines(&all_machines)
    } else {
        machines::select(&all_machines, &names.join(","))?
    };
    let key = ssh::key_path(&arguments.config_dir()?);
    let mut results = Vec::new();
    for machine in &machines {
        let screen = [Control::Keys, Control::Mouse, Control::Screen]
            .into_iter()
            .any(|control| machine.who(control) == Who::Driver);
        let (mut checks, side) = match (&machine.amt, &machine.plug, &machine.redfish) {
            (Some(settings), _, _) => (
                driver::amt::check(settings, Some(&key), screen),
                Some(driver::amt::lab_side(settings)),
            ),
            (None, Some(settings), _) => {
                (driver::plug::check(settings, Some(&key)), Some(driver::plug::lab_side(settings)))
            }
            (None, None, Some(settings)) => (
                driver::redfish::check(settings, Some(&key), screen),
                Some(driver::redfish::lab_side(settings)),
            ),
            (None, None, None) => (Vec::new(), None),
        };
        if machine.secure_boot
            && let Some(side) = side
        {
            checks.extend(driver::real::check_secure_chain(&side));
        }
        results.push((machine, checks));
    }
    let programs = lab_pc_programs(arguments);
    let problems = results
        .iter()
        .flat_map(|(_, checks)| checks)
        .chain(std::iter::once(&programs))
        .any(|check| check.verdict == driver::real::Verdict::Problem);
    if arguments.json {
        let machines: Vec<Value> = results
            .iter()
            .map(|(machine, checks)| json!({ "name": machine.name, "checks": checks }))
            .collect();
        println!("{}", json!({ "machines": machines, "lab_pc": programs }));
    } else {
        for (machine, checks) in &results {
            if checks.is_empty() {
                println!("{}: nothing to check; QEMU runs on this PC", machine.name);
                continue;
            }
            println!("{}: {}", machine.name, machine.about);
            if let Some(public) = &machine.public {
                println!("  public: {}", public.line());
            }
            print_checks(checks);
        }
        println!("lab PC: the programs the tests run on it");
        print_checks(&[programs]);
    }
    Ok(if problems { 3 } else { 0 })
}

/// `machines check`'s line for the lab PC's programs. When the tests
/// cannot be read, it says so as a note: the rest of the command needs
/// no tests.
fn lab_pc_programs(arguments: &Arguments) -> driver::real::Check {
    match arguments.load_tests() {
        Ok(tests) => peer::check_programs(&tests),
        Err(Error::Usage(why) | Error::Harness(why) | Error::Busy(why)) => driver::real::Check {
            check: "programs",
            verdict: driver::real::Verdict::Note,
            detail: format!(
                "the tests could not be read, so the programs they need are not checked: {why}"
            ),
        },
    }
}

fn print_checks(checks: &[driver::real::Check]) {
    for check in checks {
        let verdict = match check.verdict {
            driver::real::Verdict::Ok => "ok",
            driver::real::Verdict::Note => "note",
            driver::real::Verdict::Problem => "PROBLEM",
        };
        println!("  {verdict:<8} {:<13} {}", check.check, check.detail);
    }
}

/// The tests and machines of a run, and what it was given.
struct Picked<'a> {
    tests: Vec<&'a Test>,
    /// The machines named, and the pools named with their machines.
    machines: machines::Pick<'a>,
    /// The run being resumed, when this run resumes one.
    resume: Option<resume::Resume>,
    preset: Option<String>,
    options: bundle::RunOptions,
}

/// `run`: runs tests and writes a bundle.
fn run_tests(arguments: &Arguments) -> Result<u8, Error> {
    let tests = arguments.load_tests()?;
    let all_machines = arguments.load_machines()?;
    let image = arguments.image.clone().ok_or_else(|| {
        Error::Usage("run needs --image, the image to test (`ob lab` gives it)".into())
    })?;
    if !image.is_file() {
        return Err(Error::Usage(format!("the image {} does not exist", image.display())));
    }
    let store = arguments.store_dir()?;
    // Found out before the run, not when it ends.
    if arguments.notify && notify::load(&arguments.config_dir()?)?.is_none() {
        return Err(Error::Usage(
            "--notify needs notify.toml in the configuration folder, which names the ntfy topic (docs/schedules.md shows one)".into(),
        ));
    }
    let picked = match &arguments.resume {
        Some(id) => pick_unfinished(arguments, &store, id, &image, &tests, &all_machines)?,
        None => pick_requested(arguments, &tests, &all_machines)?,
    };
    let Picked { tests: picked, machines, resume, preset, options } = picked;
    let key = ssh::key_path(&arguments.config_dir()?);
    let key = key.is_file().then_some(key);
    if key.is_none() {
        refuse_commands_without_key(&picked, &machines.every(), options.with_person)?;
    }
    let password =
        ssh::read_password(&ssh::password_path(&arguments.config_dir()?)).map_err(Error::Usage)?;
    if password.is_none() {
        refuse_password_without_one(&picked)?;
    }
    // Without a kit, performance tests skip, saying how to get one.
    let linux_folder = options.linux.as_deref().map(PathBuf::from);
    let linux = match &linux_folder {
        Some(dir) => Some(bench::Kit::read(dir).map_err(Error::Usage)?),
        None => None,
    };
    // Without a named kit, the performance tests that want it skip.
    let kits = options
        .kits
        .iter()
        .map(|(name, dir)| {
            let folder = PathBuf::from(dir);
            let kit = read_named_kit(name, &folder)?;
            Ok((name.clone(), run::NamedKit { folder, kit }))
        })
        .collect::<Result<_, Error>>()?;
    // Without a red-team kit, tests that attack from Linux skip.
    let redteam_folder = options.redteam.as_deref().map(PathBuf::from);
    let redteam = match &redteam_folder {
        Some(dir) => Some(redteam::RedteamKit::read(dir).map_err(Error::Usage)?),
        None => None,
    };
    // Without fonts, steps that read the screen skip; without a browser
    // kit, steps that drive a browser; without a stick, tests that boot
    // it; each says how to get one.
    let fonts_folder = options.fonts.as_deref().map(PathBuf::from);
    let fonts = match &fonts_folder {
        Some(dir) => Some(screen::Font::read_dir(dir).map_err(Error::Usage)?),
        None => None,
    };
    let browsers = options.browsers.as_deref().map(PathBuf::from);
    if let Some(browsers) = &browsers
        && !browsers.is_dir()
    {
        return Err(Error::Usage(format!("the browser kit {} does not exist", browsers.display())));
    }
    let stick = options.stick.as_deref().map(PathBuf::from);
    if let Some(stick) = &stick
        && !stick.is_file()
    {
        return Err(Error::Usage(format!("the install stick {} does not exist", stick.display())));
    }
    let dvd = options.dvd.as_deref().map(PathBuf::from);
    if let Some(dvd) = &dvd
        && !dvd.is_file()
    {
        return Err(Error::Usage(format!("the install DVD {} does not exist", dvd.display())));
    }
    let ob = options.ob.as_deref().map(PathBuf::from);
    if let Some(ob) = &ob
        && !ob.is_file()
    {
        return Err(Error::Usage(format!("Dukovo's ob {} does not exist", ob.display())));
    }
    if arguments.detach {
        return detach(arguments, &store, &machines.every());
    }
    if let Some(id) = &arguments.run_id
        && !store::valid_run_id(id)
    {
        return Err(Error::Usage(format!("--run-id {id} is not a run id")));
    }
    // Only a pool's queue is ordered by how long tests took before.
    let typical = if machines.pools.is_empty() {
        HashMap::new()
    } else {
        status::typical_durations(&store, None)
    };
    let request = run::Request {
        tests: picked,
        machines: machines.direct,
        pools: machines.pools,
        typical,
        image,
        build: arguments.build.clone(),
        store,
        key,
        password,
        with_person: options.with_person,
        linux,
        linux_folder,
        kits,
        redteam,
        redteam_folder,
        fonts,
        fonts_folder,
        browsers,
        stick,
        dvd,
        ob,
        preset,
        schedule: arguments.schedule.clone(),
        resume,
        rerun: !arguments.no_rerun,
        id: arguments.run_id.clone(),
    };
    let reporter = output::Reporter::new(arguments.json);
    let ended = run::run(&request, &reporter, &driver::start)?;
    // The run's result stands whatever becomes of its notice; the reason
    // goes where the run's other messages do (output.log when detached).
    if arguments.notify
        && let Err(why) = notify::tell(arguments, &ended.id)
    {
        eprintln!("dukovo-lab: {why}");
    }
    Ok(match ended.summary {
        summary if summary.errors > 0 => 3,
        summary if summary.failed > 0 => 1,
        _ => 0,
    })
}

/// `--kit`'s NAME=DIR.
fn named_kit(value: &str) -> Result<(String, PathBuf), Error> {
    match value.split_once('=') {
        Some((name, dir)) if machines::is_plain_name(name) && !dir.is_empty() => {
            Ok((name.into(), dir.into()))
        }
        _ => Err(Error::Usage(format!(
            "--kit {value}: give NAME=DIR, NAME in lower-case letters, digits and dashes"
        ))),
    }
}

/// Reads the kit `--kit` names `name` from `dir`.
fn read_named_kit(name: &str, dir: &Path) -> Result<bench::Kit, Error> {
    bench::Kit::read(dir)
        .map_err(|why| Error::Usage(format!("--kit {name}={}: {why}", dir.display())))
}

/// The tests and machines the command line names, with its options.
fn pick_requested<'a>(
    arguments: &Arguments,
    tests: &'a [Test],
    all_machines: &'a [Machine],
) -> Result<Picked<'a>, Error> {
    let presets = arguments.load_presets(tests)?;
    let picked = match (arguments.all, arguments.names.is_empty(), &arguments.preset) {
        (true, true, None) => suite::all(tests),
        (false, false, None) => suite::select(tests, &arguments.names)?,
        (false, true, Some(name)) => {
            let preset = presets.iter().find(|preset| preset.name == *name).ok_or_else(|| {
                let known: Vec<&str> = presets.iter().map(|preset| preset.name.as_str()).collect();
                Error::Usage(format!(
                    "no preset named \"{name}\"; the presets are: {}",
                    if known.is_empty() { "none".to_string() } else { known.join(", ") }
                ))
            })?;
            suite::select(tests, &preset.tests)?
        }
        (false, true, None) => {
            return Err(Error::Usage(
                "name the tests or categories to run, or give --all, --preset or --resume".into(),
            ));
        }
        _ => return Err(Error::Usage("give tests, --all or --preset: only one".into())),
    };
    let named = arguments.machine.as_deref().unwrap_or("qemu");
    let machines = if arguments.canary {
        let ids: Vec<&str> = picked.iter().map(|test| test.id.as_str()).collect();
        machines::pick_canary(all_machines, named, &ids)?
    } else {
        machines::pick(all_machines, named)?
    };
    let given = |path: &Option<PathBuf>| path.as_ref().map(|path| path.display().to_string());
    let options = bundle::RunOptions {
        with_person: arguments.with_person,
        linux: given(&arguments.linux),
        kits: arguments
            .kits
            .iter()
            .map(|(name, dir)| (name.clone(), dir.display().to_string()))
            .collect(),
        redteam: given(&arguments.redteam),
        fonts: given(&arguments.fonts),
        browsers: given(&arguments.browsers),
        stick: given(&arguments.stick),
        dvd: given(&arguments.dvd),
        ob: given(&arguments.ob),
    };
    Ok(Picked { tests: picked, machines, resume: None, preset: arguments.preset.clone(), options })
}

/// The tests run `id` did not finish, on the machines it left them on,
/// with the options it had. An option given on the command line fills in
/// one the run had none of (and `--with-person` adds the person); the
/// image and the build must be the run's own.
fn pick_unfinished<'a>(
    arguments: &Arguments,
    store: &Path,
    id: &str,
    image: &Path,
    tests: &'a [Test],
    all_machines: &'a [Machine],
) -> Result<Picked<'a>, Error> {
    if !arguments.names.is_empty()
        || arguments.all
        || arguments.preset.is_some()
        || arguments.machine.is_some()
        || arguments.canary
    {
        return Err(Error::Usage(
            "--resume runs the tests and machines of that run: give no tests, --all, --preset, --machine or --canary with it".into(),
        ));
    }
    let plan = resume::plan(store, id, image, arguments.build.as_deref())?;
    let named: Vec<String> =
        plan.machines().into_iter().map(String::from).chain(plan.pools()).collect();
    let machines = machines::pick(all_machines, &named.join(","))?;
    let names: Vec<String> = plan.tests().into_iter().map(String::from).collect();
    let picked = suite::select(tests, &names)?;
    let first = plan.record.options.clone().unwrap_or_default();
    let given = |now: &Option<PathBuf>, before: &Option<String>| {
        now.as_ref().map(|path| path.display().to_string()).or_else(|| before.clone())
    };
    let mut kits = first.kits.clone();
    kits.extend(arguments.kits.iter().map(|(name, dir)| (name.clone(), dir.display().to_string())));
    let options = bundle::RunOptions {
        with_person: first.with_person || arguments.with_person,
        kits,
        linux: given(&arguments.linux, &first.linux),
        redteam: given(&arguments.redteam, &first.redteam),
        fonts: given(&arguments.fonts, &first.fonts),
        browsers: given(&arguments.browsers, &first.browsers),
        stick: given(&arguments.stick, &first.stick),
        dvd: given(&arguments.dvd, &first.dvd),
        ob: given(&arguments.ob, &first.ob),
    };
    let preset = plan.record.preset.clone();
    Ok(Picked { tests: picked, machines, resume: Some(plan), preset, options })
}

/// Stops a run before it starts when a test that would run has to run
/// commands and the lab has no key to run them with.
fn refuse_commands_without_key(
    tests: &[&Test],
    machines: &[&Machine],
    with_person: bool,
) -> Result<(), Error> {
    let needs_key = tests.iter().find(|test| {
        test.steps
            .iter()
            .any(|step| matches!(step, Step::Run(_) | Step::Bench(_) | Step::Measure(_)))
            && machines.iter().any(|machine| match test.fit(machine) {
                Fit::Runs => true,
                Fit::NeedsPerson(_) => with_person,
                Fit::Lacks(_) => false,
            })
    });
    match needs_key {
        Some(test) => Err(Error::Usage(format!(
            "{} runs commands, and the lab has no key: run `dukovo-lab key`, then build the image again with `ob image --lab`",
            test.id
        ))),
        None => Ok(()),
    }
}

/// Stops a run before it starts when a test would run a command as root,
/// or type the lab password, and the lab has none.
fn refuse_password_without_one(tests: &[&Test]) -> Result<(), Error> {
    match tests.iter().find(|test| test.uses_password()) {
        Some(test) => Err(Error::Usage(format!("{}: {}", test.id, run::NO_PASSWORD))),
        None => Ok(()),
    }
}

/// How long a detached run may take to start before `run --detach`
/// returns anyway.
const DETACH_WAIT: Duration = Duration::from_secs(15);

/// `run --detach`: starts this same run in a process of its own, which
/// carries on after this one returns and after the terminal closes, and
/// says how to follow it. Everything is checked before it starts, so a bad
/// argument still exits 2 here.
fn detach(arguments: &Arguments, store: &Path, machines: &[&Machine]) -> Result<u8, Error> {
    for machine in machines {
        if let Some(user) = store::machine_user(store, &machine.name) {
            return Err(Error::Busy(format!(
                "the {} machine is busy with run {user}; wait for it (`dukovo-lab status --wait {user}`) or stop it (`dukovo-lab stop {user}`)",
                machine.name
            )));
        }
    }
    let id = bundle::new_run_id(clock::Utc::now());
    let output = store::open_output_log(store, &id)?;
    let errors = output.try_clone().map_err(|err| Error::Harness(err.to_string()))?;
    // The same run, named, in plain words: what it says goes to its
    // output.log, where `status` finds it if the run dies, and where this
    // process reads why if it fails to start.
    let mut args: Vec<OsString> =
        std::env::args_os().skip(1).filter(|arg| arg != "--detach" && arg != "--json").collect();
    args.extend(["--run-id".into(), id.clone().into()]);
    let program = std::env::current_exe()
        .map_err(|err| Error::Harness(format!("finding this program to start the run: {err}")))?;
    let mut child = {
        use std::os::unix::process::CommandExt as _;
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(output)
            .stderr(errors)
            // A process group of its own, so the terminal's Ctrl+C and
            // hang-up do not reach it.
            .process_group(0)
            .spawn()
            .map_err(|err| Error::Harness(format!("starting the run: {err}")))?
    };
    // The run writes run.json only once it holds its machines, so run.json
    // means it got going, even if it has ended already (every test
    // skipped). Its lock is not looked at: it may be gone by now.
    let bundle = store::bundle_dir(store, &id);
    let started = Instant::now();
    while !bundle.join("run.json").is_file() {
        if let Ok(Some(status)) = child.try_wait() {
            if bundle.join("run.json").is_file() {
                break;
            }
            // It ended before it got going: say why, as it would have.
            let said = std::fs::read_to_string(store::output_log(store, &id)).unwrap_or_default();
            let _ = std::fs::remove_dir_all(store.join("running").join(&id));
            let said = said.trim().trim_start_matches("dukovo-lab: ").to_string();
            let said =
                if said.is_empty() { format!("the run ended at once ({status})") } else { said };
            return Err(match status.code() {
                Some(2) => Error::Usage(said),
                Some(4) => Error::Busy(said),
                _ => Error::Harness(said),
            });
        }
        if started.elapsed() > DETACH_WAIT {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if arguments.json {
        println!(
            "{}",
            json!({ "event": "run-detached", "id": id, "bundle": bundle, "pid": child.id() })
        );
    } else {
        println!("Started run {id} in the background.");
        println!("Follow it: dukovo-lab status --wait {id}");
        println!("Stop it:   dukovo-lab stop {id}");
        println!("Bundle: {}", bundle.display());
    }
    Ok(0)
}

/// The exit status that tells how a run went, as `run` would have exited.
fn run_status(state: State, counts: status::Counts) -> u8 {
    match state {
        State::Running => 0,
        State::Died => 3,
        State::Ended | State::Stopped if counts.errors > 0 => 3,
        State::Ended | State::Stopped if counts.failed > 0 => 1,
        State::Ended | State::Stopped => 0,
    }
}

/// `status`: how a run is going.
fn show_status(arguments: &Arguments) -> Result<u8, Error> {
    let store = arguments.store_dir()?;
    let id = store::pick_run(&store, arguments.run_name()?)?;
    let mut status = status::status(&store, &id)?;
    while arguments.wait && status.state == State::Running {
        std::thread::sleep(Duration::from_secs(1));
        status = status::status(&store, &id)?;
    }
    if arguments.json {
        println!("{}", serde_json::to_string(&status).expect("statuses always serialize"));
    } else {
        print_status(&status);
    }
    Ok(run_status(status.state, status.counts))
}

fn print_status(status: &status::Status) {
    let build = status.build.as_deref().map(|build| format!(", build {build}")).unwrap_or_default();
    println!("Run {}: {}{build}", status.id, status.state.word());
    let counts = &status.counts;
    let mut line = format!(
        "  {} passed, {} failed, {} skipped, {} errors",
        counts.passed, counts.failed, counts.skipped, counts.errors
    );
    if status.state == State::Running {
        line.push_str(&format!(", {} running, {} queued", counts.running, counts.queued));
        if let Some(left) = status.left_seconds {
            line.push_str(&format!("; about {} left", output::seconds(left * 1000)));
        }
    }
    println!("{line}");
    for machine in &status.machines {
        let doing =
            machine.running.as_deref().map(|test| format!("running {test}; ")).unwrap_or_default();
        println!(
            "  {}: {doing}{} passed, {} failed",
            machine.name, machine.counts.passed, machine.counts.failed
        );
    }
    for wait in &status.waiting {
        println!(
            "  NEEDS YOU on {}: {} ({}); once done, run `{}`",
            wait.machine, wait.step, wait.test, wait.done
        );
    }
    if let Some(output) = &status.output {
        println!("  Its last messages:\n{}", output.trim_end());
    }
    println!("  Bundle: {}", status.bundle.display());
}

/// The run a command acts on, which must be going: the one named, else
/// the newest going.
fn going_run(store: &Path, given: Option<&str>) -> Result<String, Error> {
    let id = match given {
        Some(_) => store::pick_run(store, given)?,
        None => store::running_ids(store)
            .into_iter()
            .next()
            .ok_or_else(|| Error::Usage("no run is going".into()))?,
    };
    if !store::is_running(store, &id) {
        return Err(Error::Usage(format!(
            "run {id} is not going; `dukovo-lab status {id}` says how it ended"
        )));
    }
    Ok(id)
}

/// How long `stop` waits for a run to wind down: its machines to power
/// off and its bundle to be written.
const STOP_WAIT: Duration = Duration::from_secs(120);

/// `stop`: asks a run to stop and waits until it has.
fn stop_run(arguments: &Arguments) -> Result<u8, Error> {
    let store = arguments.store_dir()?;
    let id = going_run(&store, arguments.run_name()?)?;
    // A run that ended just now took its folder with it: nothing to stop.
    if let Err(err) = store::request_stop(&store, &id)
        && store::is_running(&store, &id)
    {
        return Err(err);
    }
    let asked = Instant::now();
    while store::is_running(&store, &id) {
        if asked.elapsed() > STOP_WAIT {
            return Err(Error::Harness(format!(
                "run {id} was asked to stop but is still going after {}s",
                STOP_WAIT.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let status = status::status(&store, &id)?;
    if arguments.json {
        println!("{}", serde_json::to_string(&status).expect("statuses always serialize"));
    } else {
        print_status(&status);
    }
    Ok(0)
}

/// `done`: a person did the step a run waits for on a machine.
fn say_done(arguments: &Arguments) -> Result<u8, Error> {
    let store = arguments.store_dir()?;
    let id = going_run(&store, arguments.run_name()?)?;
    let machine = arguments.machine.as_deref().ok_or_else(|| {
        Error::Usage("done needs --machine, the machine where the step was done".into())
    })?;
    let status = status::status(&store, &id)?;
    if !status.waiting.iter().any(|wait| wait.machine == machine) {
        return Err(Error::Usage(format!("run {id} is not waiting for a person on {machine}")));
    }
    store::say_done(&store, &id, machine)?;
    if arguments.json {
        println!("{}", json!({ "done": true, "run": id, "machine": machine }));
    } else {
        println!("Told run {id} the step on {machine} is done.");
    }
    Ok(0)
}

/// `results`: a run's results.
fn show_results(arguments: &Arguments) -> Result<u8, Error> {
    let store = arguments.store_dir()?;
    let id = store::pick_run(&store, arguments.run_name()?)?;
    let mut results = status::results(&store, &id)?;
    let mut counts = status::Counts::default();
    for result in &results.results {
        match result.result {
            bundle::Outcome::Pass => counts.passed += 1,
            bundle::Outcome::Fail => counts.failed += 1,
            bundle::Outcome::Skip => counts.skipped += 1,
            bundle::Outcome::Error => counts.errors += 1,
        }
    }
    if arguments.failed {
        results.results.retain(|result| {
            matches!(result.result, bundle::Outcome::Fail | bundle::Outcome::Error)
        });
    }
    if arguments.json {
        println!("{}", serde_json::to_string(&results).expect("results always serialize"));
        return Ok(run_status(results.state, counts));
    }
    let build =
        results.run.build.as_deref().map(|build| format!(", build {build}")).unwrap_or_default();
    println!("Run {}: {}{build}", results.run.id, results.state.word());
    for result in &results.results {
        let word = match result.result {
            bundle::Outcome::Pass => "passed",
            bundle::Outcome::Fail => "FAILED",
            bundle::Outcome::Skip => "skipped",
            bundle::Outcome::Error => "ERROR",
        };
        let reason = result.reason.as_deref().map(|why| format!(": {why}")).unwrap_or_default();
        let first_line = reason.lines().next().unwrap_or_default();
        println!(
            "  [{}] {}: {word} in {}{first_line}",
            result.machine,
            result.test,
            output::seconds(result.milliseconds)
        );
        if matches!(result.result, bundle::Outcome::Fail | bundle::Outcome::Error)
            && let Some(log) = &result.log
        {
            println!("      log: {}", results.bundle.join(log).display());
        }
    }
    Ok(run_status(results.state, counts))
}

/// `runs`: the runs so far.
fn list_runs(arguments: &Arguments) -> Result<u8, Error> {
    let store = arguments.store_dir()?;
    let runs = status::runs(&store, arguments.limit.unwrap_or(20));
    if arguments.json {
        println!("{}", json!({ "runs": runs }));
        return Ok(0);
    }
    for run in &runs {
        let counts = run
            .summary
            .map(|s| format!("{} passed, {} failed", s.passed, s.failed))
            .unwrap_or_default();
        println!(
            "{}  {:<8} {:<22} {:<16} {}",
            run.id,
            run.state.word(),
            counts,
            run.machines.join(","),
            run.build.as_deref().unwrap_or("")
        );
    }
    Ok(0)
}

/// `findings`: the findings, one finding, or a change to one.
/// `perf export`: a machine's result file for dukovo.org (perf.rs).
fn perf_command(arguments: &Arguments) -> Result<u8, Error> {
    if arguments.names.as_slice() != ["export"] {
        return Err(Error::Usage(
            "perf takes export: `dukovo-lab perf export --machine <name> --build <text> --out <file>`"
                .into(),
        ));
    }
    let (Some(machine), Some(build), Some(out)) =
        (&arguments.machine, &arguments.build, &arguments.out)
    else {
        return Err(Error::Usage("perf export needs --machine, --build and --out".into()));
    };
    let least = arguments.runs.unwrap_or(perf::LEAST_RUNS);
    if least == 0 {
        return Err(Error::Usage("--runs takes a number of runs from 1".into()));
    }
    let text = perf::export_command(
        &arguments.load_machines()?,
        &arguments.store_dir()?,
        machine,
        build,
        least,
        out,
    )?;
    if arguments.json {
        println!("{}", text.trim_end());
    } else {
        println!("wrote {}", out.display());
    }
    Ok(0)
}

fn show_findings(arguments: &Arguments) -> Result<u8, Error> {
    let store = arguments.store_dir()?;
    if arguments.not_a_bug && arguments.reopen {
        return Err(Error::Usage("give --not-a-bug or --reopen, not both".into()));
    }
    if arguments.note.is_some() && !arguments.not_a_bug {
        return Err(Error::Usage("--note goes with --not-a-bug".into()));
    }
    if arguments.class.is_some() && (arguments.not_a_bug || arguments.reopen) {
        return Err(Error::Usage("give --class, --not-a-bug or --reopen, one at a time".into()));
    }
    match arguments.names.as_slice() {
        [] if arguments.not_a_bug || arguments.reopen || arguments.class.is_some() => {
            Err(Error::Usage(
                "say which finding: `dukovo-lab findings <finding> --class dukovo`".into(),
            ))
        }
        [] => list_findings(arguments, &store),
        [id] => {
            let finding = if let Some(class) = &arguments.class {
                let class = match class.as_str() {
                    "auto" => None,
                    word => Some(findings::Class::parse(word).ok_or_else(|| {
                        Error::Usage(format!(
                            "\"{word}\" is not a class; the classes are lab, dukovo, flaky, known, test, or auto"
                        ))
                    })?),
                };
                findings::set_class(&store, id, class)?
            } else if arguments.not_a_bug {
                findings::set_not_a_bug(&store, id, Some(arguments.note.clone()))?
            } else if arguments.reopen {
                findings::set_not_a_bug(&store, id, None)?
            } else {
                findings::find(&store, id)?
            };
            if arguments.json {
                println!("{}", serde_json::to_string(&finding).expect("findings always serialize"));
            } else {
                print_finding(&finding, &store);
            }
            Ok(0)
        }
        _ => Err(Error::Usage("findings takes one finding at a time".into())),
    }
}

/// `findings` with no finding named: the open ones, a run's, or every one.
fn list_findings(arguments: &Arguments, store: &Path) -> Result<u8, Error> {
    let list = match &arguments.run {
        Some(run) => findings::of_run(store, &store::pick_run(store, Some(run))?),
        None if arguments.all => findings::load_all(store),
        None => findings::load_all(store)
            .into_iter()
            .filter(|finding| {
                !matches!(finding.state, findings::State::NotABug | findings::State::Fixed)
            })
            .collect(),
    };
    if arguments.json {
        println!("{}", json!({ "findings": list }));
        return Ok(0);
    }
    if list.is_empty() {
        println!("No findings{}.", if arguments.run.is_some() { " in that run" } else { "" });
    }
    for finding in &list {
        let unsent = if finding.unsent() && finding.state != findings::State::NotABug {
            ", not sent"
        } else {
            ""
        };
        println!(
            "{}  {:<12} {}x{unsent}  {}: {}",
            finding.id,
            finding.state.word(),
            finding.count,
            finding.test,
            finding.signature
        );
    }
    Ok(0)
}

fn print_finding(finding: &findings::Finding, store: &Path) {
    println!("{} {}: {}", finding.id, finding.test, finding.signature);
    let note = finding.note.as_deref().map(|note| format!(" ({note})")).unwrap_or_default();
    println!("  state: {}{note}", finding.state.word());
    if let Some(class) = finding.class {
        println!("  class: {} (given by a person)", class.word());
    }
    println!(
        "  failed {} time{} on {}, first {}, last {}",
        finding.count,
        if finding.count == 1 { "" } else { "s" },
        finding.machines.join(", "),
        finding.first_seen,
        finding.last_seen
    );
    if !finding.builds.is_empty() {
        println!("  builds: {}", finding.builds.join(", "));
    }
    for (machine, passing) in &finding.passing {
        println!("  passed again on {machine} in run {} ({})", passing.run, passing.at);
    }
    for seen in finding.runs.iter().rev() {
        let sent = if seen.sent { ", sent" } else { "" };
        println!(
            "  run {} on {}{sent}: {}",
            seen.run,
            seen.machine,
            store::bundle_dir(store, &seen.run).display()
        );
    }
    if let Some(last) = finding.runs.last() {
        println!("  last time it said:");
        for line in last.reason.lines() {
            println!("    {line}");
        }
    }
}

/// `send`: findings and runs to lab-results.
fn send_findings(arguments: &Arguments) -> Result<u8, Error> {
    let store = arguments.store_dir()?;
    let mut finding_ids = arguments.names.clone();
    let mut run_ids = Vec::new();
    if arguments.all {
        // Every finding with something lab-results lacks, and each one it
        // already holds that a person here has since said is not a bug
        // (sending it again changes nothing when nothing changed).
        finding_ids.extend(
            findings::load_all(&store)
                .into_iter()
                .filter(|finding| match finding.state {
                    findings::State::NotABug => finding.sent.is_some(),
                    _ => finding.unsent(),
                })
                .map(|finding| finding.id),
        );
    }
    if let Some(run) = &arguments.run {
        let run = store::pick_run(&store, Some(run))?;
        finding_ids.extend(
            findings::of_run(&store, &run)
                .into_iter()
                .filter(|finding| finding.state != findings::State::NotABug)
                .map(|finding| finding.id),
        );
        run_ids.push(run);
    }
    if finding_ids.is_empty() && run_ids.is_empty() {
        if arguments.all {
            if arguments.json {
                println!("{}", json!({ "commit": null, "runs": [], "findings": [] }));
            } else {
                println!("Nothing to send: lab-results has every finding.");
            }
            return Ok(0);
        }
        return Err(Error::Usage(
            "say what to send: finding ids, --all or --run <run>; see `dukovo-lab help`".into(),
        ));
    }
    let clone = send::clone_dir(&store, arguments.results.as_deref());
    let sent = send::send(&store, &clone, &finding_ids, &run_ids)?;
    if arguments.json {
        println!("{}", serde_json::to_string(&sent).expect("sends always serialize"));
    } else if let Some(commit) = &sent.commit {
        println!(
            "Sent {} finding{} and {} run{} to lab-results (commit {}).",
            sent.findings.len(),
            if sent.findings.len() == 1 { "" } else { "s" },
            sent.runs.len(),
            if sent.runs.len() == 1 { "" } else { "s" },
            &commit[..commit.len().min(12)]
        );
    } else {
        println!("lab-results already had all of that; nothing new went.");
    }
    Ok(0)
}

/// `key`: makes the lab key and the lab password, each if there is none.
/// Only their paths are printed: the password and the private key never
/// leave their files.
fn make_key(arguments: &Arguments) -> Result<u8, Error> {
    let config = arguments.config_dir()?;
    let path = ssh::key_path(&config);
    let made = ssh::make_key(&path).map_err(Error::Harness)?;
    let password = ssh::password_path(&config);
    let made_password = ssh::make_password(&password).map_err(Error::Harness)?;
    let public = path.with_file_name(format!("{}.pub", ssh::KEY_FILE));
    if arguments.json {
        println!(
            "{}",
            json!({
                "public_key": public,
                "made": made,
                "password_file": password,
                "made_password": made_password,
            })
        );
        return Ok(0);
    }
    if made {
        println!("Made the lab key. Its public key, for `ob image --lab`, is {}", public.display());
    } else {
        println!("The lab key is already made. Its public key is {}", public.display());
    }
    if made_password {
        println!(
            "Made the lab password, for `ob image --lab` and tests that run as root, in {}",
            password.display()
        );
    }
    if made || made_password {
        println!("Build the lab image again so it holds them: `ob lab` does.");
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_line(line: &str) -> Result<Arguments, Error> {
        parse(line.split_whitespace().map(String::from))
    }

    #[test]
    fn a_kit_is_given_as_a_name_and_its_folder() {
        let line = |args: &[&str]| parse(args.iter().map(|arg| (*arg).to_string()));
        let arguments =
            line(&["run", "--kit", "desktop=/a=b", "--kit", "gtk-2=kits/gtk"]).ok().unwrap();
        assert_eq!(arguments.kits["desktop"], PathBuf::from("/a=b"));
        assert_eq!(arguments.kits["gtk-2"], PathBuf::from("kits/gtk"));
        for bad in [&["desktop"][..], &["=dir"], &["desktop="], &["Desk=dir"], &["a=x", "a=y"]] {
            let args: Vec<&str> = bad.iter().flat_map(|value| ["--kit", value]).collect();
            let Err(Error::Usage(why)) = line(&args) else {
                panic!("{bad:?} should not parse");
            };
            assert!(why.starts_with("--kit "), "{why}");
        }
        let Err(Error::Usage(why)) = read_named_kit("desktop", Path::new("/nonexistent")) else {
            panic!("a folder without a kit.toml should not read");
        };
        assert!(why.starts_with("--kit desktop=/nonexistent: "), "{why}");
    }

    #[test]
    fn options_go_anywhere() {
        let arguments =
            parse_line("--json run boot --machine qemu,optiplex drivers/link-pull --image x.img")
                .unwrap();
        assert_eq!(arguments.command.as_deref(), Some("run"));
        assert_eq!(arguments.names, ["boot", "drivers/link-pull"]);
        assert_eq!(arguments.machine.as_deref(), Some("qemu,optiplex"));
        assert!(arguments.json);
        assert!(matches!(parse_line("run --machine"), Err(Error::Usage(_))));
        assert!(matches!(parse_line("run --fast"), Err(Error::Usage(_))));
    }

    #[test]
    fn perf_export_needs_its_machine_build_and_file() {
        let arguments =
            parse_line("perf export --machine optiplex-1 --build 1.0.0 --out a.json --runs 7")
                .unwrap();
        assert_eq!(arguments.names, ["export"]);
        assert_eq!(arguments.out.as_deref(), Some(Path::new("a.json")));
        assert_eq!(arguments.runs, Some(7));
        let refused = |line: &str, says: &str| {
            let err = perf_command(&parse_line(line).unwrap()).unwrap_err();
            assert!(matches!(&err, Error::Usage(why) if why.contains(says)), "{line}: {err:?}");
        };
        refused("perf", "perf takes export");
        refused("perf export --machine optiplex-1 --out a.json", "needs --machine, --build");
        refused("perf export --machine m --build b --out a.json --runs 0", "from 1");
        assert!(matches!(parse_line("perf export --runs many"), Err(Error::Usage(_))));
    }
}
