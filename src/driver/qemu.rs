// SPDX-FileCopyrightText: 2026 The Dukovo contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The QEMU machine driver: a virtual machine on the lab PC, controlled
//! through QMP.
//!
//! Each fresh boot gets a qcow2 overlay over the image under test, so the
//! image is never written and machines running side by side never share
//! writes. The guest's first serial port goes to `serial-<boot>.log` in
//! the bundle, and QEMU's own messages and command lines to
//! `qemu-<boot>.log` beside it: look there first when a machine will not
//! start. SSH reaches the guest through user-mode networking, forwarded
//! from a free port on 127.0.0.1, so nothing needs root and the guest is
//! reachable only from the lab PC.
//!
//! Every control maps to one QMP command: power to `system_powerdown`,
//! `system_reset` and `quit` (the cord), the network cable to `set_link`,
//! a USB stick to `blockdev-add` and `device_add usb-storage` on an xhci
//! controller, a memory card to `blockdev-change-medium` and `eject` on
//! a card reader (a `usb-storage` whose medium is removable for card
//! steps, or an `sd-card` in an `sdhci-pci` SD card reader for sd steps,
//! empty at boot, there only for a test with such steps), a disc to the
//! same on
//! an optical drive (an `ide-cd` on the q35 chipset's AHCI controller,
//! empty at boot, there only for a test with disc steps), a floppy disk
//! to the same on a floppy drive (a 3.5-inch 1.44 MB `floppy` on an
//! `isa-fdc` controller, empty at boot, there only for a test with floppy
//! steps; a write-protected disk goes in read-only), keys to
//! `send-key`, the pointer (a USB tablet) to `input-send-event`, the
//! screen to `screendump`.
//!
//! A music CD (a disc whose file is a cue sheet) goes in a drive of its
//! own beside the optical drive, as QEMU's drives hold no music CD: an
//! emulated USB CD drive that Dukovo's `ob disc-drive` serves over
//! usbredir to a `usb-redir` device on the xhci controller, which the
//! driver tells to put the disc in, take it out or press its button, a
//! line on its standard input each (Dukovo's ADR 0447). It is there on a
//! boot with an optical drive when the run was given `--ob`. A blank disc
//! goes in that drive too, as QEMU has no burner: it records the commands
//! a burner takes (Dukovo's ADR 0449).
//!
//! A test that asks for a virtual machine's devices has its boot give the
//! machine them: a QEMU guest agent channel (a `virtserialport` named
//! `org.qemu.guest_agent.0` on a `virtio-serial-pci`, its host end a
//! socket a host step reaches as `{guest-agent}`), and a blank disk on a
//! `virtio-scsi-pci` adapter, as Proxmox gives them.
//!
//! A test that asks for a CompactFlash card has its boot give the machine
//! a blank one: an `ide-cf` on a `piix3-ide` controller of its own, as
//! the q35 chipset has no parallel IDE. A card stays in for the boot, as
//! True IDE mode has no hot-plug.
//!
//! The lab PC is the guest's peer on QEMU's user network, where the guest
//! reaches the lab PC's loopback at 10.0.2.2 (`{peer}`); a guest's port
//! the lab PC's clients need is forwarded from a free port of the lab
//! PC's loopback with the monitor's `hostfwd_add`, for the rest of the
//! boot, at the same port after the cord is pulled and the machine is on
//! again.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;

use super::{ATTACKER_ON_SEGMENT, Driver, SEGMENT_PREFIX_LENGTH, Setup};
use crate::bench::Kit;
use crate::machines::{Control, DiskBus, Firmware, Kvm, QemuSettings};
use crate::qmp::Qmp;
use crate::redteam::RedteamKit;
use crate::screen::Image;
use crate::ssh;
use crate::suite::{BlankDisc, Button, Floppy, PowerAction, Reader, Stick};

/// The QEMU binary.
const QEMU: &str = "qemu-system-x86_64";

/// The network device's id, which `set_link` and `hostfwd_add` name.
const NETDEV: &str = "lab0";

/// The SD card reader of a test with sd steps, on PCI.
const SD_READER: &str = "sd-card-reader";

/// The card reader's drive, which a card goes in and comes out of.
const CARD_DRIVE: &str = "card-reader";

/// The optical drive's drive, which a disc goes in and comes out of.
const DISC_DRIVE: &str = "optical-drive";
/// The character device of the drive of music CDs, which `ob disc-drive`
/// connects to.
const MUSIC_DRIVE: &str = "music-drive";

/// The IDE controller a CompactFlash card is on, and the card's drive.
const CF_ADAPTER: &str = "cf-adapter";
const CF_DRIVE: &str = "cf-card";

/// The floppy drive's drive, which a floppy disk goes in and comes out of.
const FLOPPY_DRIVE: &str = "floppy-drive";

/// The lab PC's address on QEMU's user network, as the guest sees it.
const HOST_ON_USER_NET: &str = "10.0.2.2";

/// The private-network device's id on the machine under test and on the
/// attacker, joining the two over a QEMU socket link.
const SEGMENT: &str = "seg0";

/// Fixed MAC addresses on the private network, so each side is told apart.
const TARGET_MAC: &str = "52:54:00:4c:a1:01";
const ATTACKER_MAC: &str = "52:54:00:4c:a1:02";

/// The most of where QEMU's pointing devices point, on each axis
/// (INPUT_EVENT_ABS_MAX): the screen's right and bottom edges.
const ABS_MAX: usize = 0x7fff;

/// Where distributions install OVMF, as (code, variables) pairs; the same
/// list as `ob`'s.
const OVMF_PATHS: &[(&str, &str)] = &[
    // Debian and Ubuntu, including Linux Mint (4 MiB build, then 2 MiB)
    ("/usr/share/OVMF/OVMF_CODE_4M.fd", "/usr/share/OVMF/OVMF_VARS_4M.fd"),
    ("/usr/share/OVMF/OVMF_CODE.fd", "/usr/share/OVMF/OVMF_VARS.fd"),
    // Fedora
    ("/usr/share/edk2/ovmf/OVMF_CODE.fd", "/usr/share/edk2/ovmf/OVMF_VARS.fd"),
    // Arch Linux
    ("/usr/share/edk2/x64/OVMF_CODE.4m.fd", "/usr/share/edk2/x64/OVMF_VARS.4m.fd"),
    ("/usr/share/edk2-ovmf/x64/OVMF_CODE.fd", "/usr/share/edk2-ovmf/x64/OVMF_VARS.fd"),
];

/// Where distributions install OVMF's Secure Boot build, as (code,
/// variables) pairs. The variable store is the empty one, with no platform
/// key, so the firmware starts in setup mode, where `secureboot enroll`
/// writes the keys. The `.ms.fd` code of Debian and Ubuntu is the same
/// build as the `.secboot.fd` one; their `.ms.fd` stores hold Microsoft's
/// keys already and are not used.
const OVMF_SECURE_PATHS: &[(&str, &str)] = &[
    // Debian and Ubuntu, including Linux Mint (4 MiB build, then 2 MiB)
    ("/usr/share/OVMF/OVMF_CODE_4M.secboot.fd", "/usr/share/OVMF/OVMF_VARS_4M.fd"),
    ("/usr/share/OVMF/OVMF_CODE_4M.ms.fd", "/usr/share/OVMF/OVMF_VARS_4M.fd"),
    ("/usr/share/OVMF/OVMF_CODE.secboot.fd", "/usr/share/OVMF/OVMF_VARS.fd"),
    // Fedora
    ("/usr/share/edk2/ovmf/OVMF_CODE.secboot.fd", "/usr/share/edk2/ovmf/OVMF_VARS.fd"),
    // Arch Linux
    ("/usr/share/edk2/x64/OVMF_CODE.secboot.4m.fd", "/usr/share/edk2/x64/OVMF_VARS.4m.fd"),
];

/// What OVMF's Secure Boot build needs of the machine. It keeps its
/// variables in SMM, so the machine needs System Management Mode, and its
/// flash must refuse a write that does not come from SMM, or any program
/// could write the keys. S3 is off because that build cannot resume from
/// it. The same arguments the Dukovo boot tests give their Secure Boot
/// machines.
const SECURE_BOOT_OPTIONS: [&str; 6] = [
    "-machine",
    "smm=on",
    "-global",
    "driver=cfi.pflash01,property=secure,value=on",
    "-global",
    "ICH9-LPC.disable_s3=1",
];

/// The virtual size of each boot's disk. The image's own disk is about
/// 1 GiB with a 512 MiB root, too little for a test that installs a PHP
/// or PostgreSQL bundle or a website; the overlay is sparse, so the room
/// after the image costs nothing until the root grows into it
/// ([`Driver::grows_root`]). A disk this size must stay larger than any
/// image the lab builds, as an overlay cannot be smaller than its image.
const DISK_SIZE: &str = "8G";

/// How long a hard power-off may take before QEMU is killed.
const QUIT_TIME: Duration = Duration::from_secs(10);

/// One QEMU virtual machine.
pub struct Qemu {
    settings: QemuSettings,
    setup: Setup,
    kvm: bool,
    /// OVMF's code and the variable store copied for each boot.
    ovmf: Option<(PathBuf, PathBuf)>,
    /// Fresh boots so far: names this boot's disk, variables and logs.
    boot: u32,
    /// The QEMU process while the machine is on.
    running: Option<Running>,
    /// This boot's serial log.
    serial: PathBuf,
    /// The forwarded SSH port of this boot.
    ssh_port: u16,
    /// USB sticks plugged in so far, to name the next; and the one in now.
    sticks: u32,
    stick: Option<u32>,
    /// Memory cards put in so far, to name the next; the one in now; and
    /// the one taken out last, whose file is kept so that it can go back
    /// in holding what was written on it.
    cards: u32,
    card: Option<u32>,
    card_out: Option<u32>,
    /// The empty card reader the next fresh boot gives the machine, if
    /// any, set by [`Driver::want_card_reader`].
    want_card_reader: Option<Reader>,
    /// The disc in the optical drive now, and the one taken out last, to
    /// go back in. The guest never writes a disc of an image, so it is
    /// the test's own file, opened read-only; a blank disc is the drive
    /// of music CDs' own, which records.
    disc: Option<InDrive>,
    disc_out: Option<InDrive>,
    /// Whether the next fresh boot gives the machine an empty optical
    /// drive, set by [`Driver::want_disc_drive`].
    want_disc_drive: bool,
    /// Floppy disks put in so far, to name the next; the one in now; and
    /// the one taken out last, kept to go back in, as with cards. Each
    /// with whether it is write-protected.
    floppies: u32,
    floppy: Option<(u32, bool)>,
    floppy_out: Option<(u32, bool)>,
    /// Whether the next fresh boot gives the machine an empty floppy
    /// drive, set by [`Driver::want_floppy_drive`].
    want_floppy_drive: bool,
    /// The size of the blank CompactFlash card the next fresh boot gives
    /// the machine, if any, set by [`Driver::want_cf_card`]; and the file
    /// of this boot's card.
    want_cf_card: Option<u64>,
    cf_card: Option<PathBuf>,
    /// Whether the next fresh boot gives the machine a QEMU guest agent
    /// channel and a virtio SCSI adapter with a blank disk, set by
    /// [`Driver::want_hardware`]; and the file of this boot's SCSI disk.
    want_guest_agent: bool,
    want_virtio_scsi: bool,
    scsi_disk: Option<PathBuf>,
    /// The install stick this boot started from, while it is still in:
    /// its number and the overlay over the image it holds. It stays in
    /// across power cycles, as a real stick would, until it is pulled.
    boot_stick: Option<(u32, PathBuf)>,
    /// The install DVD this boot started from, while it is still in the
    /// optical drive: it stays in across power cycles, as a real disc
    /// would, until it is taken out.
    boot_disc: Option<PathBuf>,
    /// Whether the next fresh boot gives the machine a second network port
    /// on a private network for an attacker, set by [`Driver::want_attacker`].
    want_attacker: bool,
    /// Whether that attacker boots from the red-team kit, set by
    /// [`Driver::want_linux_attacker`].
    linux_attacker: bool,
    /// The port the machine's private-network port listens on this boot,
    /// which the attacker connects to; set only on an armed boot.
    segment_port: u16,
    /// The attacker machine while it is running, with its SSH port.
    attacker: Option<Attacker>,
    /// The guest's ports forwarded to the lab PC this boot, as (UDP,
    /// the guest's port) to the lab PC's port.
    forwards: BTreeMap<(bool, u16), u16>,
}

/// The attacker machine: a second QEMU on the private network.
struct Attacker {
    running: Running,
    ssh_port: u16,
}

/// A running QEMU and its QMP connection, and the `ob disc-drive` that
/// serves its drive of music CDs, if it has one.
struct Running {
    child: Child,
    qmp: Qmp,
    music: Option<MusicDrive>,
}

/// An `ob disc-drive`: an emulated USB CD drive, plugged into a machine
/// through its socket, told what to do a line at a time.
struct MusicDrive {
    child: Child,
    input: Option<ChildStdin>,
    /// What it answers: `locked yes` or `locked no`, to `locked`.
    output: BufReader<ChildStdout>,
}

impl MusicDrive {
    /// Starts `ob disc-drive` on `socket`, its messages to `log`.
    fn start(ob: &Path, socket: &Path, log: File) -> Result<MusicDrive, String> {
        let mut child = Command::new(ob)
            .arg("disc-drive")
            .arg(socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log)
            .spawn()
            .map_err(|err| format!("starting {} disc-drive: {err}", ob.display()))?;
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().ok_or("ob disc-drive has no output")?);
        Ok(MusicDrive { child, input, output })
    }

    /// Asks `line` of the drive.
    fn say(&mut self, line: &str) -> Result<(), String> {
        let input = self.input.as_mut().ok_or("the drive of music CDs was unplugged")?;
        writeln!(input, "{line}")
            .and_then(|()| input.flush())
            .map_err(|err| format!("telling the drive of music CDs to {line}: {err}"))
    }

    /// Whether the machine locked the disc in.
    fn locked(&mut self) -> Result<bool, String> {
        self.say("locked")?;
        let mut answer = String::new();
        self.output
            .read_line(&mut answer)
            .map_err(|err| format!("reading the drive of music CDs: {err}"))?;
        match answer.trim() {
            "locked yes" => Ok(true),
            "locked no" => Ok(false),
            other => Err(format!("the drive of music CDs answered {other:?} to locked")),
        }
    }
}

impl Drop for MusicDrive {
    /// Unplugs the drive: the end of its input ends it, or else it is
    /// killed a second later.
    fn drop(&mut self) {
        self.input = None;
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Whether the disc in `image` is a music CD: a cue sheet, which only the
/// drive of music CDs takes.
fn is_music(image: &Path) -> bool {
    image.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("cue"))
}

/// A disc in the optical drive, or taken out of it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum InDrive {
    /// A disc holding this image.
    Image(PathBuf),
    /// A blank disc of this kind, and what the machine burned on it.
    Blank(BlankDisc),
}

impl InDrive {
    /// Whether it goes in the drive of music CDs: a music CD, or a blank
    /// disc, which only that drive records (Dukovo's `ob disc-drive`).
    fn in_music_drive(&self) -> bool {
        match self {
            InDrive::Image(image) => is_music(image),
            InDrive::Blank(_) => true,
        }
    }

    /// It, in words.
    fn describe(&self) -> String {
        match self {
            InDrive::Image(image) => format!("a disc holding {}", image.display()),
            InDrive::Blank(disc) => format!("a {} put in blank", disc.name()),
        }
    }
}

impl Qemu {
    /// Checks that QEMU and, for UEFI, OVMF are installed, and makes the
    /// driver's folders. Starts nothing.
    pub fn new(settings: QemuSettings, setup: Setup) -> Result<Qemu, String> {
        Command::new(QEMU).arg("--version").output().map_err(|err| {
            format!(
                "{QEMU} will not start ({err}); install QEMU (Mint: apt install qemu-system-x86)"
            )
        })?;
        let kvm = match settings.kvm {
            Kvm::Off => false,
            Kvm::Auto => kvm_opens(),
            Kvm::On if kvm_opens() => true,
            Kvm::On => {
                return Err("the machine file asks for KVM, but /dev/kvm does not open".into());
            }
        };
        let ovmf = match settings.firmware {
            Firmware::Bios => None,
            Firmware::Uefi if setup.secure_boot => Some(find_ovmf_secure().ok_or(
                "Secure Boot machines need OVMF's Secure Boot build (Mint: apt install ovmf, which \
                 has OVMF_CODE_4M.secboot.fd), or set DUKOVO_LAB_OVMF_SECURE_CODE and \
                 DUKOVO_LAB_OVMF_SECURE_VARS to it and its build's empty variable store",
            )?),
            Firmware::Uefi => Some(find_ovmf().ok_or(
                "UEFI machines need OVMF (Mint: apt install ovmf), or set DUKOVO_LAB_OVMF_CODE and DUKOVO_LAB_OVMF_VARS",
            )?),
        };
        for folder in [&setup.logs, &setup.work, &setup.sockets] {
            fs::create_dir_all(folder)
                .map_err(|err| format!("making {}: {err}", folder.display()))?;
        }
        Ok(Qemu {
            settings,
            setup,
            kvm,
            ovmf,
            boot: 0,
            running: None,
            serial: PathBuf::new(),
            ssh_port: 0,
            sticks: 0,
            stick: None,
            cards: 0,
            card: None,
            card_out: None,
            want_card_reader: None,
            disc: None,
            disc_out: None,
            want_disc_drive: false,
            floppies: 0,
            floppy: None,
            floppy_out: None,
            want_floppy_drive: false,
            want_cf_card: None,
            cf_card: None,
            want_guest_agent: false,
            want_virtio_scsi: false,
            scsi_disk: None,
            boot_stick: None,
            boot_disc: None,
            want_attacker: false,
            linux_attacker: false,
            segment_port: 0,
            attacker: None,
            forwards: BTreeMap::new(),
        })
    }

    fn disk(&self) -> PathBuf {
        self.setup.work.join(format!("disk-{}.qcow2", self.boot))
    }

    fn variables(&self) -> PathBuf {
        self.setup.work.join(format!("vars-{}.fd", self.boot))
    }

    fn qemu_log(&self) -> PathBuf {
        self.setup.logs.join(format!("qemu-{}.log", self.boot))
    }

    fn qmp_socket(&self) -> PathBuf {
        self.setup.sockets.join("qmp.sock")
    }

    /// The socket the drive of music CDs plugs in through.
    fn music_socket(&self) -> PathBuf {
        self.setup.sockets.join("music.sock")
    }

    /// The host end of the guest agent channel.
    fn agent_socket(&self) -> PathBuf {
        self.setup.sockets.join("guest-agent.sock")
    }

    /// The drive of music CDs, if this boot has one running.
    fn music_drive(&mut self) -> Result<&mut MusicDrive, String> {
        if !self.is_on() {
            return Err("the machine is off".into());
        }
        let running = self.running.as_mut().expect("is_on said so");
        running.music.as_mut().ok_or_else(|| {
            "this boot has no drive for music CDs: the run needs Dukovo's ob, which `ob lab` gives with --ob"
                .to_string()
        })
    }

    /// Runs `qemu-img create -q` with `arguments`, which make `what`.
    fn qemu_img(arguments: &[&str], what: &str) -> Result<(), String> {
        let output = Command::new("qemu-img")
            .arg("create")
            .arg("-q")
            .args(arguments)
            .output()
            .map_err(|err| format!("qemu-img will not start ({err}); install QEMU's tools (Mint: apt install qemu-utils)"))?;
        if !output.status.success() {
            return Err(format!(
                "qemu-img could not make {what}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(())
    }

    /// Makes this boot's disk: an overlay whose reads fall through to the
    /// image and whose writes stay in the overlay, [`DISK_SIZE`] long.
    fn make_disk(&self) -> Result<(), String> {
        let image = fs::canonicalize(&self.setup.image)
            .map_err(|err| format!("the image {}: {err}", self.setup.image.display()))?;
        let format =
            if image.extension().is_some_and(|ext| ext == "qcow2") { "qcow2" } else { "raw" };
        let disk = self.disk();
        Self::qemu_img(
            &[
                "-f",
                "qcow2",
                "-F",
                format,
                "-b",
                &image.to_string_lossy(),
                &disk.to_string_lossy(),
                DISK_SIZE,
            ],
            &format!("a disk over {}", image.display()),
        )
    }

    /// QEMU's arguments for this boot.
    fn arguments(&self) -> Vec<String> {
        let settings = &self.settings;
        let (accel, cpu) = if self.kvm { ("kvm", "host") } else { ("tcg", "max") };
        let mut args: Vec<String> = vec![
            "-M".into(),
            "q35".into(),
            "-accel".into(),
            accel.into(),
            "-cpu".into(),
            cpu.into(),
            "-smp".into(),
            settings.cpus.to_string(),
            "-m".into(),
            settings.memory.clone(),
            // No window: the screen is read through QMP's screendump.
            "-display".into(),
            "none".into(),
            "-monitor".into(),
            "none".into(),
            // append=on keeps one log across power cycles of a boot, so the
            // runner's place in it stays valid.
            "-chardev".into(),
            format!("file,id=serial0,path={},append=on", option_value(&self.serial)),
            "-serial".into(),
            "chardev:serial0".into(),
            "-qmp".into(),
            format!("unix:{},server=on,wait=off", option_value(&self.qmp_socket())),
        ];
        if self.setup.secure_boot {
            args.extend(SECURE_BOOT_OPTIONS.iter().map(ToString::to_string));
        }
        if let Some((code, _)) = &self.ovmf {
            args.push("-drive".into());
            args.push(format!("if=pflash,format=raw,readonly=on,file={}", option_value(code)));
            args.push("-drive".into());
            args.push(format!("if=pflash,format=raw,file={}", option_value(&self.variables())));
        }
        args.push("-drive".into());
        args.push(format!("if=none,id=disk,format=qcow2,file={}", option_value(&self.disk())));
        args.push("-device".into());
        // While the install stick or DVD is in, the firmware starts it
        // first, as a person picks it in the boot menu; the disk after.
        let disk_index = if self.boot_stick.is_some() || self.boot_disc.is_some() { 1 } else { 0 };
        args.push(match settings.disk {
            // q35's own SATA controller is AHCI, as the OptiPlex's in AHCI mode.
            DiskBus::Sata => format!("ide-hd,drive=disk,bootindex={disk_index}"),
            DiskBus::Nvme => format!("nvme,drive=disk,serial=lab-disk,bootindex={disk_index}"),
            DiskBus::Virtio => format!("virtio-blk-pci,drive=disk,bootindex={disk_index}"),
        });
        args.push("-netdev".into());
        args.push(format!("user,id={NETDEV},hostfwd=tcp:127.0.0.1:{}-:22", self.ssh_port));
        args.push("-device".into());
        args.push(format!("{},netdev={NETDEV}", settings.nic));
        // A second port on a private network of its own (net1), for an
        // attacker to reach the machine on, when a test attacks. It
        // listens; the attacker connects to it when it comes up. It is
        // added only on an armed boot, so an idle one never shows up in a
        // network test.
        if self.want_attacker {
            args.push("-netdev".into());
            args.push(format!("socket,id={SEGMENT},listen=127.0.0.1:{}", self.segment_port));
            args.push("-device".into());
            args.push(format!("{},netdev={SEGMENT},mac={TARGET_MAC}", settings.nic));
        }
        // USB sticks are plugged into this controller.
        args.push("-device".into());
        args.push("qemu-xhci,id=xhci".into());
        // The pointer: a tablet, which says where it points, so that a
        // test points at a pixel rather than moving by guesswork.
        args.push("-device".into());
        args.push("usb-tablet,bus=xhci.0,id=pointer".into());
        // A card reader, empty: a USB one, or an SD card reader on PCI,
        // whose slot holds an SD card with no medium. Only on a boot for a
        // test with card or sd steps, as its drive would show up in a disk
        // test.
        if let Some(reader) = self.want_card_reader {
            args.push("-drive".into());
            args.push(format!("if=none,id={CARD_DRIVE}"));
            args.push("-device".into());
            match reader {
                Reader::Usb => args.push(format!(
                    "usb-storage,bus=xhci.0,drive={CARD_DRIVE},id=usb-card-reader,removable=on"
                )),
                Reader::Sd => {
                    args.push(format!("sdhci-pci,id={SD_READER}"));
                    args.push("-device".into());
                    args.push(format!(
                        "sd-card,drive={CARD_DRIVE},bus=pcie.0/{SD_READER}/sd-bus,id=sd-slot"
                    ));
                }
            }
        }
        // An optical drive: a DVD drive on the chipset's AHCI controller's
        // second port, after a SATA disk's first. Only on a boot for a
        // test with disc steps, for the same reason. It is empty, or holds
        // the install DVD the boot starts from.
        if self.want_disc_drive {
            args.push("-drive".into());
            args.push(match &self.boot_disc {
                Some(dvd) => format!(
                    "if=none,id={DISC_DRIVE},media=cdrom,format=raw,readonly=on,file={}",
                    option_value(dvd)
                ),
                None => format!("if=none,id={DISC_DRIVE},media=cdrom"),
            });
            args.push("-device".into());
            let first = if self.boot_disc.is_some() { ",bootindex=0" } else { "" };
            args.push(format!("ide-cd,drive={DISC_DRIVE},bus=ide.1,id=dvd-drive{first}"));
            // The drive of music CDs, which `ob disc-drive` serves once
            // QEMU listens on its socket.
            if self.setup.ob.is_some() {
                args.push("-chardev".into());
                args.push(format!(
                    "socket,id={MUSIC_DRIVE},path={},server=on,wait=off",
                    option_value(&self.music_socket())
                ));
                args.push("-device".into());
                args.push(format!("usb-redir,chardev={MUSIC_DRIVE},bus=xhci.0,id=music-cd-drive"));
            }
        }
        // A floppy drive, empty: a 3.5-inch 1.44 MB one, which reads 720
        // KB disks too, as drive 0 of an ISA floppy disk controller, which
        // the q35 chipset does not have of its own. Only on a boot for a
        // test with floppy steps, for the same reason.
        if self.want_floppy_drive {
            args.push("-device".into());
            args.push("isa-fdc,id=fdc".into());
            args.push("-drive".into());
            args.push(format!("if=none,id={FLOPPY_DRIVE}"));
            args.push("-device".into());
            args.push(format!(
                "floppy,bus=fdc.0,drive={FLOPPY_DRIVE},unit=0,drive-type=144,id=floppy-drive0"
            ));
        }
        // A CompactFlash card in an IDE adapter: QEMU's `ide-cf`, the
        // master of the first channel of a PIIX3 IDE controller. Only on a
        // boot for a test that asks for one, as it would show up in a disk
        // test.
        if let Some(card) = &self.cf_card {
            args.push("-device".into());
            args.push(format!("piix3-ide,id={CF_ADAPTER}"));
            args.push("-drive".into());
            args.push(format!("if=none,id={CF_DRIVE},format=raw,file={}", option_value(card)));
            args.push("-device".into());
            args.push(format!("ide-cf,drive={CF_DRIVE},bus={CF_ADAPTER}.0,unit=0,id=cf"));
        }
        // A QEMU guest agent channel, as Proxmox's QEMU Guest Agent option
        // gives: a virtio console with one port of that name, whose host
        // end is a socket the lab PC's side of a test talks to. Only on a
        // boot for a test that asks for one, as the agent answers on it.
        if self.want_guest_agent {
            args.push("-device".into());
            args.push("virtio-serial-pci,id=vserial".into());
            args.push("-chardev".into());
            args.push(format!(
                "socket,id=agent,path={},server=on,wait=off",
                option_value(&self.agent_socket())
            ));
            args.push("-device".into());
            args.push(
                "virtserialport,bus=vserial.0,chardev=agent,name=org.qemu.guest_agent.0".into(),
            );
        }
        // A virtio SCSI adapter with this boot's blank disk on it, target
        // 0 and LUN 0, as Proxmox attaches a disk. Only on a boot for a
        // test that asks for one, as it would show up in a disk test.
        if let Some(disk) = &self.scsi_disk {
            args.push("-device".into());
            args.push("virtio-scsi-pci,id=vscsi".into());
            args.push("-drive".into());
            args.push(format!("if=none,id=scsidisk,format=qcow2,file={}", option_value(disk)));
            args.push("-device".into());
            args.push(
                "scsi-hd,bus=vscsi.0,drive=scsidisk,serial=lab-scsi-disk,scsi-id=0,lun=0".into(),
            );
        }
        // The install stick, named as a stick plugged in later is, so that
        // pulling it works the same way.
        if let Some((number, overlay)) = &self.boot_stick {
            args.push("-blockdev".into());
            args.push(format!(
                "driver=qcow2,node-name=stick{number},file.driver=file,file.filename={}",
                option_value(overlay)
            ));
            args.push("-device".into());
            args.push(format!(
                "usb-storage,bus=xhci.0,drive=stick{number},id=usb-stick{number},removable=on,bootindex=0"
            ));
        }
        args
    }

    /// Starts QEMU for the current boot and connects to its QMP socket.
    fn power_on(&mut self) -> Result<(), String> {
        if self.is_on() {
            return Err("the machine is already on".into());
        }
        let socket = self.qmp_socket();
        let _ = fs::remove_file(&socket);
        let arguments = self.arguments();
        let mut log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.qemu_log())
            .map_err(|err| format!("opening {}: {err}", self.qemu_log().display()))?;
        let _ = writeln!(log, "Starting: {QEMU} {}", arguments.join(" "));
        let mut child = Command::new(QEMU)
            .args(&arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .map_err(|err| format!("starting {QEMU}: {err}"))?;
        let qmp = match Qmp::connect(&socket, Duration::from_secs(10)) {
            Ok(qmp) => qmp,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{err}; QEMU's messages are in {}", self.qemu_log().display()));
            }
        };
        let music = match (&self.setup.ob, self.want_disc_drive) {
            (Some(ob), true) => {
                let started = OpenOptions::new()
                    .append(true)
                    .open(self.qemu_log())
                    .map_err(|err| format!("opening {}: {err}", self.qemu_log().display()))
                    .and_then(|log| MusicDrive::start(ob, &self.music_socket(), log));
                match started {
                    Ok(drive) => Some(drive),
                    Err(err) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(err);
                    }
                }
            }
            _ => None,
        };
        self.running = Some(Running { child, qmp, music });
        // The ports forwarded on this boot stay where they were once the
        // cord is pulled and the machine is on again: the new QEMU has
        // only those of its command line, so each is forwarded again, at
        // the same port of the lab PC's.
        let forwards: Vec<(bool, u16, u16)> =
            self.forwards.iter().map(|(&(udp, port), &host_port)| (udp, port, host_port)).collect();
        for (udp, port, host_port) in forwards {
            self.forward(udp, port, host_port)?;
        }
        // A stick plugged in while it ran is gone with the old QEMU; the
        // install stick, given on its command line, is still in. So is a
        // card, and the new reader is empty: a card in the old one counts
        // as taken out.
        self.stick = self.boot_stick.as_ref().map(|(number, _)| *number);
        if let Some(card) = self.card.take() {
            self.forget_card_out();
            self.card_out = Some(card);
        }
        if let Some(floppy) = self.floppy.take() {
            self.forget_floppy_out();
            self.floppy_out = Some(floppy);
        }
        if let Some(disc) = self.disc.take()
            && !matches!((&disc, &self.boot_disc), (InDrive::Image(image), Some(dvd)) if image == dvd)
        {
            self.disc_out = Some(disc);
        }
        // The install DVD, given on its command line, is still in.
        if let Some(dvd) = &self.boot_disc {
            self.disc = Some(InDrive::Image(dvd.clone()));
        }
        Ok(())
    }

    /// Forwards the lab PC's `host_port`, on its loopback, to the guest's
    /// `port` (UDP when `udp`, else TCP), on the QEMU that runs now.
    fn forward(&mut self, udp: bool, port: u16, host_port: u16) -> Result<(), String> {
        let protocol = if udp { "udp" } else { "tcp" };
        let rule = format!("{protocol}:127.0.0.1:{host_port}-:{port}");
        // QMP has no command of its own for this; the human monitor's,
        // through QMP, says nothing when it works and why when it does not.
        let said = self.qmp()?.execute(
            "human-monitor-command",
            &json!({ "command-line": format!("hostfwd_add {NETDEV} {rule}") }),
        )?;
        let said = said.as_str().unwrap_or_default().trim();
        if !said.is_empty() {
            return Err(format!("forwarding the guest's port: hostfwd_add {rule}: {said}"));
        }
        Ok(())
    }

    /// The QMP connection, if the machine is on.
    fn qmp(&mut self) -> Result<&mut Qmp, String> {
        if !self.is_on() {
            return Err("the machine is off".into());
        }
        Ok(&mut self.running.as_mut().expect("is_on said so").qmp)
    }

    /// Boots the Linux twin: Linux from `kit` on the machine's processor,
    /// CPUs and memory, with no disk, network card or firmware of its own,
    /// the kernel booted directly. Its console goes to `log`.
    fn boot_twin(&self, kit: &Kit, log: &Path, deadline: Instant) -> Result<String, String> {
        File::create(log).map_err(|err| format!("making {}: {err}", log.display()))?;
        let (accel, cpu) = if self.kvm { ("kvm", "host") } else { ("tcg", "max") };
        let arguments: Vec<String> = vec![
            "-M".into(),
            "q35".into(),
            "-accel".into(),
            accel.into(),
            "-cpu".into(),
            cpu.into(),
            "-smp".into(),
            self.settings.cpus.to_string(),
            "-m".into(),
            self.settings.memory.clone(),
            // Only what Linux needs: no network card, screen or monitor.
            "-nodefaults".into(),
            "-display".into(),
            "none".into(),
            "-no-reboot".into(),
            "-chardev".into(),
            format!("file,id=twin,path={}", option_value(log)),
            "-serial".into(),
            "chardev:twin".into(),
            "-kernel".into(),
            kit.kernel.display().to_string(),
            "-initrd".into(),
            kit.initrd.display().to_string(),
            "-append".into(),
            kit.cmdline.clone(),
        ];
        let mut messages = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.qemu_log())
            .map_err(|err| format!("opening {}: {err}", self.qemu_log().display()))?;
        let _ = writeln!(messages, "Starting the Linux twin: {QEMU} {}", arguments.join(" "));
        let mut child = Command::new(QEMU)
            .args(&arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(messages)
            .spawn()
            .map_err(|err| format!("starting {QEMU} for the Linux twin: {err}"))?;
        // Linux powers itself off once its benchmarks are done; the done
        // line is the sign they all ran.
        let outcome = loop {
            let text = crate::serial::read_log(log);
            if text.contains(&kit.done) {
                break Ok(text);
            }
            if let Ok(Some(status)) = child.try_wait() {
                break Err(format!(
                    "Linux ended ({status}) before it printed \"{}\"; its console is in {}",
                    kit.done,
                    log.display()
                ));
            }
            if Instant::now() >= deadline {
                break Err(format!(
                    "Linux had not printed \"{}\" at the test's time limit; its console is in {}",
                    kit.done,
                    log.display()
                ));
            }
            if self.setup.stop.requested() {
                break Err("the run was stopped while Linux was measuring".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        // It may still be powering off; nothing it does now counts.
        let _ = child.kill();
        let _ = child.wait();
        outcome
    }

    /// Waits for QEMU to end until `deadline`, or until the run is
    /// stopped; kills it if `kill` and it has not ended.
    fn wait_for_exit(&mut self, deadline: Instant, kill: bool) -> bool {
        while Instant::now() < deadline {
            if !self.is_on() {
                return true;
            }
            if !kill && self.setup.stop.requested() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if kill && let Some(mut running) = self.running.take() {
            let _ = running.child.kill();
            let _ = running.child.wait();
            return true;
        }
        !self.is_on()
    }
}

impl Qemu {
    /// Starts a new boot: the old boot's files go, and this boot's
    /// firmware variables, serial log and SSH port are made; the disk is
    /// the caller's to make.
    fn next_boot(&mut self) -> Result<(), String> {
        self.shut_off();
        // The last boot's disk and stick are not needed again; images are
        // large.
        let _ = fs::remove_file(self.disk());
        if let Some((_, overlay)) = self.boot_stick.take() {
            let _ = fs::remove_file(overlay);
        }
        if let Some(card) = self.cf_card.take() {
            let _ = fs::remove_file(card);
        }
        if let Some(disk) = self.scsi_disk.take() {
            let _ = fs::remove_file(disk);
        }
        self.stick = None;
        self.boot_disc = None;
        self.boot += 1;
        if let Some((_, template)) = &self.ovmf {
            fs::copy(template, self.variables()).map_err(|err| {
                format!("copying OVMF's variables from {}: {err}", template.display())
            })?;
        }
        self.serial = self.setup.logs.join(format!("serial-{}.log", self.boot));
        File::create(&self.serial)
            .map_err(|err| format!("making {}: {err}", self.serial.display()))?;
        self.ssh_port = free_port()?;
        // A new QEMU has none of the last boot's forwarded ports.
        self.forwards.clear();
        // The attacker is of the last boot; a new boot gets its own.
        self.stop_attacker();
        // An armed boot opens the private network's port for the attacker
        // to connect to; the port is picked now so it is on the command line.
        self.segment_port = if self.want_attacker { free_port()? } else { 0 };
        Ok(())
    }

    /// The attacker's disk overlay, serial log and QMP socket.
    fn attacker_disk(&self) -> PathBuf {
        self.setup.work.join(format!("attacker-disk-{}.qcow2", self.boot))
    }

    fn attacker_serial(&self) -> PathBuf {
        self.setup.logs.join(format!("attacker-serial-{}.log", self.boot))
    }

    fn attacker_qmp_socket(&self) -> PathBuf {
        self.setup.sockets.join("attacker-qmp.sock")
    }

    /// Makes the attacker's own disk over the image under test, which the
    /// Dukovo guest boots from.
    fn make_attacker_disk(&self) -> Result<(), String> {
        let image = fs::canonicalize(&self.setup.image)
            .map_err(|err| format!("the image {}: {err}", self.setup.image.display()))?;
        let format =
            if image.extension().is_some_and(|ext| ext == "qcow2") { "qcow2" } else { "raw" };
        Self::qemu_img(
            &[
                "-f",
                "qcow2",
                "-F",
                format,
                "-b",
                &image.to_string_lossy(),
                &self.attacker_disk().to_string_lossy(),
            ],
            "the attacker's disk",
        )
    }

    /// The attacker's QEMU arguments: like the machine under test, but
    /// with no firmware, pointer or stick of its own, its own forwarded
    /// SSH port, and its private-network port connecting to the machine's.
    ///
    /// With `kit` (the red-team kit and the lab's public key line) it boots
    /// that kernel and initramfs directly instead of a disk.
    fn attacker_arguments(&self, ssh_port: u16, kit: Option<(&RedteamKit, &str)>) -> Vec<String> {
        let (accel, cpu) = if self.kvm { ("kvm", "host") } else { ("tcg", "max") };
        let memory = kit
            .and_then(|(kit, _)| kit.memory.clone())
            .unwrap_or_else(|| self.settings.memory.clone());
        let mut arguments: Vec<String> = vec![
            "-M".into(),
            "q35".into(),
            "-accel".into(),
            accel.into(),
            "-cpu".into(),
            cpu.into(),
            "-smp".into(),
            self.settings.cpus.to_string(),
            "-m".into(),
            memory,
            "-display".into(),
            "none".into(),
            "-monitor".into(),
            "none".into(),
            "-chardev".into(),
            format!("file,id=serial0,path={},append=on", option_value(&self.attacker_serial())),
            "-serial".into(),
            "chardev:serial0".into(),
            "-qmp".into(),
            format!("unix:{},server=on,wait=off", option_value(&self.attacker_qmp_socket())),
        ];
        if let Some((kit, public_key)) = kit {
            let address = format!("{ATTACKER_ON_SEGMENT}/{SEGMENT_PREFIX_LENGTH}");
            arguments.extend([
                "-kernel".into(),
                kit.kernel.display().to_string(),
                "-initrd".into(),
                kit.initrd.display().to_string(),
                "-append".into(),
                kit.boot_line(public_key, &address),
            ]);
        } else {
            arguments.extend([
                "-drive".into(),
                format!(
                    "if=none,id=disk,format=qcow2,file={}",
                    option_value(&self.attacker_disk())
                ),
                "-device".into(),
                format!(
                    "{},drive=disk,bootindex=0",
                    match self.settings.disk {
                        DiskBus::Sata => "ide-hd",
                        DiskBus::Nvme => "nvme",
                        DiskBus::Virtio => "virtio-blk-pci",
                    }
                ),
            ]);
        }
        arguments.extend([
            // Its own way in, over user networking as the machine's is,
            // and no way out: `restrict=on` keeps the forward that lets the
            // lab in over SSH and drops every connection the attacker
            // opens, so an attack test can reach only the machine on the
            // private network, never the lab PC, the home network or the
            // internet.
            "-netdev".into(),
            format!("user,id={NETDEV},restrict=on,hostfwd=tcp:127.0.0.1:{ssh_port}-:22"),
            "-device".into(),
            format!("{},netdev={NETDEV}", self.settings.nic),
            // The private network: it connects to the machine's open port.
            "-netdev".into(),
            format!("socket,id={SEGMENT},connect=127.0.0.1:{}", self.segment_port),
            "-device".into(),
            format!("{},netdev={SEGMENT},mac={ATTACKER_MAC}", self.settings.nic),
        ]);
        arguments
    }

    /// How SSH reaches the attacker on `ssh_port`: as the lab account on
    /// the Dukovo guest, as the kit's user on the red-team kit's Linux.
    fn attacker_target(&self, ssh_port: u16, key: PathBuf) -> ssh::Target {
        let user = match &self.setup.redteam {
            Some(kit) if self.linux_attacker => kit.user.clone(),
            _ => ssh::LAB_ACCOUNT.into(),
        };
        ssh::Target {
            host: "127.0.0.1".into(),
            port: ssh_port,
            user,
            key,
            known_hosts: self.setup.work.join(format!("attacker-known_hosts-{}", self.boot)),
            scratch: self.setup.work.join("attacker-ssh-output"),
        }
    }

    /// Turns the attacker off and lets go of it, if it is running.
    fn stop_attacker(&mut self) {
        if let Some(mut attacker) = self.attacker.take() {
            let _ = attacker.running.qmp.execute("quit", &json!({}));
            let deadline = Instant::now() + QUIT_TIME;
            while Instant::now() < deadline {
                if matches!(attacker.running.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = attacker.running.child.kill();
            let _ = attacker.running.child.wait();
        }
    }
}

impl Qemu {
    /// The file that memory card `number` holds.
    fn card_file(&self, number: u32) -> PathBuf {
        self.setup.work.join(format!("card-{number}.img"))
    }

    /// Puts memory card `number`, whose file is made, in the card reader.
    fn put_card_in(&mut self, number: u32) -> Result<(), String> {
        let file = self.card_file(number);
        self.qmp()?.execute(
            "blockdev-change-medium",
            &json!({ "device": CARD_DRIVE, "filename": file, "format": "raw" }),
        )?;
        self.card = Some(number);
        Ok(())
    }

    /// Puts `disc` in the optical drive: an image read-only, or a blank
    /// disc in the drive of music CDs, which records.
    fn put_disc_in(&mut self, disc: &InDrive) -> Result<(), String> {
        if !self.want_disc_drive {
            return Err("this boot has no optical drive".into());
        }
        if let Some(disc) = &self.disc {
            return Err(format!(
                "{} is still in the optical drive; take it out first",
                disc.describe()
            ));
        }
        let image = match disc {
            InDrive::Blank(kind) => {
                self.music_drive()?.say(&format!("blank {}", kind.key()))?;
                self.disc = Some(disc.clone());
                return Ok(());
            }
            InDrive::Image(image) => image,
        };
        if is_music(image) {
            let image =
                std::path::absolute(image).map_err(|err| format!("{}: {err}", image.display()))?;
            self.music_drive()?.say(&format!("insert {}", image.display()))?;
            self.disc = Some(InDrive::Image(image));
            return Ok(());
        }
        self.qmp()?.execute(
            "blockdev-change-medium",
            &json!({
                "device": DISC_DRIVE,
                "filename": image,
                "format": "raw",
                "read-only-mode": "read-only",
            }),
        )?;
        self.disc = Some(disc.clone());
        Ok(())
    }

    /// Deletes the file of the card taken out last, which will not go
    /// back in.
    fn forget_card_out(&mut self) {
        if let Some(number) = self.card_out.take() {
            let _ = fs::remove_file(self.card_file(number));
        }
    }

    /// The file that floppy disk `number` holds.
    fn floppy_file(&self, number: u32) -> PathBuf {
        self.setup.work.join(format!("floppy-{number}.img"))
    }

    /// Puts floppy disk `number`, whose file is made, in the floppy drive:
    /// read-only when it is write-protected, which the drive reports to
    /// the machine as a real one does a disk's open tab.
    fn put_floppy_in(&mut self, number: u32, protected: bool) -> Result<(), String> {
        if !self.want_floppy_drive {
            return Err("this boot has no floppy drive".into());
        }
        if let Some((floppy, _)) = self.floppy {
            return Err(format!(
                "floppy disk {floppy} is still in the floppy drive; take it out first"
            ));
        }
        let file = self.floppy_file(number);
        // Said either way, as QEMU otherwise keeps the mode of the disk
        // before.
        let mode = if protected { "read-only" } else { "read-write" };
        self.qmp()?.execute(
            "blockdev-change-medium",
            &json!({
                "device": FLOPPY_DRIVE,
                "filename": file,
                "format": "raw",
                "read-only-mode": mode,
            }),
        )?;
        self.floppy = Some((number, protected));
        Ok(())
    }

    /// Deletes the file of the floppy disk taken out last, which will not
    /// go back in.
    fn forget_floppy_out(&mut self) {
        if let Some((number, _)) = self.floppy_out.take() {
            let _ = fs::remove_file(self.floppy_file(number));
        }
    }
}

impl Driver for Qemu {
    fn boot_fresh(&mut self) -> Result<(), String> {
        self.next_boot()?;
        self.make_disk()?;
        // A blank card, as one fresh from the shop: zeros.
        if let Some(bytes) = self.want_cf_card {
            let card = self.setup.work.join(format!("cf-{}.img", self.boot));
            make_medium(&Stick::Blank(bytes), &card)?;
            self.cf_card = Some(card);
        }
        // A blank disk on the virtio SCSI adapter, which takes room only
        // as it is written.
        if self.want_virtio_scsi {
            let disk = self.setup.work.join(format!("scsi-{}.qcow2", self.boot));
            let name = disk.display().to_string();
            Self::qemu_img(&["-f", "qcow2", &name, "1G"], "the SCSI disk")?;
            self.scsi_disk = Some(disk);
        }
        self.power_on()
    }

    fn boot_stick(&mut self, stick: &Path, disk: u64) -> Result<(), String> {
        self.next_boot()?;
        // A blank disk for the installer, which takes room only as it is
        // written, and the stick as an overlay over its image, so the
        // image stays as it is whatever the live system writes to it.
        let blank = self.disk();
        Self::qemu_img(
            &["-f", "qcow2", &blank.to_string_lossy(), &disk.to_string()],
            "the installer's blank disk",
        )?;
        let image = fs::canonicalize(stick)
            .map_err(|err| format!("the install stick {}: {err}", stick.display()))?;
        self.sticks += 1;
        let number = self.sticks;
        let overlay = self.setup.work.join(format!("stick-{number}.qcow2"));
        Self::qemu_img(
            &[
                "-f",
                "qcow2",
                "-F",
                "raw",
                "-b",
                &image.to_string_lossy(),
                &overlay.to_string_lossy(),
            ],
            "the install stick's overlay",
        )?;
        self.boot_stick = Some((number, overlay));
        self.power_on()
    }

    fn boot_dvd(&mut self, dvd: &Path, disk: u64) -> Result<(), String> {
        if !self.want_disc_drive {
            return Err("this boot has no optical drive for the install DVD".into());
        }
        self.next_boot()?;
        // A blank disk for the installer, and the DVD read-only in the
        // drive: a disc is never written.
        let blank = self.disk();
        Self::qemu_img(
            &["-f", "qcow2", &blank.to_string_lossy(), &disk.to_string()],
            "the installer's blank disk",
        )?;
        let image = fs::canonicalize(dvd)
            .map_err(|err| format!("the install DVD {}: {err}", dvd.display()))?;
        self.disc = None;
        self.disc_out = None;
        self.boot_disc = Some(image);
        self.power_on()
    }

    fn power(&mut self, action: PowerAction, deadline: Instant) -> Result<(), String> {
        match action {
            PowerAction::On => self.power_on(),
            PowerAction::Button => self.qmp()?.execute("system_powerdown", &json!({})).map(drop),
            PowerAction::Reset => self.qmp()?.execute("system_reset", &json!({})).map(drop),
            PowerAction::Off => {
                self.qmp()?.execute("system_powerdown", &json!({}))?;
                if self.wait_for_exit(deadline, false) {
                    Ok(())
                } else {
                    Err("the machine was still on at the test's time limit after the power button"
                        .into())
                }
            }
            PowerAction::Cut => {
                // `quit` ends QEMU at once: the guest gets no warning, as
                // when a cord is pulled.
                let _ = self.qmp()?.execute("quit", &json!({}));
                self.wait_for_exit(Instant::now() + QUIT_TIME, true);
                Ok(())
            }
        }
    }

    fn grows_root(&self) -> bool {
        self.settings.grow_root
    }

    fn is_on(&mut self) -> bool {
        let Some(running) = &mut self.running else { return false };
        match running.child.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) => {
                let _ = OpenOptions::new()
                    .append(true)
                    .open(self.qemu_log())
                    .and_then(|mut log| writeln!(log, "QEMU ended: {status}"));
                self.running = None;
                false
            }
            Err(_) => false,
        }
    }

    fn serial_log(&self) -> &Path {
        &self.serial
    }

    fn set_link(&mut self, up: bool) -> Result<(), String> {
        self.qmp()?.execute("set_link", &json!({ "name": NETDEV, "up": up })).map(drop)
    }

    fn plug_usb(&mut self, stick: &Stick) -> Result<(), String> {
        if let Some(stick) = self.stick {
            return Err(format!("USB stick {stick} is still plugged in; pull it first"));
        }
        self.qmp()?;
        // Each stick gets a new number, even when plugging one in fails
        // halfway, so its QMP names are never taken.
        self.sticks += 1;
        let number = self.sticks;
        // A copy, so the test's own file stays as it is whatever the guest
        // writes; or zeros, as a stick fresh from the shop holds.
        let copy = self.setup.work.join(format!("stick-{number}.img"));
        make_medium(stick, &copy)?;
        let node = format!("stick{number}");
        let qmp = self.qmp()?;
        qmp.execute(
            "blockdev-add",
            &json!({ "driver": "raw", "node-name": node, "file": { "driver": "file", "filename": copy } }),
        )?;
        qmp.execute(
            "device_add",
            &json!({ "driver": "usb-storage", "bus": "xhci.0", "drive": node, "id": format!("usb-{node}"), "removable": true }),
        )?;
        self.stick = Some(number);
        Ok(())
    }

    fn unplug_usb(&mut self) -> Result<(), String> {
        let number = self.stick.ok_or("no USB stick is plugged in")?;
        let node = format!("stick{number}");
        let device = format!("usb-{node}");
        let qmp = self.qmp()?;
        qmp.execute("device_del", &json!({ "id": device }))?;
        // The stick's drive can go only once the guest has let go of the device.
        qmp.wait_event("DEVICE_DELETED", &json!({ "device": device }), Duration::from_secs(10))?;
        qmp.execute("blockdev-del", &json!({ "node-name": node }))?;
        self.stick = None;
        let _ = fs::remove_file(self.setup.work.join(format!("stick-{number}.img")));
        // The install stick is out for good: QEMU starts again without it.
        if self.boot_stick.as_ref().is_some_and(|(boot_stick, _)| *boot_stick == number)
            && let Some((_, overlay)) = self.boot_stick.take()
        {
            let _ = fs::remove_file(overlay);
        }
        Ok(())
    }

    fn take_out_media(&mut self) -> Vec<Result<String, String>> {
        let mut taken = Vec::new();
        if let Some(number) = self.stick {
            let what = format!("USB stick {number} plugged in");
            taken.push(
                self.unplug_usb().map(|()| what.clone()).map_err(|err| format!("{what}: {err}")),
            );
        }
        if let Some(number) = self.card {
            let what = format!("memory card {number} in the card reader");
            taken.push(
                self.remove_card().map(|()| what.clone()).map_err(|err| format!("{what}: {err}")),
            );
        }
        if self.disc.is_some() {
            let what = "a disc in the optical drive".to_string();
            taken.push(
                self.eject_disc().map(|()| what.clone()).map_err(|err| format!("{what}: {err}")),
            );
        }
        if let Some((number, _)) = self.floppy {
            let what = format!("floppy disk {number} in the floppy drive");
            taken.push(
                self.eject_floppy().map(|()| what.clone()).map_err(|err| format!("{what}: {err}")),
            );
        }
        taken
    }

    fn want_card_reader(&mut self, reader: Option<Reader>) {
        self.want_card_reader = reader;
    }

    fn insert_card(&mut self, card: &Stick) -> Result<(), String> {
        let Some(reader) = self.want_card_reader else {
            return Err("this boot has no card reader".into());
        };
        if let Some(card) = self.card {
            return Err(format!(
                "memory card {card} is still in the card reader; take it out first"
            ));
        }
        // Running, before a file is made for the card.
        self.qmp()?;
        self.cards += 1;
        let number = self.cards;
        let file = self.card_file(number);
        make_medium(card, &file)?;
        if reader == Reader::Sd {
            sd_size(&file)?;
        }
        self.put_card_in(number)
    }

    fn remove_card(&mut self) -> Result<(), String> {
        let number = self.card.ok_or("no memory card is in the card reader")?;
        // By force: a card can be pulled out whether or not the machine
        // let it go, and a reader that locks it in only asks the guest.
        self.qmp()?.execute("eject", &json!({ "device": CARD_DRIVE, "force": true }))?;
        self.card = None;
        // Only the last card out is kept, to go back in.
        self.forget_card_out();
        self.card_out = Some(number);
        Ok(())
    }

    fn reinsert_card(&mut self) -> Result<(), String> {
        if self.want_card_reader.is_none() {
            return Err("this boot has no card reader".into());
        }
        if let Some(card) = self.card {
            return Err(format!(
                "memory card {card} is still in the card reader; take it out first"
            ));
        }
        let number = self.card_out.ok_or("no memory card was taken out to put back")?;
        self.put_card_in(number)?;
        self.card_out = None;
        Ok(())
    }

    fn want_disc_drive(&mut self, yes: bool) {
        self.want_disc_drive = yes;
    }

    fn insert_disc(&mut self, image: &Path) -> Result<(), String> {
        self.put_disc_in(&InDrive::Image(image.to_path_buf()))
    }

    fn insert_blank_disc(&mut self, disc: BlankDisc) -> Result<(), String> {
        self.put_disc_in(&InDrive::Blank(disc))
    }

    fn eject_disc(&mut self) -> Result<(), String> {
        let disc = self.disc.take().ok_or("no disc is in the optical drive")?;
        // By force here too: the drive lets go of a disc the machine
        // locked in.
        if disc.in_music_drive() {
            if let Err(err) = self.music_drive().and_then(|drive| drive.say("take-out")) {
                self.disc = Some(disc);
                return Err(err);
            }
            self.disc_out = Some(disc);
            return Ok(());
        }
        // By force: the tray opens whether or not the machine locked the
        // disc in, as a paper clip in the drive's hole opens it.
        if let Err(err) = self
            .qmp()
            .and_then(|qmp| qmp.execute("eject", &json!({ "device": DISC_DRIVE, "force": true })))
        {
            self.disc = Some(disc);
            return Err(err);
        }
        self.disc_out = Some(disc);
        // The install DVD, if it was the one, is out for good.
        self.boot_disc = None;
        Ok(())
    }

    fn reinsert_disc(&mut self) -> Result<(), String> {
        let disc = self.disc_out.clone().ok_or("no disc was taken out to put back")?;
        // The drive keeps no disc it let go of, so what was burned on one
        // is gone.
        if let InDrive::Blank(kind) = disc {
            return Err(format!(
                "the {} taken out cannot go back in: QEMU's burner keeps no disc it let go of",
                kind.name()
            ));
        }
        self.put_disc_in(&disc)?;
        self.disc_out = None;
        Ok(())
    }

    fn press_disc_button(&mut self) -> Result<(), String> {
        let Some(disc) = &self.disc else {
            return Err("no disc is in the optical drive".into());
        };
        // A locked music CD stays in, and its drive asks the machine to let
        // it go; one not locked comes out.
        if disc.in_music_drive() {
            let drive = self.music_drive()?;
            let locked = drive.locked()?;
            drive.say("button")?;
            if !locked {
                self.disc_out = self.disc.take();
            }
            return Ok(());
        }
        // Not by force: QEMU refuses to open a drive the machine locked,
        // and has the drive report an eject request (GET EVENT STATUS
        // NOTIFICATION), as a real drive's button does; the machine then
        // opens the tray itself, and a `disc = "eject"` takes the disc
        // out. A drive the machine did not lock opens at once.
        match self.qmp().and_then(|qmp| qmp.execute("eject", &json!({ "device": DISC_DRIVE }))) {
            Ok(_) => {
                self.disc_out = self.disc.take();
                self.boot_disc = None;
                Ok(())
            }
            Err(err) if err.contains("is locked") => Ok(()),
            Err(err) => Err(err),
        }
    }

    fn want_cf_card(&mut self, bytes: Option<u64>) {
        self.want_cf_card = bytes;
    }

    fn want_hardware(&mut self, hardware: &[Control]) {
        self.want_guest_agent = hardware.contains(&Control::GuestAgent);
        self.want_virtio_scsi = hardware.contains(&Control::VirtioScsi);
    }

    fn guest_agent_socket(&self) -> Option<PathBuf> {
        // A test that asked for the channel has a boot of its own with it.
        self.want_guest_agent.then(|| self.agent_socket())
    }

    fn want_floppy_drive(&mut self, yes: bool) {
        self.want_floppy_drive = yes;
    }

    fn insert_floppy(&mut self, floppy: &Floppy) -> Result<(), String> {
        if !self.want_floppy_drive {
            return Err("this boot has no floppy drive".into());
        }
        if let Some((number, _)) = self.floppy {
            return Err(format!(
                "floppy disk {number} is still in the floppy drive; take it out first"
            ));
        }
        // Running, before a file is made for the disk.
        self.qmp()?;
        self.floppies += 1;
        let number = self.floppies;
        make_medium(&floppy.holds, &self.floppy_file(number))?;
        self.put_floppy_in(number, floppy.protected)
    }

    fn eject_floppy(&mut self) -> Result<(), String> {
        let floppy = self.floppy.ok_or("no floppy disk is in the floppy drive")?;
        // A floppy drive has no lock: its button lets the disk out
        // whatever the machine is doing. By force all the same, as a card.
        self.qmp()?.execute("eject", &json!({ "device": FLOPPY_DRIVE, "force": true }))?;
        self.floppy = None;
        // Only the last disk out is kept, to go back in.
        self.forget_floppy_out();
        self.floppy_out = Some(floppy);
        Ok(())
    }

    fn reinsert_floppy(&mut self) -> Result<(), String> {
        let (number, protected) =
            self.floppy_out.ok_or("no floppy disk was taken out to put back")?;
        self.put_floppy_in(number, protected)?;
        self.floppy_out = None;
        Ok(())
    }

    fn press_keys(&mut self, combos: &[String]) -> Result<(), String> {
        for combo in combos {
            let keys: Vec<_> =
                combo.split('-').map(|key| json!({ "type": "qcode", "data": key })).collect();
            self.qmp()?.execute("send-key", &json!({ "keys": keys }))?;
            // A person does not press keys faster than this, and the
            // guest's keyboard buffer is small.
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    fn point(&mut self, x: i32, y: i32) -> Result<(), String> {
        // QEMU takes where a tablet points as 0 to ABS_MAX on each axis,
        // the whole screen whatever its size, so the pixel is scaled by
        // the size the screen has now.
        let dump = self.setup.work.join("pointer-screen.ppm");
        self.screen_dump(&dump)?;
        let bytes = fs::read(&dump).map_err(|err| format!("{}: {err}", dump.display()))?;
        let _ = fs::remove_file(&dump);
        let screen = Image::parse_ppm(&bytes)?;
        let side = |size: usize| u32::try_from(size).unwrap_or(u32::MAX);
        let (Some(at_x), Some(at_y)) =
            (super::pixel(x, side(screen.width)), super::pixel(y, side(screen.height)))
        else {
            return Err(format!(
                "({x}, {y}) is off the screen, which is {}x{} pixels",
                screen.width, screen.height
            ));
        };
        let (x, y) = (at_x as usize, at_y as usize);
        let scale = |at: usize, size: usize| (at * ABS_MAX / (size - 1).max(1)) as u64;
        let events = json!({ "events": [
            { "type": "abs", "data": { "axis": "x", "value": scale(x, screen.width) } },
            { "type": "abs", "data": { "axis": "y", "value": scale(y, screen.height) } },
        ] });
        self.qmp()?.execute("input-send-event", &events).map(drop)
    }

    fn click(&mut self, button: Button) -> Result<(), String> {
        for down in [true, false] {
            let event = json!({ "type": "btn", "data": { "down": down, "button": button.name() } });
            self.qmp()?.execute("input-send-event", &json!({ "events": [event] }))?;
            // As long as a person holds a button: long enough for the
            // pointer to report it down before it goes up.
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    fn screenshot(&mut self, to: &Path) -> Result<(), String> {
        self.qmp()?.execute("screendump", &json!({ "filename": to, "format": "png" })).map(drop)
    }

    fn screen_dump(&mut self, to: &Path) -> Result<(), String> {
        // PPM, screendump's own format, which the lab reads without a PNG
        // decoder.
        self.qmp()?.execute("screendump", &json!({ "filename": to, "format": "ppm" })).map(drop)
    }

    fn run_command(
        &mut self,
        command: &str,
        input: Option<&str>,
        deadline: Instant,
        stall: Option<&ssh::Stall>,
    ) -> Result<ssh::Output, String> {
        let key = self
            .setup
            .key
            .clone()
            .ok_or("the lab has no key: run `dukovo-lab key`, then build the image again")?;
        if !self.is_on() {
            return Err("the machine is off".into());
        }
        let target = ssh::Target {
            host: "127.0.0.1".into(),
            port: self.ssh_port,
            user: ssh::LAB_ACCOUNT.into(),
            key,
            known_hosts: self.setup.work.join(format!("known_hosts-{}", self.boot)),
            scratch: self.setup.work.join("ssh-output"),
        };
        target.run(command, input, deadline, &self.setup.stop, stall)
    }

    fn want_attacker(&mut self, yes: bool) {
        self.want_attacker = yes;
    }

    fn want_linux_attacker(&mut self, yes: bool) {
        self.linux_attacker = yes;
    }

    fn start_attacker(&mut self, deadline: Instant) -> Result<(), String> {
        if self.attacker.as_mut().is_some_and(|a| matches!(a.running.child.try_wait(), Ok(None))) {
            return Ok(());
        }
        if self.segment_port == 0 {
            return Err(
                "the machine was not booted for an attack (its private network is off)".into()
            );
        }
        let key = self
            .setup
            .key
            .clone()
            .ok_or("the lab has no key: run `dukovo-lab key`, then build the image again")?;
        let kit = if self.linux_attacker {
            let kit = self.setup.redteam.clone().ok_or(
                "this test attacks from Linux, and the run was given no red-team kit: pass one with --redteam",
            )?;
            let path = ssh::public_key_path(&key);
            let public_key = fs::read_to_string(&path)
                .map_err(|err| format!("reading the lab's public key {}: {err}", path.display()))?;
            Some((kit, public_key))
        } else {
            self.make_attacker_disk()?;
            None
        };
        File::create(self.attacker_serial())
            .map_err(|err| format!("making {}: {err}", self.attacker_serial().display()))?;
        let socket = self.attacker_qmp_socket();
        let _ = fs::remove_file(&socket);
        let ssh_port = free_port()?;
        let arguments =
            self.attacker_arguments(ssh_port, kit.as_ref().map(|(kit, key)| (kit, key.as_str())));
        let mut log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.qemu_log())
            .map_err(|err| format!("opening {}: {err}", self.qemu_log().display()))?;
        let _ = writeln!(log, "Starting the attacker: {QEMU} {}", arguments.join(" "));
        let mut child = Command::new(QEMU)
            .args(&arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .map_err(|err| format!("starting {QEMU} for the attacker: {err}"))?;
        let qmp = match Qmp::connect(&socket, Duration::from_secs(10)) {
            Ok(qmp) => qmp,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "the attacker's {err}; QEMU's messages are in {}",
                    self.qemu_log().display()
                ));
            }
        };
        self.attacker = Some(Attacker { running: Running { child, qmp, music: None }, ssh_port });
        // Wait until the attacker answers SSH, so commands can run on it.
        let target = self.attacker_target(ssh_port, key);
        let ready = kit.and_then(|(kit, _)| kit.ready);
        loop {
            if self.setup.stop.requested() {
                return Err("the run was stopped before the attacker was ready".into());
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "the attacker did not answer SSH in time; its console is in {}",
                    self.attacker_serial().display()
                ));
            }
            // The kit says when its SSH server is up, which saves the
            // attempts that a booting kernel refuses.
            if let Some(line) = &ready
                && !crate::serial::read_log(&self.attacker_serial()).contains(line.as_str())
            {
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            let soon = (Instant::now() + Duration::from_secs(5)).min(deadline);
            if let Ok(output) = target.run("true", None, soon, &self.setup.stop, None)
                && output.status == Some(0)
            {
                return Ok(());
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    fn attack(
        &mut self,
        command: &str,
        input: Option<&str>,
        deadline: Instant,
    ) -> Result<ssh::Output, String> {
        let key = self
            .setup
            .key
            .clone()
            .ok_or("the lab has no key: run `dukovo-lab key`, then build the image again")?;
        let ssh_port = {
            let Some(attacker) = &mut self.attacker else {
                return Err("the attacker is not up; it is started on the first attack step".into());
            };
            if !matches!(attacker.running.child.try_wait(), Ok(None)) {
                return Err("the attacker turned off".into());
            }
            attacker.ssh_port
        };
        let target = self.attacker_target(ssh_port, key);
        target.run(command, input, deadline, &self.setup.stop, None)
    }

    fn peer_address(&self) -> Option<String> {
        Some(HOST_ON_USER_NET.into())
    }

    fn machine_address(&self) -> Option<String> {
        Some("127.0.0.1".into())
    }

    fn reach(&mut self, port: u16, udp: bool) -> Result<u16, String> {
        if let Some(&forwarded) = self.forwards.get(&(udp, port)) {
            return Ok(forwarded);
        }
        let host_port = if udp { crate::peer::free_udp_port()? } else { free_port()? };
        self.forward(udp, port, host_port)?;
        self.forwards.insert((udp, port), host_port);
        Ok(host_port)
    }

    fn slowdown(&self) -> u32 {
        if self.kvm { 1 } else { self.settings.tcg_slowdown }
    }

    fn linux_twin(&mut self, kit: &Kit, log: &Path, deadline: Instant) -> Result<String, String> {
        // The machine under test is paused rather than turned off, so the
        // test goes on where it was once Linux is done.
        let paused = self.is_on();
        if paused {
            self.qmp()?.execute("stop", &json!({}))?;
        }
        let measured = self.boot_twin(kit, log, deadline);
        if paused && self.is_on() {
            let resumed = self.qmp().and_then(|qmp| qmp.execute("cont", &json!({})));
            if let Err(err) = resumed {
                return Err(format!("the machine would not go on after Linux measured: {err}"));
            }
        }
        measured
    }

    fn emulated(&self) -> bool {
        !self.kvm
    }

    fn shut_off(&mut self) {
        self.stop_attacker();
        if self.is_on() {
            if let Some(running) = &mut self.running {
                let _ = running.qmp.execute("quit", &json!({}));
            }
            self.wait_for_exit(Instant::now() + QUIT_TIME, true);
        }
    }

    fn leave_on(&mut self) {
        self.shut_off();
    }
}

impl Drop for Qemu {
    fn drop(&mut self) {
        self.shut_off();
    }
}

/// Whether this user can open /dev/kvm.
fn kvm_opens() -> bool {
    OpenOptions::new().read(true).write(true).open("/dev/kvm").is_ok()
}

/// OVMF's code and variable store, from the environment or where
/// distributions put them.
fn find_ovmf() -> Option<(PathBuf, PathBuf)> {
    if let (Some(code), Some(vars)) =
        (std::env::var_os("DUKOVO_LAB_OVMF_CODE"), std::env::var_os("DUKOVO_LAB_OVMF_VARS"))
    {
        return Some((code.into(), vars.into()));
    }
    OVMF_PATHS
        .iter()
        .map(|&(code, vars)| (PathBuf::from(code), PathBuf::from(vars)))
        .find(|(code, vars)| code.is_file() && vars.is_file())
}

/// The code and the empty variable store of OVMF's Secure Boot build:
/// `DUKOVO_LAB_OVMF_SECURE_CODE` and `DUKOVO_LAB_OVMF_SECURE_VARS`
/// together, or else a pair of [`OVMF_SECURE_PATHS`]. The two come as a
/// pair, never one from each place: a store of another build's size is a
/// firmware that does not start.
fn find_ovmf_secure() -> Option<(PathBuf, PathBuf)> {
    secure_ovmf(
        std::env::var_os("DUKOVO_LAB_OVMF_SECURE_CODE"),
        std::env::var_os("DUKOVO_LAB_OVMF_SECURE_VARS"),
        Path::is_file,
    )
}

/// [`find_ovmf_secure`] with the environment's two variables and the test
/// for a file given.
fn secure_ovmf(
    code: Option<std::ffi::OsString>,
    vars: Option<std::ffi::OsString>,
    is_file: impl Fn(&Path) -> bool,
) -> Option<(PathBuf, PathBuf)> {
    if let (Some(code), Some(vars)) = (code, vars) {
        return Some((code.into(), vars.into()));
    }
    OVMF_SECURE_PATHS
        .iter()
        .map(|&(code, vars)| (PathBuf::from(code), PathBuf::from(vars)))
        .find(|(code, vars)| is_file(code) && is_file(vars))
}

/// A TCP port on 127.0.0.1 that nothing listens on now.
fn free_port() -> Result<u16, String> {
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|err| format!("finding a free port: {err}"))?;
    listener.local_addr().map(|addr| addr.port()).map_err(|err| err.to_string())
}

/// `path` as a QEMU option's value, where a comma ends the value unless
/// it is doubled.
fn option_value(path: &Path) -> String {
    path.display().to_string().replace(',', ",,")
}

/// Pads the SD card at `card` to a power of two in size, as QEMU's SD
/// cards must be; a card of another size is never put in.
fn sd_size(card: &Path) -> Result<(), String> {
    let pad = || {
        let file = OpenOptions::new().write(true).open(card)?;
        let size = file.metadata()?.len();
        file.set_len(size.next_power_of_two())
    };
    pad().map_err(|err| format!("padding the SD card {}: {err}", card.display()))
}

/// Makes what a stick or card holds at `copy`: a copy of its image, so
/// the test's own file stays as it is whatever the guest writes, or
/// zeros, as one fresh from the shop holds.
fn make_medium(medium: &Stick, copy: &Path) -> Result<(), String> {
    match medium {
        Stick::Image(image) => fs::copy(image, copy)
            .map(drop)
            .map_err(|err| format!("copying {}: {err}", image.display())),
        Stick::Blank(bytes) => File::create(copy)
            .and_then(|file| file.set_len(*bytes))
            .map_err(|err| format!("making {}: {err}", copy.display())),
    }
}

/// These start a real QEMU, with a blank disk and no operating system, and
/// drive it through every control. They run when DUKOVO_LAB_QEMU_TESTS=1,
/// as CI sets, since they need QEMU installed.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::machines::Firmware;
    use crate::suite::FLOPPY_SIZES;
    use crate::testing::TempDir;

    fn wanted() -> bool {
        std::env::var_os("DUKOVO_LAB_QEMU_TESTS").is_some_and(|value| value == "1")
    }

    fn start(dir: &TempDir, firmware: Firmware) -> Qemu {
        let image = dir.path().join("blank.img");
        File::create(&image).unwrap().set_len(64 << 20).unwrap();
        let settings =
            QemuSettings { firmware, memory: "256M".into(), cpus: 1, ..QemuSettings::default() };
        let setup = Setup {
            image,
            logs: dir.path().join("logs"),
            work: dir.path().join("work"),
            sockets: dir.path().join("s"),
            key: None,
            redteam: None,
            ob: None,
            secure_boot: false,
            stop: crate::stop::Stop::default(),
        };
        Qemu::new(settings, setup).unwrap()
    }

    fn drive_every_control(firmware: Firmware) {
        let dir = TempDir::new("qemu");
        let mut qemu = start(&dir, firmware);
        let soon = || Instant::now() + Duration::from_secs(30);
        qemu.boot_fresh().unwrap();
        assert!(qemu.is_on());
        assert_eq!(qemu.serial_log(), dir.path().join("logs/serial-1.log"));
        assert!(dir.path().join("work/disk-1.qcow2").is_file());

        qemu.set_link(false).unwrap();
        qemu.set_link(true).unwrap();

        // A guest's port, forwarded to the lab PC once a boot.
        let forwarded = qemu.reach(445, false).unwrap();
        assert_eq!(qemu.reach(445, false).unwrap(), forwarded);
        assert_ne!(qemu.reach(51820, true).unwrap(), 0);

        let image = dir.write("stick.img", "");
        File::options().write(true).open(&image).unwrap().set_len(1 << 20).unwrap();
        let stick = Stick::Image(image);
        qemu.plug_usb(&stick).unwrap();
        assert!(qemu.plug_usb(&stick).unwrap_err().contains("still plugged in"));
        qemu.unplug_usb().unwrap();
        // A blank one: zeros of its size, made where the copies go.
        qemu.plug_usb(&Stick::Blank(2 << 20)).unwrap();
        let blank = dir.path().join("work/stick-2.img");
        assert_eq!(fs::metadata(&blank).unwrap().len(), 2 << 20);
        qemu.unplug_usb().unwrap();
        assert!(!blank.exists(), "a pulled stick's file goes");
        qemu.plug_usb(&stick).unwrap();
        assert_eq!(qemu.take_out_media(), [Ok("USB stick 3 plugged in".to_string())]);
        assert!(qemu.take_out_media().is_empty(), "nothing is left to take out");
        qemu.plug_usb(&stick).unwrap();

        qemu.press_keys(&["shift-a".into(), "ret".into()]).unwrap();
        let shot = dir.path().join("screen.png");
        qemu.screenshot(&shot).unwrap();
        assert_eq!(&fs::read(&shot).unwrap()[..4], b"\x89PNG");
        let dump = dir.path().join("screen.ppm");
        qemu.screen_dump(&dump).unwrap();
        let screen = Image::parse_ppm(&fs::read(&dump).unwrap()).unwrap();
        assert!(screen.width > 0 && screen.height > 0);

        // The pointer: anywhere on the screen, never past its edge. OVMF
        // may change the screen's size as it starts, so each check takes
        // the size the screen has just before it.
        let size = |qemu: &mut Qemu| {
            qemu.screen_dump(&dump).unwrap();
            let screen = Image::parse_ppm(&fs::read(&dump).unwrap()).unwrap();
            (i32::try_from(screen.width).unwrap(), i32::try_from(screen.height).unwrap())
        };
        qemu.point(0, 0).unwrap();
        let (width, height) = size(&mut qemu);
        qemu.point(width - 1, height - 1).unwrap();
        qemu.point(-1, -1).unwrap();
        // Tried again should the screen grow between its size and the point.
        let off = (0..5)
            .find_map(|_| {
                let (width, _) = size(&mut qemu);
                qemu.point(width, 0).err()
            })
            .expect("a point past the screen's edge is refused");
        assert!(off.contains("off the screen"), "{off}");
        qemu.click(Button::Left).unwrap();
        qemu.click(Button::Right).unwrap();

        let error = qemu.run_command("true", None, soon(), None).unwrap_err();
        assert!(error.contains("no key"), "{error}");

        qemu.power(PowerAction::Reset, soon()).unwrap();
        assert!(qemu.is_on());
        qemu.power(PowerAction::Cut, soon()).unwrap();
        assert!(!qemu.is_on());
        assert!(qemu.set_link(true).unwrap_err().contains("off"));

        // On again: the same boot, its disk and serial log kept.
        qemu.power(PowerAction::On, soon()).unwrap();
        assert!(qemu.is_on());
        assert!(qemu.power(PowerAction::On, soon()).unwrap_err().contains("already on"));
        // A card reader, on a boot that asks for one: cards go in and come
        // out, by force, while the reader stays.
        qemu.want_card_reader(Some(Reader::Usb));
        qemu.boot_fresh().unwrap();
        assert!(!dir.path().join("work/disk-1.qcow2").exists(), "the old boot's disk is gone");
        assert!(qemu.remove_card().unwrap_err().contains("no memory card"));
        qemu.insert_card(&stick).unwrap();
        assert!(qemu.insert_card(&stick).unwrap_err().contains("still in the card reader"));
        qemu.remove_card().unwrap();
        qemu.insert_card(&Stick::Blank(2 << 20)).unwrap();
        let card = dir.path().join("work/card-2.img");
        assert_eq!(fs::metadata(&card).unwrap().len(), 2 << 20);
        qemu.remove_card().unwrap();
        // Put back, it holds what it held.
        File::options().write(true).open(&card).unwrap().write_all(b"written").unwrap();
        qemu.reinsert_card().unwrap();
        assert!(qemu.reinsert_card().unwrap_err().contains("still in the card reader"));
        qemu.remove_card().unwrap();
        assert_eq!(&fs::read(&card).unwrap()[..7], b"written");
        qemu.insert_card(&Stick::Blank(1 << 20)).unwrap();
        qemu.remove_card().unwrap();
        assert!(!card.exists(), "only the card taken out last is kept");
        // An SD card reader on PCI: an SD card goes in, padded to a power
        // of two as QEMU's must be, comes out by force and goes back in.
        qemu.want_card_reader(Some(Reader::Sd));
        qemu.boot_fresh().unwrap();
        assert!(qemu.remove_card().unwrap_err().contains("no memory card"));
        qemu.insert_card(&Stick::Blank(3 << 20)).unwrap();
        let sd = dir.path().join("work/card-4.img");
        assert_eq!(fs::metadata(&sd).unwrap().len(), 4 << 20);
        qemu.remove_card().unwrap();
        qemu.reinsert_card().unwrap();
        qemu.remove_card().unwrap();
        qemu.want_card_reader(None);
        // An optical drive, on a boot that asks for one: a disc goes in,
        // is ejected by force, and goes back in; its file is never
        // written.
        let disc = dir.write("disc.iso", "");
        File::options().write(true).open(&disc).unwrap().set_len(1 << 20).unwrap();
        assert!(qemu.insert_disc(&disc).unwrap_err().contains("no optical drive"));
        qemu.want_disc_drive(true);
        qemu.boot_fresh().unwrap();
        assert!(qemu.eject_disc().unwrap_err().contains("no disc"));
        assert!(qemu.reinsert_disc().unwrap_err().contains("no disc was taken out"));
        qemu.insert_disc(&disc).unwrap();
        assert!(qemu.insert_disc(&disc).unwrap_err().contains("still in the optical drive"));
        qemu.eject_disc().unwrap();
        qemu.reinsert_disc().unwrap();
        // Nothing locked it in: its button opens the tray.
        qemu.press_disc_button().unwrap();
        assert!(qemu.press_disc_button().unwrap_err().contains("no disc"));
        qemu.reinsert_disc().unwrap();
        qemu.eject_disc().unwrap();
        assert_eq!(fs::metadata(&disc).unwrap().len(), 1 << 20);
        // A music CD, on a boot whose run has Dukovo's ob, goes in the drive
        // `ob disc-drive` serves: here a stand-in that keeps what it is
        // told and says the disc is not locked.
        let music = dir.write("music.cue", "FILE \"music.bin\" BINARY\n");
        assert!(qemu.insert_disc(&music).unwrap_err().contains("needs Dukovo's ob"));
        let told = dir.path().join("told.txt");
        let ob = dir.write(
            "ob",
            &format!(
                "#!/bin/sh\n[ \"$1\" = disc-drive ] || exit 2\n\
                 while read -r line; do echo \"$line\" >> {}; \
                 [ \"$line\" = locked ] && echo 'locked no'; done\n",
                told.display()
            ),
        );
        fs::set_permissions(&ob, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        qemu.setup.ob = Some(ob);
        qemu.boot_fresh().unwrap();
        assert!(qemu.is_on(), "QEMU takes the drive's usb-redir device");
        qemu.insert_disc(&music).unwrap();
        qemu.press_disc_button().unwrap();
        qemu.reinsert_disc().unwrap();
        qemu.eject_disc().unwrap();
        assert!(qemu.eject_disc().unwrap_err().contains("no disc"));
        qemu.shut_off();
        let told = fs::read_to_string(&told).unwrap();
        let inserted = format!("insert {}", music.display());
        assert_eq!(
            told.lines().collect::<Vec<_>>(),
            [inserted.as_str(), "locked", "button", inserted.as_str(), "take-out"]
        );
        qemu.setup.ob = None;
        qemu.want_disc_drive(false);
        // A floppy drive, on a boot that asks for one: disks go in, a
        // write-protected one read-only, and come out; the one taken out
        // last goes back in as it was.
        let floppy = |holds, protected| Floppy { holds, protected };
        let (small, large) = (FLOPPY_SIZES[0].1, FLOPPY_SIZES[1].1);
        assert!(
            qemu.insert_floppy(&floppy(Stick::Blank(large), false))
                .unwrap_err()
                .contains("no floppy drive")
        );
        qemu.want_floppy_drive(true);
        qemu.boot_fresh().unwrap();
        assert!(qemu.eject_floppy().unwrap_err().contains("no floppy disk"));
        assert!(qemu.reinsert_floppy().unwrap_err().contains("no floppy disk was taken out"));
        qemu.insert_floppy(&floppy(Stick::Blank(large), false)).unwrap();
        assert!(
            qemu.insert_floppy(&floppy(Stick::Blank(large), false))
                .unwrap_err()
                .contains("still in the floppy drive")
        );
        let read_only = |qemu: &mut Qemu| {
            let devices = qemu.qmp().unwrap().execute("query-block", &json!({})).unwrap();
            devices
                .as_array()
                .unwrap()
                .iter()
                .find(|device| device["device"] == FLOPPY_DRIVE)
                .unwrap()["inserted"]["ro"]
                .as_bool()
        };
        assert_eq!(read_only(&mut qemu), Some(false));
        qemu.eject_floppy().unwrap();
        assert_eq!(read_only(&mut qemu), None, "the drive is empty");
        qemu.insert_floppy(&floppy(Stick::Blank(small), true)).unwrap();
        let disk = dir.path().join("work/floppy-2.img");
        assert_eq!(fs::metadata(&disk).unwrap().len(), small);
        assert_eq!(read_only(&mut qemu), Some(true));
        qemu.eject_floppy().unwrap();
        qemu.reinsert_floppy().unwrap();
        assert_eq!(read_only(&mut qemu), Some(true), "still write-protected");
        qemu.eject_floppy().unwrap();
        qemu.insert_floppy(&floppy(Stick::Image(disk.clone()), false)).unwrap();
        assert_eq!(read_only(&mut qemu), Some(false));
        qemu.eject_floppy().unwrap();
        assert!(!disk.exists(), "only the floppy disk taken out last is kept");
        // A disk in the drive at a power cut is out when the machine comes
        // back, its drive empty, and goes back in as it was.
        qemu.insert_floppy(&floppy(Stick::Blank(large), true)).unwrap();
        qemu.power(PowerAction::Cut, soon()).unwrap();
        qemu.power(PowerAction::On, soon()).unwrap();
        assert_eq!(read_only(&mut qemu), None, "the new drive is empty");
        assert!(qemu.eject_floppy().unwrap_err().contains("no floppy disk"));
        qemu.reinsert_floppy().unwrap();
        assert_eq!(read_only(&mut qemu), Some(true));
        qemu.want_floppy_drive(false);

        // A blank CompactFlash card in an IDE adapter, on a boot that asks
        // for one, gone with the boot.
        qemu.want_cf_card(Some(4 << 20));
        qemu.boot_fresh().unwrap();
        let card = qemu.cf_card.clone().unwrap();
        assert_eq!(fs::metadata(&card).unwrap().len(), 4 << 20);
        let devices = qemu.qmp().unwrap().execute("query-block", &json!({})).unwrap();
        let cf = devices.as_array().unwrap().iter().find(|device| device["device"] == CF_DRIVE);
        assert!(cf.unwrap()["inserted"].is_object(), "the card is in its adapter");
        qemu.want_cf_card(None);
        qemu.boot_fresh().unwrap();
        assert!(!card.exists() && qemu.cf_card.is_none());

        // The install stick, with a blank disk of the size asked for; the
        // stick's own file is never written.
        let install = dir.write("install.img", "");
        File::options().write(true).open(&install).unwrap().set_len(1 << 20).unwrap();
        qemu.boot_stick(&install, 1 << 30).unwrap();
        assert!(qemu.is_on());
        assert!(dir.path().join("work/disk-9.qcow2").is_file());
        assert!(qemu.unplug_usb().is_ok(), "the install stick pulls as any stick does");
        assert_eq!(fs::metadata(&install).unwrap().len(), 1 << 20);

        // The install DVD, in the optical drive the test asked for, with a
        // blank disk: in across a power cycle until it is taken out, and
        // never written.
        assert!(qemu.boot_dvd(&install, 1 << 30).unwrap_err().contains("no optical drive"));
        qemu.want_disc_drive(true);
        qemu.boot_dvd(&install, 1 << 30).unwrap();
        assert!(qemu.is_on());
        assert!(dir.path().join("work/disk-10.qcow2").is_file());
        assert!(qemu.insert_disc(&disc).unwrap_err().contains("still in the optical drive"));
        qemu.power(PowerAction::Cut, soon()).unwrap();
        qemu.power(PowerAction::On, soon()).unwrap();
        assert!(qemu.insert_disc(&disc).unwrap_err().contains("still in the optical drive"));
        qemu.eject_disc().unwrap();
        qemu.power(PowerAction::Cut, soon()).unwrap();
        qemu.power(PowerAction::On, soon()).unwrap();
        assert!(qemu.eject_disc().unwrap_err().contains("no disc"), "taken out for good");
        assert_eq!(fs::metadata(&install).unwrap().len(), 1 << 20);
        qemu.want_disc_drive(false);

        // A virtual machine's devices, on a boot that asks for them: the
        // guest agent channel, whose host end takes a connection, and a
        // blank disk on a virtio SCSI adapter, gone with the boot.
        assert!(qemu.guest_agent_socket().is_none());
        qemu.want_hardware(&[Control::GuestAgent, Control::VirtioScsi]);
        qemu.boot_fresh().unwrap();
        let socket = qemu.guest_agent_socket().unwrap();
        std::os::unix::net::UnixStream::connect(&socket).unwrap();
        let scsi = qemu.scsi_disk.clone().unwrap();
        assert!(scsi.is_file());
        let devices = qemu.qmp().unwrap().execute("query-block", &json!({})).unwrap();
        let disk = devices.as_array().unwrap().iter().find(|device| device["device"] == "scsidisk");
        assert!(disk.unwrap()["inserted"].is_object(), "the disk is on its adapter");
        qemu.want_hardware(&[]);
        qemu.boot_fresh().unwrap();
        assert!(qemu.guest_agent_socket().is_none() && qemu.scsi_disk.is_none());
        qemu.shut_off();
        assert!(!qemu.is_on());
        let log = fs::read_to_string(dir.path().join("logs/qemu-1.log")).unwrap();
        assert!(log.starts_with("Starting: qemu-system-x86_64 -M q35"), "{log}");
    }

    #[test]
    fn the_kit_attacker_boots_the_kit_on_the_restricted_private_network() {
        if !wanted() {
            return;
        }
        let dir = TempDir::new("qemu-redteam");
        let mut qemu = start(&dir, Firmware::Bios);
        qemu.segment_port = 41234;
        let kit_dir = dir.path().join("kit");
        dir.write("kit/vmlinuz", "");
        dir.write("kit/rootfs.cpio", "");
        dir.write(
            "kit/kit.toml",
            "kernel = \"vmlinuz\"\ninitrd = \"rootfs.cpio\"\ncmdline = \"console=ttyS0\"\n",
        );
        let kit = RedteamKit::read(&kit_dir).unwrap();
        let after = |words: &[String], flag: &str| {
            let at = words.iter().position(|word| word == flag).unwrap();
            words[at + 1].clone()
        };

        let words = qemu.attacker_arguments(40022, Some((&kit, "ssh-ed25519 AAAA lab\n")));
        assert_eq!(after(&words, "-kernel"), kit_dir.join("vmlinuz").display().to_string());
        assert_eq!(after(&words, "-initrd"), kit_dir.join("rootfs.cpio").display().to_string());
        let append = after(&words, "-append");
        assert!(append.starts_with("console=ttyS0 lab.key="), "{append}");
        assert!(append.ends_with(" lab.addr=10.9.9.2/24"), "{append}");
        assert!(!words.contains(&"-drive".to_string()), "{words:?}");
        let user = words.iter().find(|word| word.starts_with("user,")).unwrap();
        assert_eq!(user, "user,id=lab0,restrict=on,hostfwd=tcp:127.0.0.1:40022-:22");
        let segment = words.iter().find(|word| word.starts_with("socket,")).unwrap();
        assert_eq!(segment, "socket,id=seg0,connect=127.0.0.1:41234");
        assert!(words.iter().any(|word| word.ends_with("netdev=seg0,mac=52:54:00:4c:a1:02")));
        assert!(
            words.iter().any(|word| word.starts_with("file,id=serial0,path=")
                && word.contains("attacker-serial-"))
        );

        // Without a kit the attacker is the Dukovo guest, from a disk.
        let words = qemu.attacker_arguments(40022, None);
        assert!(words.contains(&"-drive".to_string()), "{words:?}");
        assert!(!words.contains(&"-kernel".to_string()), "{words:?}");
        assert!(words.iter().any(|word| word.contains("restrict=on")));
        assert_eq!(after(&words, "-m"), "256M");

        // A kit that unpacks to more than that asks for its own.
        let big = RedteamKit { memory: Some("3G".into()), ..kit };
        let words = qemu.attacker_arguments(40022, Some((&big, "ssh-ed25519 AAAA lab\n")));
        assert_eq!(after(&words, "-m"), "3G");
    }

    /// A machine of `Qemu::new`'s, whose arguments are read and which is
    /// never started; none when QEMU is not installed.
    fn unstarted(dir: &TempDir, secure_boot: bool) -> Option<Qemu> {
        Command::new(QEMU).arg("--version").output().ok()?;
        let mut qemu = start(dir, Firmware::Bios);
        qemu.setup.secure_boot = secure_boot;
        qemu.ovmf = Some(("/ovmf/CODE,x.fd".into(), "/ovmf/VARS.fd".into()));
        Some(qemu)
    }

    #[test]
    fn a_secure_boot_machine_gets_smm_and_a_flash_that_refuses_writes_from_outside_it() {
        let dir = TempDir::new("qemu-secure-arguments");
        let Some(qemu) = unstarted(&dir, true) else { return };
        let words = qemu.arguments();
        let joined = words.join(" ");
        assert!(joined.contains("-M q35 "), "{joined}");
        assert!(joined.contains("-machine smm=on -global"), "{joined}");
        assert!(joined.contains("-global driver=cfi.pflash01,property=secure,value=on"));
        assert!(joined.contains("-global ICH9-LPC.disable_s3=1"), "{joined}");
        // The code stays read-only and the store is writable, as for the
        // plain build, and a comma in a path is doubled.
        assert!(joined.contains("if=pflash,format=raw,readonly=on,file=/ovmf/CODE,,x.fd"));
        assert!(joined.contains("-drive if=pflash,format=raw,file="), "{joined}");
        assert!(joined.contains("vars-0.fd"), "{joined}");
    }

    #[test]
    fn a_machine_without_secure_boot_gets_none_of_its_arguments() {
        let dir = TempDir::new("qemu-plain-arguments");
        let Some(qemu) = unstarted(&dir, false) else { return };
        let joined = qemu.arguments().join(" ");
        for word in ["smm=on", "cfi.pflash01", "disable_s3"] {
            assert!(!joined.contains(word), "{word} in {joined}");
        }
    }

    #[test]
    fn each_fresh_boot_of_a_secure_boot_machine_has_an_empty_variable_store_of_its_own() {
        let dir = TempDir::new("qemu-secure-store");
        let Some(mut qemu) = unstarted(&dir, true) else { return };
        let template = dir.path().join("empty-vars.fd");
        fs::write(&template, b"EMPTY").unwrap();
        qemu.ovmf = Some((PathBuf::from("code.fd"), template.clone()));
        fs::create_dir_all(&qemu.setup.work).unwrap();
        fs::create_dir_all(&qemu.setup.logs).unwrap();
        qemu.next_boot().unwrap();
        let first = qemu.variables();
        // What the guest's enrollment wrote stays through the boot's
        // restarts, and the next fresh boot starts from the template.
        fs::write(&first, b"ENROLLED").unwrap();
        qemu.next_boot().unwrap();
        assert_ne!(qemu.variables(), first);
        assert_eq!(fs::read(qemu.variables()).unwrap(), b"EMPTY");
        assert_eq!(fs::read(&first).unwrap(), b"ENROLLED");
        assert_eq!(fs::read(&template).unwrap(), b"EMPTY");
    }

    #[test]
    fn the_secure_code_is_found_with_the_empty_store_of_its_build() {
        let installed = |present: &'static [&'static str]| {
            move |path: &Path| present.iter().any(|file| path == Path::new(file))
        };
        let found = secure_ovmf(
            None,
            None,
            installed(&[
                "/usr/share/OVMF/OVMF_CODE_4M.secboot.fd",
                "/usr/share/OVMF/OVMF_VARS_4M.fd",
                "/usr/share/OVMF/OVMF_VARS.fd",
            ]),
        );
        assert_eq!(
            found,
            Some((
                "/usr/share/OVMF/OVMF_CODE_4M.secboot.fd".into(),
                "/usr/share/OVMF/OVMF_VARS_4M.fd".into()
            ))
        );
        // Debian's .ms.fd code is the Secure Boot build too, with the
        // plain store, never the .ms.fd one that holds keys.
        let ms = secure_ovmf(
            None,
            None,
            installed(&["/usr/share/OVMF/OVMF_CODE_4M.ms.fd", "/usr/share/OVMF/OVMF_VARS_4M.fd"]),
        );
        assert_eq!(ms.unwrap().0, Path::new("/usr/share/OVMF/OVMF_CODE_4M.ms.fd"));
        // The code of one build is not given the store of another's.
        let code_only = installed(&["/usr/share/OVMF/OVMF_CODE_4M.secboot.fd"]);
        assert_eq!(secure_ovmf(None, None, code_only), None);
        assert_eq!(secure_ovmf(None, None, installed(&[])), None);
    }

    #[test]
    fn the_environment_names_the_secure_code_and_its_store_together() {
        let none = |_: &Path| false;
        assert_eq!(secure_ovmf(Some("/a/code.fd".into()), None, none), None);
        assert_eq!(secure_ovmf(None, Some("/a/vars.fd".into()), none), None);
        assert_eq!(
            secure_ovmf(Some("/a/code.fd".into()), Some("/a/vars.fd".into()), none),
            Some(("/a/code.fd".into(), "/a/vars.fd".into()))
        );
    }

    #[test]
    fn drives_a_bios_machine() {
        if wanted() {
            drive_every_control(Firmware::Bios);
        }
    }

    #[test]
    fn drives_a_uefi_machine() {
        if wanted() {
            drive_every_control(Firmware::Uefi);
        }
    }
}
