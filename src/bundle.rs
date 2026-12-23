// SPDX-FileCopyrightText: 2026 The Dukovo contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Results bundles: what a run leaves behind.
//!
//! A bundle is a folder, `runs/<date>/<run id>/` under the store, laid out
//! as the private dukovo-os/lab-results repository lays out runs, so
//! sending one is a copy:
//!
//! ```text
//! run.json                  what ran: build, image, machines, tests, times
//! results.json              each test's result on each machine, step by step
//! events.jsonl              what happened, as it happened (see output.rs)
//! logs/<machine>/           serial-<boot>.log, qemu-<boot>.log, one log per test
//! screenshots/<machine>/    <category>-<test>-<name>.png
//! ```
//!
//! The JSON is described by schema/run.schema.json and
//! schema/results.schema.json; `schema` in each file is their version,
//! raised whenever a field changes meaning or goes away.

use std::collections::BTreeMap;
use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bench::KitAbout;
use crate::clock::Utc;

/// The version of the bundle's JSON formats.
pub const SCHEMA: u32 = 1;

/// run.json.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RunRecord {
    pub schema: u32,
    pub id: String,
    /// The harness that ran it, as `dukovo-lab 0.1.0`.
    pub harness: String,
    /// When it started and ended, in RFC 3339 UTC. No end while it runs.
    pub started: String,
    pub ended: Option<String>,
    /// The build under test as `ob lab` names it, such as `0.13.0 fd2a9e8`.
    pub build: Option<String>,
    /// The image file, as given.
    pub image: String,
    /// Every machine that took part: those named, and the members of each
    /// pool.
    pub machines: Vec<MachineRecord>,
    /// The pools the run shared its tests out among, each with its members:
    /// a test of a pool ran once, on one of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pools: Vec<PoolRecord>,
    /// The tests picked, by id, in the order they ran.
    pub tests: Vec<String>,
    /// The preset the tests came from, if they did.
    #[serde(default)]
    pub preset: Option<String>,
    /// The schedule that started it, if one did (see schedule.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<String>,
    /// The run this one resumes (`dukovo-lab run --resume`): its tests are
    /// the ones that run did not finish.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumes: Option<String>,
    /// What the run was given besides its image and build, which a resume
    /// gives again. Runs from before it was recorded have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<RunOptions>,
    /// The Linux kit the run was given, when it was given one. Runs from
    /// before it was recorded have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linux_kit: Option<LinuxKitRecord>,
    /// The further Linux kits (`--kit`) the run was given, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub named_kits: BTreeMap<String, LinuxKitRecord>,
    /// Counts of results, once the run has ended.
    pub summary: Option<Summary>,
    /// Whether `dukovo-lab stop` cut the run short; the tests it did not
    /// finish are skipped, with the reason.
    #[serde(default)]
    pub stopped: bool,
}

/// The Linux kit a run was given, in run.json: which kit it was, by its
/// files, and what its `kit.toml` says it is made of.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LinuxKitRecord {
    /// The kit's identity, as `twins::kit_id` gives it.
    pub id: String,
    /// The kit's `[about]`; none when the kit has none.
    pub about: Option<KitAbout>,
}

/// The options a run was given, in run.json: whether a person was at the
/// machines and the folders and files of its kits, as given.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct RunOptions {
    #[serde(default)]
    pub with_person: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linux: Option<String>,
    /// The folders of the further Linux kits (`--kit`), by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub kits: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redteam: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fonts: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browsers: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stick: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dvd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ob: Option<String>,
}

/// A machine in run.json.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MachineRecord {
    pub name: String,
    pub about: String,
    pub driver: String,
}

/// A pool in run.json.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PoolRecord {
    pub name: String,
    /// The machines that shared the pool's tests, which a spare is not.
    pub members: Vec<String>,
}

impl PoolRecord {
    /// How results, events and `--machine` name the pool.
    pub fn label(&self) -> String {
        format!("{}{}", crate::machines::POOL_PREFIX, self.name)
    }
}

/// How many results came out each way.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Summary {
    pub passed: u32,
    pub failed: u32,
    pub skipped: u32,
    pub errors: u32,
}

impl Summary {
    /// Counts `results`.
    pub fn of(results: &[ResultRecord]) -> Summary {
        let mut summary = Summary::default();
        for result in results {
            match result.result {
                Outcome::Pass => summary.passed += 1,
                Outcome::Fail => summary.failed += 1,
                Outcome::Skip => summary.skipped += 1,
                Outcome::Error => summary.errors += 1,
            }
        }
        summary
    }
}

/// results.json.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ResultsFile {
    pub schema: u32,
    pub run: String,
    pub results: Vec<ResultRecord>,
}

/// How a test came out on a machine.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    /// Every step passed.
    Pass,
    /// A step's check failed, or the test passed its time limit: a finding.
    Fail,
    /// Not run on this machine; the reason says why.
    Skip,
    /// The harness or the machine broke, so the test says nothing about
    /// Dukovo: QEMU would not start, QMP stopped answering.
    Error,
}

/// One test on one machine, in results.json.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ResultRecord {
    pub test: String,
    pub machine: String,
    pub result: Outcome,
    /// Why it failed, was skipped or broke.
    pub reason: Option<String>,
    /// How long it took, boot included.
    pub milliseconds: u64,
    /// The boot it ran in: its serial log is `logs/<machine>/serial-<boot>.log`.
    pub boot: Option<u32>,
    /// Its log, relative to the bundle.
    pub log: Option<String>,
    pub steps: Vec<StepRecord>,
    /// Its screenshots, relative to the bundle.
    pub screenshots: Vec<String>,
    /// The second try of a test that failed, when the run made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerun: Option<Rerun>,
}

impl ResultRecord {
    /// Whether the test failed and then passed when run again: a flake.
    pub fn flaky(&self) -> bool {
        self.result == Outcome::Fail
            && self.rerun.as_ref().is_some_and(|rerun| rerun.result == Outcome::Pass)
    }
}

/// A failed test run once more before its run ended, in results.json
/// beside the first result. The first result stays as it was: counts,
/// findings and `Summary` read only that one.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Rerun {
    /// The machine that ran it again: another of the pool's (a spare
    /// first) when the first try ran in a pool, else the same one on a
    /// fresh boot.
    pub machine: String,
    pub result: Outcome,
    pub reason: Option<String>,
    pub milliseconds: u64,
    pub boot: Option<u32>,
    /// Its log, relative to the bundle.
    pub log: Option<String>,
}

/// One step of a test, in results.json.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StepRecord {
    /// The step in words.
    pub step: String,
    pub result: Outcome,
    pub milliseconds: u64,
    /// What went wrong, or what the step saw.
    pub note: Option<String>,
    /// The lab PC's one-minute load average per CPU when the step ended,
    /// which a slow browser or performance step is read against. Absent
    /// where the lab PC has no `/proc/loadavg`, and in runs from before it
    /// was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lab_pc_load: Option<f64>,
}

/// A bundle being written.
pub struct Bundle {
    dir: PathBuf,
    pub record: RunRecord,
}

impl Bundle {
    /// Makes a new bundle in `store` for the run `record` describes, in the
    /// date folder its id names, and writes its run.json.
    pub fn create(store: &Path, record: RunRecord) -> Result<Bundle, String> {
        let dir = crate::store::bundle_dir(store, &record.id);
        fs::create_dir_all(&dir)
            .map_err(|err| format!("making the bundle {}: {err}", dir.display()))?;
        let bundle = Bundle { dir, record };
        bundle.write_run()?;
        Ok(bundle)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// `logs/<machine>/`.
    pub fn logs(&self, machine: &str) -> PathBuf {
        self.dir.join("logs").join(machine)
    }

    /// `screenshots/<machine>/`.
    pub fn screenshots(&self, machine: &str) -> PathBuf {
        self.dir.join("screenshots").join(machine)
    }

    /// `path` relative to the bundle, as the JSON names files.
    pub fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.dir).unwrap_or(path).display().to_string()
    }

    pub fn write_run(&self) -> Result<(), String> {
        write_json(&self.dir.join("run.json"), &self.record)
    }

    pub fn write_results(&self, results: &[ResultRecord]) -> Result<(), String> {
        let file =
            ResultsFile { schema: SCHEMA, run: self.record.id.clone(), results: results.to_vec() };
        write_json(&self.dir.join("results.json"), &file)
    }
}

/// Writes `value` as pretty JSON, through a temporary file so a reader
/// never sees half a file.
fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let mut text = serde_json::to_string_pretty(value).map_err(|err| err.to_string())?;
    text.push('\n');
    let partial = path.with_extension("json.partial");
    fs::write(&partial, text)
        .and_then(|()| fs::rename(&partial, path))
        .map_err(|err| format!("writing {}: {err}", path.display()))
}

/// A new run id: the start time and four random hex digits, so two runs
/// started in the same second still differ.
pub fn new_run_id(started: Utc) -> String {
    let random = RandomState::new().build_hasher().finish();
    format!("{}-{:04x}", started.compact(), random & 0xffff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::KitPackage;
    use crate::testing::TempDir;

    #[test]
    fn writes_run_json_where_lab_results_keeps_runs() {
        let store = TempDir::new("bundle");
        let started = Utc::from_seconds(1_794_065_412);
        let id = new_run_id(started);
        assert!(id.starts_with("20261107-153012-") && id.len() == 20, "{id}");
        let record = RunRecord {
            schema: SCHEMA,
            id: id.clone(),
            harness: "dukovo-lab 0.1.0".into(),
            started: started.rfc3339(),
            ended: None,
            build: Some("0.13.0 fd2a9e8".into()),
            image: "out/lab/dukovo.img".into(),
            machines: vec![],
            pools: Vec::new(),
            tests: vec!["boot/reaches-ready".into()],
            preset: None,
            schedule: None,
            summary: None,
            stopped: false,
            resumes: None,
            options: None,
            linux_kit: None,
            named_kits: BTreeMap::new(),
        };
        let bundle = Bundle::create(store.path(), record.clone()).unwrap();
        let path = store.path().join("runs/2026-11-07").join(&id).join("run.json");
        assert_eq!(bundle.dir(), path.parent().unwrap());
        let read: RunRecord = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(read, record);
        assert_eq!(
            bundle.relative(&bundle.logs("qemu").join("serial-1.log")),
            "logs/qemu/serial-1.log"
        );
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("linux_kit"), "a run without a kit has no key for it: {text}");
    }

    #[test]
    fn run_json_keeps_the_kit_a_run_was_given_with_or_without_its_about() {
        let store = TempDir::new("bundle-kit");
        let record = |id: &str, about| RunRecord {
            schema: SCHEMA,
            id: id.into(),
            harness: "dukovo-lab 0.1.0".into(),
            started: Utc::from_seconds(1_794_065_412).rfc3339(),
            ended: None,
            build: None,
            image: "out/lab/dukovo.img".into(),
            machines: vec![],
            pools: Vec::new(),
            tests: vec![],
            preset: None,
            schedule: None,
            summary: None,
            stopped: false,
            resumes: None,
            options: None,
            linux_kit: Some(LinuxKitRecord { id: "c0ffee".into(), about }),
            named_kits: BTreeMap::new(),
        };
        let about = KitAbout {
            distribution: "Ubuntu 26.04 LTS".into(),
            kernel: "7.0.0-48-generic".into(),
            packages: vec![KitPackage { name: "linux-image.deb".into(), sha256: "ab".repeat(32) }],
        };
        for (id, about) in [("20261107-153012-0001", Some(about)), ("20261107-153012-0002", None)] {
            let record = record(id, about);
            let bundle = Bundle::create(store.path(), record.clone()).unwrap();
            let text = fs::read_to_string(bundle.dir().join("run.json")).unwrap();
            let read: RunRecord = serde_json::from_str(&text).unwrap();
            assert_eq!(read, record);
            let json: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(json["linux_kit"]["id"], "c0ffee");
            // A kit without an about says so with null, not by leaving the key out.
            assert_eq!(
                json["linux_kit"]["about"].is_null(),
                record.linux_kit.unwrap().about.is_none()
            );
            assert!(!text.contains("named_kits"), "{text}");
        }

        let mut named = record("20261107-153012-0003", None);
        named.named_kits =
            [("desktop".into(), LinuxKitRecord { id: "decaf".into(), about: None })].into();
        let bundle = Bundle::create(store.path(), named.clone()).unwrap();
        let text = fs::read_to_string(bundle.dir().join("run.json")).unwrap();
        assert_eq!(serde_json::from_str::<RunRecord>(&text).unwrap(), named);
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["named_kits"]["desktop"]["id"], "decaf");
    }
}
