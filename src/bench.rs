// SPDX-FileCopyrightText: 2026 The Dukovo contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Performance tests: Dukovo's numbers held to Linux's.
//!
//! A `bench` step runs a benchmark program on the machine under test and
//! reads the lines it prints in the format of Dukovo's benchmark programs
//! and `ob bench`:
//!
//! ```text
//! BENCH name=<row> ns=<nanoseconds per operation> iterations=<count>
//! ```
//!
//! Linux's numbers come from the machine's Linux twin: Linux booted from a
//! kit, on a machine set up the same way, whose first program runs the same
//! benchmarks built for Linux and prints the same lines on the serial
//! console, then a line that says it is done. `ob lab` builds the kit from
//! the Linux kernel `ob bench` holds Dukovo to (Dukovo's ADR 0290), so the
//! lab and CI measure against the same Linux. A test's `kit` picks another
//! kit of the run's `--kit`. The twin boots once per run on each machine
//! for each kit; its numbers serve every bench step after that uses the kit,
//! each row the median of the machine's latest twin boots (see twins.rs).
//!
//! Each row the step names passes when Dukovo takes at most `limit` times
//! Linux's time per operation: 1.00 by default, parity, the bar every row
//! of `ob bench` is held to.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::units::parse_duration;

/// The file in a kit's folder that describes it.
pub const KIT_FILE: &str = "kit.toml";

/// Linux to measure against: a kernel and an initramfs whose first
/// program runs the benchmarks and prints their lines.
#[derive(Clone, Debug, PartialEq)]
pub struct Kit {
    /// The kernel, booted directly by the driver.
    pub kernel: PathBuf,
    /// The same kernel as Ubuntu signs it, for a machine that starts with
    /// Secure Boot on: shim checks the signature before the network GRUB
    /// starts the kernel. Only the writer's kit has one.
    pub signed_kernel: Option<PathBuf>,
    pub initrd: PathBuf,
    /// The kernel's command line, which must send its console to the
    /// first serial port.
    pub cmdline: String,
    /// What the serial console says once every benchmark has run.
    pub done: String,
    /// How long the kit's benchmarks take on the machine, which a test
    /// that measures the twin adds to its time limit: the benchmarks run
    /// on the test's clock but are the kit's time, not the test's. Zero
    /// when the kit says nothing.
    pub time: Duration,
    /// What the kit is made of, for a result that says which Linux it was
    /// measured against. Only a kit built from a pinned distribution
    /// kernel has it.
    pub about: Option<KitAbout>,
}

/// What a kit's Linux is: the distribution and kernel it was built from,
/// and the packages the kernel and its modules came out of.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KitAbout {
    /// The distribution and its release, such as `Ubuntu 26.04 LTS`.
    pub distribution: String,
    /// The kernel's release, as `uname -r` gives it.
    pub kernel: String,
    /// The packages, by file name, with the SHA-256 of each file.
    pub packages: Vec<KitPackage>,
}

/// A package a kit's kernel was taken from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KitPackage {
    /// The package file's name.
    pub name: String,
    /// The SHA-256 of the file, in 64 lowercase hexadecimal digits.
    pub sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KitFile {
    kernel: String,
    signed_kernel: Option<String>,
    initrd: String,
    cmdline: String,
    done: String,
    time: Option<String>,
    about: Option<KitAbout>,
}

impl Kit {
    /// Reads `dir/kit.toml`. Its `kernel` and `initrd` are files in `dir`.
    pub fn read(dir: &Path) -> Result<Kit, String> {
        let path = dir.join(KIT_FILE);
        let text = std::fs::read_to_string(&path)
            .map_err(|err| format!("reading the Linux kit {}: {err}", path.display()))?;
        let file: KitFile =
            toml::from_str(&text).map_err(|err| format!("{}: {err}", path.display()))?;
        let in_dir = |name: &str, what: &str| -> Result<PathBuf, String> {
            let file = dir.join(name);
            if name.is_empty() || name.contains('/') || !file.is_file() {
                return Err(format!(
                    "{}: its {what} is a file beside it, and {name:?} is not",
                    path.display()
                ));
            }
            Ok(file)
        };
        let time = match file.time.as_deref().map(parse_duration) {
            None => Duration::ZERO,
            Some(Ok(time)) if !time.is_zero() => time,
            Some(_) => {
                return Err(format!(
                    "{}: time is a length of time more than 0s, such as \"15m\"",
                    path.display()
                ));
            }
        };
        let kit = Kit {
            kernel: in_dir(&file.kernel, "kernel")?,
            signed_kernel: file
                .signed_kernel
                .as_deref()
                .map(|name| in_dir(name, "signed_kernel"))
                .transpose()?,
            initrd: in_dir(&file.initrd, "initrd")?,
            cmdline: file.cmdline,
            done: file.done,
            time,
            about: file.about,
        };
        if !kit.cmdline.contains("console=ttyS0") {
            return Err(format!(
                "{}: the kernel's command line needs console=ttyS0, for its numbers",
                path.display()
            ));
        }
        if kit.done.trim().is_empty() {
            return Err(format!("{}: done needs the text Linux prints at the end", path.display()));
        }
        if let Some(about) = &kit.about {
            check_about(about).map_err(|why| format!("{}: about: {why}", path.display()))?;
        }
        Ok(kit)
    }
}

/// Catches an `[about]` table that names no Linux: a result built on it
/// would say nothing a reader could check.
fn check_about(about: &KitAbout) -> Result<(), String> {
    if about.distribution.trim().is_empty() || about.kernel.trim().is_empty() {
        return Err("distribution and kernel need the text uname and the distribution give".into());
    }
    if about.packages.is_empty() {
        return Err("packages needs at least one package the kernel came out of".into());
    }
    for package in &about.packages {
        if package.name.trim().is_empty() {
            return Err("every package needs its file name".into());
        }
        let hex = package.sha256.len() == 64
            && package.sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !hex {
            return Err(format!(
                "the sha256 of {} is 64 lowercase hexadecimal digits",
                package.name
            ));
        }
    }
    Ok(())
}

/// The rows in a benchmark program's output, by name: nanoseconds per
/// operation. A row printed twice keeps its fastest, as `ob bench` does
/// across runs. Lines of anything else are left alone.
pub fn parse(text: &str) -> BTreeMap<String, f64> {
    let mut rows = BTreeMap::new();
    for (name, ns) in rows_of(text) {
        let best = rows.entry(name.to_string()).or_insert(ns);
        *best = best.min(ns);
    }
    rows
}

/// Each row line of a benchmark program's output, in order, as its name
/// and its nanoseconds per operation. A line that gives no name, or no
/// time above 0, is left out, as is every other line.
pub fn rows_of(text: &str) -> impl Iterator<Item = (&str, f64)> {
    text.lines().filter_map(|line| {
        let (_, fields) = line.split_once("BENCH ")?;
        let (mut name, mut ns) = (None, None);
        for field in fields.split_whitespace() {
            match field.split_once('=') {
                Some(("name", value)) if !value.is_empty() => name = Some(value),
                // A time is a finite number above 0: a ratio needs both.
                Some(("ns", value)) => {
                    ns = value.parse::<f64>().ok().filter(|ns| ns.is_finite() && *ns > 0.0);
                }
                _ => {}
            }
        }
        Some((name?, ns?))
    })
}

/// One row held to Linux's.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub name: String,
    pub dukovo_ns: f64,
    pub linux_ns: f64,
    pub limit: f64,
}

impl Row {
    /// Dukovo's time over Linux's: under 1 is faster.
    pub fn ratio(&self) -> f64 {
        self.dukovo_ns / self.linux_ns
    }

    pub fn passes(&self) -> bool {
        self.ratio() <= self.limit
    }
}

/// The rows `names` from both systems' numbers, or what is missing.
pub fn compare(
    names: &[String],
    limit: f64,
    dukovo: &BTreeMap<String, f64>,
    linux: &BTreeMap<String, f64>,
) -> Result<Vec<Row>, String> {
    let missing = |numbers: &BTreeMap<String, f64>| -> Vec<&str> {
        names.iter().filter(|name| !numbers.contains_key(*name)).map(String::as_str).collect()
    };
    let (on_dukovo, on_linux) = (missing(dukovo), missing(linux));
    if !on_dukovo.is_empty() {
        return Err(format!("Dukovo's output has no row {}", on_dukovo.join(", ")));
    }
    if !on_linux.is_empty() {
        return Err(format!("Linux's output has no row {}", on_linux.join(", ")));
    }
    Ok(names
        .iter()
        .map(|name| Row {
            name: name.clone(),
            dukovo_ns: dukovo[name],
            linux_ns: linux[name],
            limit,
        })
        .collect())
}

/// The clocks the two systems ran the CPUs at, in GHz, from their
/// `cpu_cycle` rows: nanoseconds per clock cycle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clocks {
    pub dukovo: f64,
    pub linux: f64,
}

/// How far apart the two clocks may be, as Dukovo's clock over Linux's,
/// before their times are not comparable: a turbo bin or a clock that was
/// not held shows as several percent, noise in one run as one or two.
const CLOCK_AGREEMENT: std::ops::RangeInclusive<f64> = 0.97..=1.03;

/// The two systems' clocks, or none when either lacks a `cpu_cycle` row
/// (a kit that predates the row).
pub fn clocks(dukovo: &BTreeMap<String, f64>, linux: &BTreeMap<String, f64>) -> Option<Clocks> {
    Some(Clocks { dukovo: 1.0 / dukovo.get("cpu_cycle")?, linux: 1.0 / linux.get("cpu_cycle")? })
}

impl Clocks {
    /// Whether the two ran the CPUs at the same clock, within a few percent.
    pub fn agree(&self) -> bool {
        CLOCK_AGREEMENT.contains(&(self.dukovo / self.linux))
    }

    /// The line that goes above the table.
    pub fn line(&self) -> String {
        format!("clock: Dukovo {:.2} GHz, Linux {:.2} GHz", self.dukovo, self.linux)
    }

    /// Why the step's times are not held to each other.
    pub fn disagreement(&self) -> String {
        format!(
            "the two systems ran the CPUs at different clocks, Dukovo at {:.2} GHz and Linux at \
             {:.2} GHz, so their times are not held to each other (Dukovo's ADR 0557)",
            self.dukovo, self.linux
        )
    }
}

/// The `BENCH` and `BENCHCOUNT` lines of a benchmark program's output,
/// under a heading, for a step's note: the bundle keeps every row the
/// program printed, the clock rows among them.
pub fn printed(text: &str) -> String {
    let lines: Vec<&str> =
        text.lines().map(str::trim).filter(|line| line.starts_with("BENCH")).collect();
    format!("Dukovo printed:\n{}", lines.join("\n"))
}

/// Whether a benchmark program ran to its end: `Err` says why not, in the
/// first line of a finding. The program's own last word (its error,
/// usually) goes in it, so each way of breaking is a finding of its own.
pub fn exited_cleanly(output: &crate::ssh::Output) -> Result<(), String> {
    match output.status {
        None => Err("it was still running at the test's time limit".into()),
        Some(0) => Ok(()),
        Some(status) => {
            let said = output
                .text
                .lines()
                .rev()
                .map(str::trim)
                .find(|line| !line.is_empty() && !line.starts_with("BENCH"))
                .unwrap_or("nothing");
            Err(format!("the benchmark program exited with status {status}: {said}"))
        }
    }
}

/// The note of a `measure` step, or why the step fails: the program must
/// exit 0 and print at least one row. The note is every `BENCH` line it
/// printed, under the clock line when both systems printed `cpu_cycle`.
/// Speed never fails it, and neither does a clock that differs: whoever
/// publishes the result decides what a different clock means for it.
pub fn kept(output: &crate::ssh::Output, linux: &BTreeMap<String, f64>) -> Result<String, String> {
    exited_cleanly(output)?;
    let dukovo = parse(&output.text);
    if dukovo.is_empty() {
        return Err("the benchmark program printed no BENCH row".into());
    }
    let printed = printed(&output.text);
    Ok(match clocks(&dukovo, linux) {
        Some(clocks) => format!("{}\n{printed}", clocks.line()),
        None => printed,
    })
}

/// The rows as a table for the log, a finding and the runner page.
pub fn table(rows: &[Row]) -> String {
    let width = rows.iter().map(|row| row.name.len()).max().unwrap_or(0).max(3);
    let mut out = format!(
        "{:<width$}  {:>12}  {:>12}  {:>6}  {:>5}\n",
        "row", "Dukovo", "Linux", "ratio", "limit"
    );
    for row in rows {
        let mark = if row.passes() { "" } else { "  over" };
        let _ = writeln!(
            out,
            "{:<width$}  {:>12}  {:>12}  {:>6.2}  {:>5.2}{mark}",
            row.name,
            show(row.dukovo_ns),
            show(row.linux_ns),
            row.ratio(),
            row.limit
        );
    }
    out
}

/// A time per operation as a person reads it.
pub fn show(ns: f64) -> String {
    if ns >= 1_000_000.0 {
        format!("{:.2} ms", ns / 1_000_000.0)
    } else if ns >= 10_000.0 {
        format!("{:.1} µs", ns / 1000.0)
    } else {
        format!("{ns:.0} ns")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kit_says_how_long_its_benchmarks_take() {
        let dir = crate::testing::TempDir::new("bench-kit-time");
        dir.write("kit/kernel", "KERNEL");
        dir.write("kit/initrd", "INITRD");
        let kit = |time: &str| {
            dir.write(
                "kit/kit.toml",
                &format!(
                    "kernel = \"kernel\"\ninitrd = \"initrd\"\ncmdline = \"console=ttyS0\"\n\
                     done = \"done\"\n{time}"
                ),
            );
            Kit::read(&dir.path().join("kit"))
        };
        assert_eq!(kit("").unwrap().time, Duration::ZERO);
        assert_eq!(kit("time = \"15m\"\n").unwrap().time, Duration::from_secs(900));
        let why = kit("time = \"soon\"\n").unwrap_err();
        assert!(why.contains("time is a length of time more than 0s"), "{why}");
        assert!(kit("time = \"0s\"\n").is_err());
    }

    #[test]
    fn reads_bench_lines_and_keeps_the_fastest() {
        let text = "boot noise\n\
                    BENCH name=posix_fork_wait ns=153856.4 iterations=2000\n\
                    BENCHCOUNT group=posix_fork_wait rounds=2000 switches=8\n\
                    [  3.1] BENCH name=posix_poll ns=1092 iterations=100000\n\
                    BENCH name=posix_fork_wait ns=150000 iterations=2000\n\
                    BENCH name=broken ns=nan iterations=1\n\
                    BENCH name=zero ns=0 iterations=1\n";
        let rows = parse(text);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows["posix_fork_wait"], 150000.0);
        assert_eq!(rows["posix_poll"], 1092.0);
    }

    #[test]
    fn holds_each_row_to_linux_and_names_what_is_missing() {
        let dukovo = parse("BENCH name=a ns=90 iterations=1\nBENCH name=b ns=120 iterations=1\n");
        let linux = parse("BENCH name=a ns=100 iterations=1\nBENCH name=b ns=100 iterations=1\n");
        let names = vec!["a".to_string(), "b".to_string()];
        let rows = compare(&names, 1.0, &dukovo, &linux).unwrap();
        assert!(rows[0].passes());
        assert!(!rows[1].passes());
        assert!((rows[1].ratio() - 1.2).abs() < 1e-9);
        let shown = table(&rows);
        assert!(shown.contains("b          120 ns        100 ns    1.20   1.00  over"), "{shown}");
        assert!(compare(&names, 1.25, &dukovo, &linux).unwrap().iter().all(Row::passes));

        let names = vec!["a".to_string(), "c".to_string()];
        assert_eq!(
            compare(&names, 1.0, &dukovo, &linux),
            Err("Dukovo's output has no row c".into())
        );
        let more = parse("BENCH name=c ns=1 iterations=1\n");
        assert_eq!(compare(&names, 1.0, &more, &linux), Err("Dukovo's output has no row a".into()));
    }

    #[test]
    fn the_clock_check_allows_three_percent_and_needs_both_rows() {
        let at = |dukovo: f64, linux: f64| {
            clocks(
                &parse(&format!("BENCH name=cpu_cycle ns={dukovo} iterations=1\n")),
                &parse(&format!("BENCH name=cpu_cycle ns={linux} iterations=1\n")),
            )
        };
        let equal = at(0.3135, 0.3135).unwrap();
        assert!(equal.agree());
        assert_eq!(equal.line(), "clock: Dukovo 3.19 GHz, Linux 3.19 GHz");
        // 2% apart in clock passes, 4% apart does not.
        assert!(at(1.0 / 1.02, 1.0).unwrap().agree());
        let apart = at(1.0 / 1.04, 1.0).unwrap();
        assert!(!apart.agree());
        assert_eq!(
            apart.disagreement(),
            "the two systems ran the CPUs at different clocks, Dukovo at 1.04 GHz and Linux at \
             1.00 GHz, so their times are not held to each other (Dukovo's ADR 0557)"
        );
        let other = parse("BENCH name=pipe ns=100 iterations=1\n");
        let cycle = parse("BENCH name=cpu_cycle ns=1 iterations=1\n");
        assert_eq!(clocks(&other, &cycle), None);
        assert_eq!(clocks(&cycle, &other), None);
    }

    #[test]
    fn a_note_keeps_the_bench_lines_the_program_printed() {
        let text = "starting\nBENCH name=a ns=1 iterations=2\n  BENCHCOUNT group=a rounds=2\nbye\n";
        assert_eq!(
            printed(text),
            "Dukovo printed:\nBENCH name=a ns=1 iterations=2\nBENCHCOUNT group=a rounds=2"
        );
    }

    fn output(status: Option<i32>, text: &str) -> crate::ssh::Output {
        crate::ssh::Output { status, text: text.into() }
    }

    #[test]
    fn a_measure_step_keeps_every_row_with_the_clock_line_first() {
        let linux = parse("BENCH name=cpu_cycle ns=0.3135 iterations=1\n");
        let text =
            "BENCH name=pipe ns=900 iterations=10\nBENCH name=cpu_cycle ns=0.3 iterations=1\n";
        // Dukovo is slower than Linux in every row and its clock is 4% off:
        // neither fails the step.
        let note = kept(&output(Some(0), text), &linux).unwrap();
        assert_eq!(
            note,
            "clock: Dukovo 3.33 GHz, Linux 3.19 GHz\nDukovo printed:\n\
             BENCH name=pipe ns=900 iterations=10\nBENCH name=cpu_cycle ns=0.3 iterations=1"
        );
        let none = BTreeMap::new();
        let note = kept(&output(Some(0), "BENCH name=pipe ns=900 iterations=10\n"), &none);
        assert_eq!(note.unwrap(), "Dukovo printed:\nBENCH name=pipe ns=900 iterations=10");
    }

    #[test]
    fn a_measure_step_fails_without_a_row_or_a_clean_exit() {
        let linux = BTreeMap::new();
        let row = "BENCH name=pipe ns=900 iterations=10\n";
        let why = kept(&output(Some(0), "starting\nbye\n"), &linux).unwrap_err();
        assert_eq!(why, "the benchmark program printed no BENCH row");
        let why = kept(&output(Some(3), &format!("{row}out of memory\n")), &linux).unwrap_err();
        assert_eq!(why, "the benchmark program exited with status 3: out of memory");
        let why = kept(&output(None, row), &linux).unwrap_err();
        assert_eq!(why, "it was still running at the test's time limit");
    }

    #[test]
    fn a_kit_is_its_file_and_the_two_files_beside_it() {
        let dir = crate::testing::TempDir::new("kit");
        dir.write("vmlinuz", "kernel");
        dir.write("initramfs.img", "initrd");
        let good = "kernel = \"vmlinuz\"\ninitrd = \"initramfs.img\"\n\
                    cmdline = \"console=ttyS0 panic=-1 quiet\"\ndone = \"linux-bench: done\"\n";
        dir.write(KIT_FILE, good);
        let kit = Kit::read(dir.path()).unwrap();
        assert_eq!(kit.kernel, dir.path().join("vmlinuz"));
        assert_eq!(kit.done, "linux-bench: done");

        for bad in [
            good.replace("vmlinuz", "../vmlinuz"),
            good.replace("vmlinuz", "missing"),
            good.replace("console=ttyS0 ", ""),
            good.replace("linux-bench: done", " "),
            format!("{good}extra = 1\n"),
        ] {
            dir.write(KIT_FILE, &bad);
            assert!(Kit::read(dir.path()).is_err(), "{bad}");
        }
        assert!(Kit::read(&dir.path().join("nowhere")).is_err());
    }

    #[test]
    fn a_kit_may_say_what_its_linux_is_made_of() {
        let dir = crate::testing::TempDir::new("kit-about");
        dir.write("vmlinuz", "kernel");
        dir.write("initramfs.img", "initrd");
        let sha = "ab".repeat(32);
        let about = format!(
            "[about]\ndistribution = \"Ubuntu 26.04 LTS\"\nkernel = \"7.0.0-48-generic\"\n\
             packages = [\n  {{ name = \"linux-image-7.0.0-48-generic_7.0.0-48.48_amd64.deb\", \
             sha256 = \"{sha}\" }},\n]\n"
        );
        let kit = |extra: &str| {
            dir.write(
                KIT_FILE,
                &format!(
                    "kernel = \"vmlinuz\"\ninitrd = \"initramfs.img\"\n\
                     cmdline = \"console=ttyS0\"\ndone = \"done\"\n{extra}"
                ),
            );
            Kit::read(dir.path())
        };
        assert_eq!(kit("").unwrap().about, None);
        let about_of = kit(&about).unwrap().about.unwrap();
        assert_eq!(about_of.distribution, "Ubuntu 26.04 LTS");
        assert_eq!(about_of.kernel, "7.0.0-48-generic");
        assert_eq!(
            about_of.packages,
            [KitPackage {
                name: "linux-image-7.0.0-48-generic_7.0.0-48.48_amd64.deb".into(),
                sha256: sha.clone(),
            }]
        );

        for (bad, complaint) in [
            (about.replace(&sha, &"AB".repeat(32)), "64 lowercase hexadecimal digits"),
            (about.replace(&sha, &"ab".repeat(31)), "64 lowercase hexadecimal digits"),
            (about.replace(&sha, &"xy".repeat(32)), "64 lowercase hexadecimal digits"),
            (
                about.replace("distribution = \"Ubuntu 26.04 LTS\"", "distribution = \" \""),
                "need the text",
            ),
            (about.replace("7.0.0-48-generic\"\npackages", "\"\npackages"), "need the text"),
            (
                "[about]\ndistribution = \"Ubuntu\"\nkernel = \"7.0\"\npackages = []\n".into(),
                "at least one package",
            ),
            ("[about]\ndistribution = \"Ubuntu\"\nkernel = \"7.0\"\n".into(), "missing field"),
            (format!("{about}\n[about.more]\nx = 1\n"), "about"),
            (about.replace("[about]", "[about]\nmaker = \"x\""), "unknown field"),
            (about.replace("{ name", "{ other = 1, name"), "unknown field"),
        ] {
            let err = kit(&bad).unwrap_err();
            assert!(err.contains(complaint), "{bad}: {err}");
        }
    }

    #[test]
    fn a_kit_may_name_a_signed_kernel_beside_its_kernel() {
        let dir = crate::testing::TempDir::new("kit-signed");
        dir.write("vmlinuz", "kernel");
        dir.write("vmlinuz-signed", "signed kernel");
        dir.write("initramfs.img", "initrd");
        let kit = |extra: &str| {
            dir.write(
                KIT_FILE,
                &format!(
                    "kernel = \"vmlinuz\"\ninitrd = \"initramfs.img\"\n\
                     cmdline = \"console=ttyS0\"\ndone = \"done\"\n{extra}"
                ),
            );
            Kit::read(dir.path())
        };
        assert_eq!(kit("").unwrap().signed_kernel, None);
        let signed = kit("signed_kernel = \"vmlinuz-signed\"\n").unwrap();
        assert_eq!(signed.signed_kernel, Some(dir.path().join("vmlinuz-signed")));
        assert_eq!(signed.kernel, dir.path().join("vmlinuz"));
        for bad in ["signed_kernel = \"missing\"\n", "signed_kernel = \"../vmlinuz\"\n"] {
            let err = kit(bad).unwrap_err();
            assert!(err.contains("its signed_kernel is a file beside it"), "{err}");
        }
    }

    #[test]
    fn shows_times_as_a_person_reads_them() {
        assert_eq!(show(1092.4), "1092 ns");
        assert_eq!(show(153_856.0), "153.9 µs");
        assert_eq!(show(2_188_725.0), "2.19 ms");
    }
}
