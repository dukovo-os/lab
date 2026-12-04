// SPDX-FileCopyrightText: 2026 The Dukovo contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! What the drivers of real machines share: the lab PC's side of a net
//! boot (amt.rs and plug.rs differ in how they power the machine on and
//! where its console comes from, not in how a fresh boot is written),
//! the SSH target, and the checks of `dukovo-lab machines check` that
//! concern the lab PC alone.
//!
//! A driver's log (`logs/<machine>/amt.log`, `plug.log`, `redfish.log`) is made here: it
//! holds the driver's own lines and each request the net-boot server
//! saw. When a fresh boot fails with no request for the kernel, the log
//! says so, and docs/real-machines.md lists what to look at.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::net::IpAddr;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::Setup;
use crate::bench::Kit;
use crate::netboot::{self, Image, Offer, Outcome, Server};
use crate::ssh;
use crate::stop::Stop;

/// The longest a fresh boot's net boot and write may take: the firmware
/// starting twice, the writer's kernel loading, and a few hundred
/// megabytes written and read back.
pub const WRITE_TIME: Duration = Duration::from_secs(4 * 60);

/// The port the machine's SSH server listens on.
const SSH_PORT: u16 = 22;

/// What a machine file says about the lab network, which a real machine's
/// net boot and checks need.
pub struct LabSide<'a> {
    /// The lab PC's address on the lab network.
    pub lab_address: &'a str,
    pub boot_port: u16,
    pub tftp: &'a Path,
    /// The MAC address of the machine's card on the lab network.
    pub mac: &'a str,
    /// The writer's kit folder.
    pub writer: &'a Path,
}

impl LabSide<'_> {
    /// The lab PC's address, parsed.
    pub fn lab_ip(&self) -> Result<IpAddr, String> {
        self.lab_address
            .parse()
            .map_err(|_| format!("the lab address {} is not an address", self.lab_address))
    }
}

/// A driver's log file, whose lines begin with the seconds since the
/// driver began. Clones write to the same file, each line whole, as the
/// Serial-over-LAN reader of an AMT machine does from its own thread.
#[derive(Clone)]
pub struct DriverLog {
    file: Arc<Mutex<File>>,
    started: Instant,
}

impl DriverLog {
    /// Opens the log at `path`, adding to what it holds; the driver
    /// begins now.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be opened.
    pub fn open(path: &Path) -> Result<DriverLog, String> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|err| format!("making {}: {err}", path.display()))?;
        Ok(DriverLog { file: Arc::new(Mutex::new(file)), started: Instant::now() })
    }

    /// Writes `line`, after the seconds since the driver began.
    pub fn note(&self, line: &str) {
        let at = self.started.elapsed().as_secs_f64();
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        // A log that cannot be written must not fail the boot it describes.
        let _ = writeln!(file, "{at:9.1}s {line}");
    }
}

/// The lab PC's side of a real machine's net boots: the server that hands
/// out the writer or the Linux twin, the boot script the machine's
/// network GRUB reads, and the image under test.
pub struct NetBoot {
    server: Server,
    /// Where this machine's boot script goes in the TFTP folder.
    script: PathBuf,
    /// The writer's kit.
    pub writer: Kit,
    /// Whether the machine starts with Secure Boot on: its GRUB is
    /// Ubuntu's signed one, and its writer's kernel is the signed one.
    secure_boot: bool,
    /// The image under test, read once, on the first fresh boot.
    image: Option<Arc<Image>>,
    /// Whether the writer put the image on the disk, and no writer has
    /// begun since: the boot script between boots is then the disk's.
    written: bool,
    /// Whether the machine gets the disk's boot script between boots
    /// (docs/net-boot.md): all but a plug machine do.
    disk_script: bool,
    log: DriverLog,
    /// A second place for what the net-boot server saw, as lines of their
    /// own: the writer's log, on a machine whose writer has no console.
    event_copy: Option<File>,
}

impl NetBoot {
    /// Reads the writer's kit, starts the net-boot server and opens the
    /// driver's log at `log`. A machine with `secure_boot` gets the kit's
    /// signed kernel in place of its kernel.
    ///
    /// # Errors
    ///
    /// Fails when the kit is missing, or has no signed kernel for a
    /// machine that needs one, the server cannot listen, or the log
    /// cannot be made.
    pub fn start(side: &LabSide<'_>, secure_boot: bool, log: &Path) -> Result<NetBoot, String> {
        let mut writer = Kit::read(side.writer).map_err(|err| {
            format!("{err} (the writer's kit; `ob lab` installs it in {})", side.writer.display())
        })?;
        if secure_boot {
            writer.kernel = writer.signed_kernel.take().ok_or_else(|| {
                format!(
                    "the writer's kit in {} has no signed_kernel, and this machine starts with \
                     Secure Boot on, whose shim refuses an unsigned kernel; `ob lab` installs the \
                     signed one once a machine file says secure_boot = true",
                    side.writer.display()
                )
            })?;
        }
        let server = Server::start(side.lab_ip()?, side.boot_port)?;
        Ok(NetBoot {
            server,
            script: netboot::script_path(side.tftp, side.mac),
            writer,
            secure_boot,
            image: None,
            written: false,
            disk_script: true,
            log: DriverLog::open(log)?,
            event_copy: None,
        })
    }

    /// Writes a line to the driver's log, with the seconds since the
    /// driver began.
    pub fn note(&mut self, line: &str) {
        self.log.note(line);
    }

    /// The driver's log, for a reader that notes from a thread of its own.
    pub fn log(&self) -> DriverLog {
        self.log.clone()
    }

    /// The ports the net-boot server listens on, for a line in the log.
    pub fn ports(&self) -> String {
        let ports: Vec<String> =
            self.server.addresses().iter().map(|address| address.port().to_string()).collect();
        ports.join(", ")
    }

    /// Where the boot script is written.
    pub fn script(&self) -> &Path {
        &self.script
    }

    /// Also writes what the net-boot server saw to `file`, one line each,
    /// from now on; none stops it.
    pub fn copy_events_to(&mut self, file: Option<File>) {
        self.event_copy = file;
    }

    /// Writes what the net-boot server did to the log.
    pub fn note_server(&mut self) {
        for event in self.server.take_events() {
            self.note(&format!("net boot: {event}"));
            if let Some(copy) = &mut self.event_copy {
                // As in `note`: the copy is for reading, not for the boot.
                let _ = writeln!(copy, "{event}");
            }
        }
    }

    /// Writes the boot script that has the machine's network GRUB load
    /// what `offer` hands out, with `cmdline` (`{base}` in it is the
    /// boot's URL), for the next boot from the network.
    ///
    /// # Errors
    ///
    /// Fails when the script cannot be written.
    pub fn begin(&mut self, what: &str, offer: Offer, cmdline: &str) -> Result<(), String> {
        if matches!(offer, Offer::Writer { .. }) {
            self.written = false;
        }
        let base = self.server.offer(offer)?;
        let cmdline = cmdline.replace("{base}", &base);
        netboot::write_script(
            &self.script,
            &netboot::grub_script(what, &base, &cmdline, self.secure_boot),
        )?;
        self.note(&format!("net boot: {what}, boot script {}", self.script.display()));
        Ok(())
    }

    /// Ends a net boot: its script and offer go, so a later boot from the
    /// network goes on to the disk.
    pub fn finish(&mut self) {
        self.rest();
        self.server.withdraw();
        self.note_server();
    }

    /// Leaves the boot script as it is between boots: the disk's once the
    /// writer has put the image on it, none otherwise.
    fn rest(&self) {
        let rest = self
            .image
            .as_deref()
            .filter(|_| self.written && self.disk_script)
            .and_then(netboot::disk_script);
        netboot::rest_script(&self.script, rest.as_deref());
    }

    /// Keeps no boot script between boots, for a machine whose firmware
    /// comes to the network on every boot and goes on to its disk when
    /// the network GRUB leaves.
    pub fn without_disk_script(&mut self) {
        self.disk_script = false;
    }

    /// The image under test, read the first time it is wanted.
    ///
    /// # Errors
    ///
    /// Fails when the image cannot be read.
    pub fn image(&mut self, path: &Path) -> Result<Arc<Image>, String> {
        if let Some(image) = &self.image {
            return Ok(Arc::clone(image));
        }
        let started = Instant::now();
        let image = Arc::new(Image::scan(path)?);
        self.note(&format!(
            "image {}: {} bytes, {} of data in {} runs, SHA-256 {}, read in {:.1}s",
            path.display(),
            image.size,
            image.data_bytes(),
            image.extents.len(),
            image.sha256,
            started.elapsed().as_secs_f64()
        ));
        self.image = Some(Arc::clone(&image));
        Ok(image)
    }

    /// Waits until the writer says it wrote the image and the hash was
    /// right, for up to `limit`: [`WRITE_TIME`] on a machine that starts
    /// quickly.
    ///
    /// # Errors
    ///
    /// Fails with the writer's own reason when it failed, and when the run
    /// is stopped or the time is up.
    pub fn await_writer(&mut self, stop: &Stop, limit: Duration) -> Result<(), String> {
        let deadline = Instant::now() + limit;
        loop {
            self.note_server();
            match self.server.outcome() {
                Some(Outcome::Written) => {
                    self.written = true;
                    return Ok(());
                }
                Some(Outcome::Failed(why)) => return Err(why),
                None => {}
            }
            if stop.requested() {
                return Err("the run was stopped".into());
            }
            if Instant::now() >= deadline {
                let minutes = limit.as_secs() / 60;
                return Err(if self.server.loaded() {
                    format!("the writer did not finish within {minutes} minutes")
                } else {
                    format!(
                        "the machine did not load the writer within {minutes} minutes: no \
                         request for its kernel came, so its firmware or the network GRUB may \
                         have gone on to the disk"
                    )
                });
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

impl Drop for NetBoot {
    fn drop(&mut self) {
        // The disk's script stays after the run: the machine's next boot
        // from the network, by its own boot order or by hand, starts the
        // disk.
        self.rest();
    }
}

/// A kit's kernel command line with the machine's console in place of
/// the kit's own. Kits name `console=ttyS0`, as QEMU's machines have it,
/// and Linux keeps the options of a console's first mention: a later
/// `console=ttyS0,115200` would leave the port at its default 9600 baud,
/// which the lab reads at 115200 as a run of zero bytes.
pub fn with_console(cmdline: &str, console: &str) -> String {
    let mut words: Vec<&str> =
        cmdline.split_whitespace().filter(|word| !word.starts_with("console=")).collect();
    let console = format!("console={console}");
    words.push(&console);
    words.join(" ")
}

/// Waits for the Linux twin booted from `kit` to print its done line on
/// the console logged in `log`, and gives what it printed.
///
/// # Errors
///
/// Fails at `deadline`, naming the log, and when the run is stopped.
pub fn await_twin(kit: &Kit, log: &Path, deadline: Instant, stop: &Stop) -> Result<String, String> {
    loop {
        let text = crate::serial::read_log(log);
        if text.contains(&kit.done) {
            return Ok(text);
        }
        if stop.requested() {
            return Err("the run was stopped".into());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "Linux did not print \"{}\" before the test's time limit; its console is in {}",
                kit.done,
                log.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Says that a person does `what` on a real machine, which `driver`
/// cannot.
pub fn persons_job(driver: &str, what: &str) -> String {
    format!(
        "the {driver} driver cannot {what}; a person does it on a real machine (\"person\" in \
         the machine file's [controls])"
    )
}

/// Where and how to run a command on the machine at `address` over SSH.
///
/// # Errors
///
/// Fails when the lab has no key.
pub fn ssh_target(setup: &Setup, address: &str, boot: u32) -> Result<ssh::Target, String> {
    let key = setup
        .key
        .clone()
        .ok_or("the lab has no key: run `dukovo-lab key`, then build the image again")?;
    Ok(ssh::Target {
        host: address.to_string(),
        port: SSH_PORT,
        user: ssh::LAB_ACCOUNT.into(),
        key,
        known_hosts: setup.work.join(format!("known_hosts-{boot}")),
        scratch: setup.work.join("ssh-output"),
    })
}

/// Reads a management controller's password from its file, which only
/// this user may read. `owner` names the controller in messages, and `key`
/// the machine file's key that names the file.
///
/// # Errors
///
/// Fails when the file cannot be read, other users can read it, or it
/// holds anything but one line.
pub fn read_password(path: &Path, owner: &str, key: &str) -> Result<String, String> {
    let meta = fs::metadata(path)
        .map_err(|err| format!("{owner}'s password file {}: {err} ({key})", path.display()))?;
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "{owner}'s password file {} can be read by other users: `chmod 600 {}`",
            path.display(),
            path.display()
        ));
    }
    let text = fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
    let password = text.trim_end_matches(['\n', '\r']);
    if password.is_empty() || password.contains('\n') {
        return Err(format!("{} must hold {owner}'s password alone, on one line", path.display()));
    }
    Ok(password.to_string())
}

/// Runs `command` with `input` on its standard input and gives what it
/// printed, killing it after `limit`.
///
/// # Errors
///
/// Fails when the program is not there, cannot start, or does not end
/// within `limit`.
pub fn run_bounded(command: &mut Command, input: &[u8], limit: Duration) -> Result<Output, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| match err.kind() {
            ErrorKind::NotFound => format!("{program} is not installed on the lab PC"),
            _ => format!("starting {program}: {err}"),
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        // A program that ends without reading its input is judged by its status.
        let _ = stdin.write_all(input);
    }
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                // Killed and reaped below, so the wait cannot block.
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{program} did not end within {} s", limit.as_secs()));
            }
            Err(err) => return Err(format!("waiting for {program}: {err}")),
        }
    }
    child.wait_with_output().map_err(|err| format!("reading {program}'s output: {err}"))
}

/// How one of `machines check`'s checks came out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Ok,
    /// Worth knowing, but runs go ahead.
    Note,
    /// Runs on the machine will not work until it is put right.
    Problem,
}

/// One of `machines check`'s checks.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Check {
    pub check: &'static str,
    pub verdict: Verdict,
    pub detail: String,
}

/// A check that found a problem.
pub fn problem(detail: String) -> (Verdict, String) {
    (Verdict::Problem, detail)
}

/// A check's result as a [`Check`].
pub fn found(check: &'static str, result: Result<String, (Verdict, String)>) -> Check {
    let (verdict, detail) = match result {
        Ok(detail) => (Verdict::Ok, detail),
        Err((verdict, detail)) => (verdict, detail),
    };
    Check { check, verdict, detail }
}

/// The checks of the signed chain a machine with `secure_boot = true`
/// starts from: Ubuntu's shim and network GRUB, the configuration the
/// GRUB reads, and the signed kernel in the writer's kit.
pub fn check_secure_chain(side: &LabSide<'_>) -> Vec<Check> {
    let mut checks = Vec::new();
    for (check, file) in [
        ("signed shim", netboot::SECURE_SHIM_FILE),
        ("signed grub", netboot::SECURE_GRUB_FILE),
        ("signed grub config", netboot::SECURE_GRUB_CONFIG),
    ] {
        let path = side.tftp.join(file);
        checks.push(found(
            check,
            if path.is_file() {
                Ok(format!("{} is there", path.display()))
            } else {
                Err(problem(format!(
                    "{} is missing: `ob lab` puts it there for machines with secure_boot = true",
                    path.display()
                )))
            },
        ));
    }
    checks.push(found(
        "signed writer kernel",
        match Kit::read(side.writer) {
            Ok(kit) if kit.signed_kernel.is_some() => {
                Ok(format!("the writer's kit in {} has a signed kernel", side.writer.display()))
            }
            Ok(_) => Err(problem(format!(
                "the writer's kit in {} has no signed_kernel: `ob lab` installs it",
                side.writer.display()
            ))),
            Err(err) => Err(problem(format!("{err}: `ob lab` installs it"))),
        },
    ));
    checks
}

/// The checks of what the lab PC itself needs for a real machine: its
/// address on the lab network, the net-boot server's ports, the TFTP
/// folder and network GRUB, the writer's kit and the lab key.
pub fn check_lab_side(side: &LabSide<'_>, key: Option<&Path>) -> Vec<Check> {
    let lab = side.lab_address;
    let mut checks = vec![found(
        "lab network",
        std::net::TcpListener::bind((lab, 0))
            .map(|_| format!("this PC has {lab}, the lab address"))
            .map_err(|err| {
                problem(format!(
                    "this PC does not have {lab} ({err}): give the lab card that address"
                ))
            }),
    )];
    checks.push(found(
        "boot port",
        netboot::ports(side.boot_port).map_err(problem).and_then(|ports| {
            ports.iter().try_for_each(|&port| {
                std::net::TcpListener::bind((lab, port)).map(drop).map_err(|err| {
                    (Verdict::Note, format!("port {port} is in use ({err}): by a run going now?"))
                })
            })?;
            Ok(format!(
                "ports {} to {} are free for the net-boot server",
                ports[0],
                ports[ports.len() - 1]
            ))
        }),
    ));
    let script = netboot::script_path(side.tftp, side.mac);
    checks.push(found(
        "tftp",
        netboot::write_script(&script.with_extension("check"), "# dukovo-lab machines check\n")
            .map(|()| {
                let _ = fs::remove_file(script.with_extension("check"));
                format!("boot scripts can be written in {}", side.tftp.display())
            })
            .map_err(problem),
    ));
    let grub = side.tftp.join(netboot::GRUB_FILE);
    checks.push(found(
        "network grub",
        if grub.is_file() {
            Ok(format!("{} is there", grub.display()))
        } else {
            Err(problem(format!("{} is missing: `ob lab` puts it there", grub.display())))
        },
    ));
    checks.push(found(
        "writer",
        Kit::read(side.writer)
            .map(|_| format!("the writer's kit is in {}", side.writer.display()))
            .map_err(|err| problem(format!("{err}: `ob lab` installs it"))),
    ));
    checks.push(found(
        "lab key",
        match key {
            Some(key) if key.is_file() => Ok("the lab has its key".into()),
            _ => Err(problem("the lab has no key: run `dukovo-lab key`".into())),
        },
    ));
    checks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn side<'a>(dir: &'a TempDir, tftp: &'a Path, writer: &'a Path) -> LabSide<'a> {
        let _ = dir;
        LabSide { lab_address: "127.0.0.1", boot_port: 0, tftp, mac: "AA:BB:CC:00:11:22", writer }
    }

    fn kit(dir: &TempDir, signed: bool) {
        dir.write("writer/vmlinuz", "KERNEL");
        dir.write("writer/vmlinuz-signed", "SIGNED");
        dir.write("writer/initrd", "INITRD");
        let signed = if signed { "signed_kernel = \"vmlinuz-signed\"\n" } else { "" };
        dir.write(
            "writer/kit.toml",
            &format!(
                "kernel = \"vmlinuz\"\n{signed}initrd = \"initrd\"\n\
                 cmdline = \"console=ttyS0\"\ndone = \"done\"\n"
            ),
        );
    }

    #[test]
    fn a_secure_boot_machine_boots_the_kit_s_signed_kernel_and_a_plain_one_its_kernel() {
        let dir = TempDir::new("real-signed-kernel");
        kit(&dir, true);
        let (tftp, writer) = (dir.path().join("tftp"), dir.path().join("writer"));
        let log = dir.path().join("net.log");
        let plain = NetBoot::start(&side(&dir, &tftp, &writer), false, &log).unwrap();
        assert_eq!(plain.writer.kernel, writer.join("vmlinuz"));
        let secure = NetBoot::start(&side(&dir, &tftp, &writer), true, &log).unwrap();
        assert_eq!(secure.writer.kernel, writer.join("vmlinuz-signed"));
    }

    #[test]
    fn a_kit_without_a_signed_kernel_is_refused_for_a_secure_boot_machine_and_says_what_to_do() {
        let dir = TempDir::new("real-no-signed-kernel");
        kit(&dir, false);
        let (tftp, writer) = (dir.path().join("tftp"), dir.path().join("writer"));
        let log = dir.path().join("net.log");
        assert!(NetBoot::start(&side(&dir, &tftp, &writer), false, &log).is_ok());
        let Err(err) = NetBoot::start(&side(&dir, &tftp, &writer), true, &log) else {
            panic!("an unsigned kit should not start a secure boot machine");
        };
        assert!(
            err.contains("has no signed_kernel") && err.contains("secure_boot = true"),
            "{err}"
        );
    }

    #[test]
    fn a_secure_boot_machine_gets_a_script_the_signed_grub_can_run() {
        let dir = TempDir::new("real-signed-script");
        kit(&dir, true);
        let (tftp, writer) = (dir.path().join("tftp"), dir.path().join("writer"));
        let log = dir.path().join("net.log");
        let mut secure = NetBoot::start(&side(&dir, &tftp, &writer), true, &log).unwrap();
        let offer = Offer::Twin { kit: secure.writer.clone() };
        secure.begin("the writer", offer, "console=ttyS0").unwrap();
        let script = fs::read_to_string(secure.script()).unwrap();
        assert!(!script.contains("insmod") && script.contains("/kernel console=ttyS0\n"));
        let mut plain = NetBoot::start(&side(&dir, &tftp, &writer), false, &log).unwrap();
        let offer = Offer::Twin { kit: plain.writer.clone() };
        plain.begin("the writer", offer, "console=ttyS0").unwrap();
        assert!(fs::read_to_string(plain.script()).unwrap().contains("insmod http\n"));
    }

    #[test]
    fn the_secure_chain_check_names_each_missing_file_and_the_kit_s_signed_kernel() {
        let dir = TempDir::new("real-secure-check");
        kit(&dir, false);
        let (tftp, writer) = (dir.path().join("tftp"), dir.path().join("writer"));
        let checks = check_secure_chain(&side(&dir, &tftp, &writer));
        let words: Vec<&str> = checks.iter().map(|check| check.check).collect();
        assert_eq!(
            words,
            ["signed shim", "signed grub", "signed grub config", "signed writer kernel"]
        );
        assert!(checks.iter().all(|check| check.verdict == Verdict::Problem), "{checks:?}");
        assert!(checks[0].detail.contains("dukovo-lab/secure/shimx64.efi is missing"));
        assert!(checks[2].detail.contains("grub/grub.cfg is missing"));
        for file in
            [netboot::SECURE_SHIM_FILE, netboot::SECURE_GRUB_FILE, netboot::SECURE_GRUB_CONFIG]
        {
            dir.write(&format!("tftp/{file}"), "signed");
        }
        kit(&dir, true);
        let checks = check_secure_chain(&side(&dir, &tftp, &writer));
        assert!(checks.iter().all(|check| check.verdict == Verdict::Ok), "{checks:?}");
    }
}
