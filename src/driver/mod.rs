// SPDX-FileCopyrightText: 2026 The Dukovo contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Machine drivers: the one interface every kind of machine offers.
//!
//! The runner drives every machine through [`Driver`], so a test written
//! against QEMU runs unchanged on a real machine: QEMU's driver is in
//! qemu.rs, real machines with Intel AMT have theirs in amt.rs, real
//! machines on a smart plug theirs in plug.rs, and servers with a BMC that
//! speaks Redfish theirs in redfish.rs (real.rs holds what those share,
//! and remote_screen.rs the VNC screen of AMT and a Dell iDRAC). Each method is one [`Control`] of a machine file; the
//! runner calls only those the machine file says the driver does.
//!
//! [`Control`]: crate::machines::Control

pub mod amt;
pub mod plug;
pub mod qemu;
pub mod real;
pub mod redfish;
pub mod remote_screen;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::bench::Kit;
use crate::machines::{Control, DriverKind, Machine};
use crate::redteam::RedteamKit;
use crate::ssh;
use crate::stop::Stop;
use crate::suite::{BlankDisc, Button, Floppy, PowerAction, Reader, Stick};

/// The machine under test's address on the private lab network an attack
/// runs over. An `attack` step's `{target}` becomes this.
pub const TARGET_ON_SEGMENT: &str = "10.9.9.1";

/// The attacker's address on that same network.
pub const ATTACKER_ON_SEGMENT: &str = "10.9.9.2";

/// The prefix length of the private lab network, 10.9.9.0/24.
pub const SEGMENT_PREFIX_LENGTH: u8 = 24;

/// A machine the runner is driving.
pub trait Driver: Send {
    /// Turns the machine off if it is on, then boots it from a clean disk
    /// holding the image under test, with a new serial log. Returns once
    /// it is powering on; the runner waits for it to be ready.
    fn boot_fresh(&mut self) -> Result<(), String>;

    /// Turns the machine off if it is on, then boots it from the install
    /// stick `stick` (an image the driver never writes to) with a blank
    /// disk of `disk` bytes, for the installer, and a new serial log. The
    /// stick stays in until [`Driver::unplug_usb`] pulls it.
    fn boot_stick(&mut self, stick: &Path, disk: u64) -> Result<(), String>;

    /// As [`Driver::boot_stick`], from the install DVD `dvd` (an ISO the
    /// driver never writes to) in the machine's optical drive, which the
    /// runner asked for with [`Driver::want_disc_drive`]. The disc stays
    /// in until [`Driver::eject_disc`] takes it out.
    fn boot_dvd(&mut self, _dvd: &Path, _disk: u64) -> Result<(), String> {
        Err("this machine's driver cannot start it from a disc".into())
    }

    /// Does a power action. [`PowerAction::Off`] returns once the machine
    /// is off, or fails at `deadline` or when the run is stopped.
    fn power(&mut self, action: PowerAction, deadline: Instant) -> Result<(), String>;

    /// Whether the machine is on.
    fn is_on(&mut self) -> bool;

    /// Whether the runner grows the root of a fresh boot to the end of the
    /// disk before the test starts ([`crate::run::GROW_ROOT`]): a real
    /// machine's disk has room after the image the lab wrote, and QEMU's
    /// disk is made larger than the image for it.
    fn grows_root(&self) -> bool {
        false
    }

    /// Whether the runner sets the clock of a fresh boot to the lab PC's
    /// before the test starts ([`crate::run::set_clock_command`]): a real machine
    /// keeps its real-time clock from one run to the next, and a test that
    /// set it years ahead and failed before putting it back leaves the
    /// next tests a clock past every signature's expiry. A QEMU machine's
    /// clock starts from the lab PC's at each boot.
    fn sets_clock(&self) -> bool {
        false
    }

    /// Whether the runner checks the machine's health after each fresh
    /// boot ([`crate::health`]): a real machine keeps what a test left it,
    /// and a bad setup there fails every test after it.
    fn checks_health(&self) -> bool {
        false
    }

    /// Writes a line to the driver's own log, when it keeps one.
    fn note(&mut self, _line: &str) {}

    /// The current boot's serial log, which grows while the machine runs.
    fn serial_log(&self) -> &Path;

    /// Plugs the network cable in or pulls it.
    fn set_link(&mut self, up: bool) -> Result<(), String>;

    /// Plugs in a USB stick: a copy of an image, or a blank one.
    fn plug_usb(&mut self, stick: &Stick) -> Result<(), String>;

    /// Pulls the USB stick out.
    fn unplug_usb(&mut self) -> Result<(), String>;

    /// Says whether the next [`Driver::boot_fresh`] gives the machine an
    /// empty card reader, and which kind, which [`Driver::insert_card`]
    /// puts cards in. The runner calls it before booting a test with card
    /// or sd steps, and with `None` before one without, so that the
    /// reader, an empty drive, is there only when it is wanted (it would
    /// show up in a disk test). A driver whose machines have their own
    /// reader ignores it.
    fn want_card_reader(&mut self, _reader: Option<Reader>) {}

    /// Puts a memory card in the card reader: a copy of an image, or a
    /// blank one.
    fn insert_card(&mut self, _card: &Stick) -> Result<(), String> {
        Err("this machine's driver cannot put a card in its reader".into())
    }

    /// Takes the memory card out of the card reader, by force: whether or
    /// not the machine let it go.
    fn remove_card(&mut self) -> Result<(), String> {
        Err("this machine's driver cannot take a card out of its reader".into())
    }

    /// Puts the memory card taken out last back in the card reader,
    /// holding what the machine wrote on it.
    fn reinsert_card(&mut self) -> Result<(), String> {
        Err("this machine's driver cannot put a card in its reader".into())
    }

    /// Says whether the next [`Driver::boot_fresh`] gives the machine an
    /// empty optical drive, which [`Driver::insert_disc`] puts discs in,
    /// as [`Driver::want_card_reader`] says of a card reader.
    fn want_disc_drive(&mut self, _yes: bool) {}

    /// Puts a disc holding `image` in the optical drive.
    fn insert_disc(&mut self, _image: &Path) -> Result<(), String> {
        Err("this machine's driver cannot put a disc in its drive".into())
    }

    /// Puts a blank disc of the kind `disc` in the optical drive, a
    /// burner, for the machine to write. It holds what the machine burned
    /// until it is taken out.
    fn insert_blank_disc(&mut self, _disc: BlankDisc) -> Result<(), String> {
        Err("this machine's driver cannot put a blank disc in its drive".into())
    }

    /// Takes the disc out of the optical drive, by force: whether or not
    /// the machine let it go.
    fn eject_disc(&mut self) -> Result<(), String> {
        Err("this machine's driver cannot take a disc out of its drive".into())
    }

    /// Puts the disc taken out last back in the optical drive.
    fn reinsert_disc(&mut self) -> Result<(), String> {
        Err("this machine's driver cannot put a disc in its drive".into())
    }

    /// Presses the optical drive's eject button: a drive whose disc the
    /// machine locked in keeps it and asks the machine to let it go; one
    /// the machine did not lock opens its tray, and the disc is taken out.
    fn press_disc_button(&mut self) -> Result<(), String> {
        Err("this machine's driver cannot press its drive's eject button".into())
    }

    /// Says whether the next [`Driver::boot_fresh`] gives the machine an
    /// empty floppy drive, which [`Driver::insert_floppy`] puts disks in,
    /// as [`Driver::want_card_reader`] says of a card reader.
    fn want_floppy_drive(&mut self, _yes: bool) {}

    /// Says whether the next [`Driver::boot_fresh`] gives the machine a
    /// blank CompactFlash card of this many bytes in an IDE adapter, as
    /// [`Driver::want_card_reader`] says of a card reader. A real
    /// machine's card is in its adapter already.
    fn want_cf_card(&mut self, _bytes: Option<u64>) {}

    /// Says which of a virtual machine's devices ([`crate::suite::HARDWARE`])
    /// the next [`Driver::boot_fresh`] gives the machine, for a test that
    /// asks for them; none, for the rest.
    fn want_hardware(&mut self, _hardware: &[Control]) {}

    /// Puts a floppy disk in the floppy drive: a copy of an image, or a
    /// blank one, write-protected or not.
    fn insert_floppy(&mut self, _floppy: &Floppy) -> Result<(), String> {
        Err("this machine's driver cannot put a floppy disk in its drive".into())
    }

    /// Takes the floppy disk out of the floppy drive, by force: whether or
    /// not the machine let it go.
    fn eject_floppy(&mut self) -> Result<(), String> {
        Err("this machine's driver cannot take a floppy disk out of its drive".into())
    }

    /// Puts the floppy disk taken out last back in the floppy drive,
    /// holding what the machine wrote on it.
    fn reinsert_floppy(&mut self) -> Result<(), String> {
        Err("this machine's driver cannot put a floppy disk in its drive".into())
    }

    /// Takes out whatever a test left in the machine's USB port, card
    /// reader, optical drive or floppy drive, so that the next test, which
    /// shares the boot, finds them empty: a second USB stick cannot be
    /// plugged in while the first is. Gives each thing taken out as the
    /// test left it ("USB stick 4 plugged in"), or why it would not come
    /// out. A driver whose media a person handles leaves them where they
    /// are.
    fn take_out_media(&mut self) -> Vec<Result<String, String>> {
        Vec::new()
    }

    /// Presses each key combination in turn.
    fn press_keys(&mut self, combos: &[String]) -> Result<(), String>;

    /// Moves the pointer to pixel (`x`, `y`) of the screen, each found
    /// by [`pixel`].
    fn point(&mut self, x: i32, y: i32) -> Result<(), String>;

    /// Presses `button` and lets it go.
    fn click(&mut self, button: Button) -> Result<(), String>;

    /// Saves the screen as a PNG file at `to`.
    fn screenshot(&mut self, to: &Path) -> Result<(), String>;

    /// Saves the screen as a binary PPM file at `to`, for reading its text.
    fn screen_dump(&mut self, to: &Path) -> Result<(), String>;

    /// How far a pixel of [`Driver::screen_dump`] may stray in brightness
    /// (0 to 255) from what the machine drew: 0 where the dump is the
    /// machine's own pixels (QEMU's screen, AMT's remote screen), more where
    /// it is a picture of its video output (a capture stick).
    fn screen_noise(&self) -> u8 {
        0
    }

    /// Runs `command` on the machine as the lab account, with `input` as
    /// its standard input (none: empty), stopping it at `deadline`, or
    /// sooner when the run is stopped or `stall` says it has gone quiet
    /// (the output's status is then none). Fails when there is no way to
    /// run it: the machine is off, or the lab has no key.
    fn run_command(
        &mut self,
        command: &str,
        input: Option<&str>,
        deadline: Instant,
        stall: Option<&ssh::Stall>,
    ) -> Result<ssh::Output, String>;

    /// Says whether the next [`Driver::boot_fresh`] gives the machine a
    /// second network port on a private network of its own, for an
    /// attacker to reach it on. The runner calls it before booting a test
    /// that attacks, and with `false` before one that does not, so the
    /// port is there only when it is wanted (an idle one would show up in
    /// a network test). A driver with no attacker ignores it.
    fn want_attacker(&mut self, _yes: bool) {}

    /// Says whether the attacker of the next boot is the red-team kit's
    /// Linux (`attacker = "linux"`) rather than a Dukovo guest. The runner
    /// calls it with every [`Driver::want_attacker`]; a driver with no
    /// attacker ignores it.
    fn want_linux_attacker(&mut self, _yes: bool) {}

    /// Brings the attacker up on the private network, if it is not up
    /// already, so [`Driver::attack`] can run commands on it. Fails when
    /// this machine has no attacker, or it does not come up by `deadline`.
    fn start_attacker(&mut self, _deadline: Instant) -> Result<(), String> {
        Err("this machine has no attacker".into())
    }

    /// Runs `command` on the attacker, with `input` as its standard input,
    /// and gives back what it printed. As [`Driver::run_command`], but on
    /// the attacker rather than the machine under test.
    fn attack(
        &mut self,
        _command: &str,
        _input: Option<&str>,
        _deadline: Instant,
    ) -> Result<ssh::Output, String> {
        Err("this machine has no attacker".into())
    }

    /// The lab PC's address as the machine sees it, which a test's `run`
    /// steps reach the lab PC's servers at (`{peer}`); none when the lab
    /// PC is not on the machine's network.
    fn peer_address(&self) -> Option<String> {
        None
    }

    /// The machine's address as the lab PC reaches it (`{machine}`).
    fn machine_address(&self) -> Option<String> {
        None
    }

    /// The address of the machine's Intel AMT on the lab network
    /// (`{amt}`), on a machine that has it.
    fn amt_address(&self) -> Option<String> {
        None
    }

    /// The URL of the machine's Intel AMT's web server (`{amt-web}`), on a
    /// machine that has it.
    fn amt_web(&self) -> Option<String> {
        None
    }

    /// The lab PC's end of the machine's QEMU guest agent channel
    /// (`{guest-agent}`), a Unix socket, on a boot that has one.
    fn guest_agent_socket(&self) -> Option<PathBuf> {
        None
    }

    /// The lab PC's port that reaches the machine's `port` (UDP when
    /// `udp`, else TCP) at [`Driver::machine_address`], for the lab PC's
    /// clients to reach a server of the machine's (`{machine-port:N}`).
    /// A driver that forwards a port of the lab PC's does so now, for the
    /// rest of this boot; one whose machine is on the lab PC's network
    /// gives `port` itself.
    fn reach(&mut self, _port: u16, _udp: bool) -> Result<u16, String> {
        Err("the lab PC cannot reach this machine's ports".into())
    }

    /// The `sh` command that forwards the lab PC's loopback port
    /// `local_port` to the machine's own `port`, which the browser steps
    /// open pages through: a page opened by an address the machine does not
    /// know itself by fails the checks that need a name (a passkey's, a
    /// certificate's `localhost`). None when the lab PC's loopback already
    /// reaches the machine's ports, as a QEMU machine's does.
    fn loopback_forward(&mut self, _local_port: u16, _port: u16) -> Result<Option<String>, String> {
        Ok(None)
    }

    /// How many times longer than on real hardware tests may take here.
    fn slowdown(&self) -> u32;

    /// How much longer than booting the image a fresh boot may take here:
    /// a real machine's disk is written first. The runner adds it to the
    /// time limit of a test that boots afresh, so a test's limit is for
    /// the test, wherever it runs.
    fn boot_time(&self) -> Duration {
        Duration::ZERO
    }

    /// Whether [`Driver::linux_twin`] boots Linux on the machine itself,
    /// ending the boot the test was in, so the runner boots afresh after
    /// it. A machine that can set its boot aside and come back to it
    /// (QEMU, which pauses it) says no.
    fn twin_ends_boot(&self) -> bool {
        false
    }

    /// Boots Linux from `kit` on a machine set up as this one is, and
    /// returns what it printed on its serial console, which is also kept
    /// in `log`, once it printed the kit's done line. The machine under
    /// test does nothing meanwhile, so the two never share the CPUs. Fails
    /// when Linux ends without the done line, at `deadline`, or when the
    /// run is stopped.
    fn linux_twin(&mut self, kit: &Kit, log: &Path, deadline: Instant) -> Result<String, String>;

    /// Whether numbers measured here measure an emulator rather than the
    /// machine: QEMU without KVM. Performance tests are not held to
    /// Linux's there.
    fn emulated(&self) -> bool;

    /// Turns the machine off at once and lets go of what it holds. The
    /// runner calls it when the run ends, also on failure, save on a canary
    /// that started.
    fn shut_off(&mut self);

    /// Lets go of what it holds and leaves the machine running: a canary's
    /// run ends so once it started. A virtual machine ends with its run
    /// all the same.
    fn leave_on(&mut self);
}

/// What a driver is given to work with.
pub struct Setup {
    /// The image under test. Drivers never write to it.
    pub image: PathBuf,
    /// The bundle's `logs/<machine>/`, for serial and driver logs.
    pub logs: PathBuf,
    /// A folder for disks and other large files the bundle does not keep.
    pub work: PathBuf,
    /// A short folder for Unix sockets, whose paths may not pass 107 bytes.
    pub sockets: PathBuf,
    /// The lab key, for machines with an SSH channel.
    pub key: Option<PathBuf>,
    /// The Linux the attacker boots from for tests that say
    /// `attacker = "linux"`, when the run was given it.
    pub redteam: Option<RedteamKit>,
    /// Dukovo's ob, whose `ob disc-drive` is a QEMU machine's drive of
    /// music CDs, when the run was given it.
    pub ob: Option<PathBuf>,
    /// Whether the machine starts with Secure Boot on, as its machine
    /// file's `secure_boot` says.
    pub secure_boot: bool,
    /// Set when the run is stopped: long waits end early.
    pub stop: Stop,
}

/// Starts the driver for `machine`. The machine stays off until
/// [`Driver::boot_fresh`].
pub fn start(machine: &Machine, setup: Setup) -> Result<Box<dyn Driver>, String> {
    match machine.driver {
        DriverKind::Qemu => {
            let settings = machine.qemu.clone().unwrap_or_default();
            Ok(Box::new(qemu::Qemu::new(settings, setup)?))
        }
        DriverKind::Amt => {
            let settings = machine.amt.clone().ok_or("an amt machine has no [amt] settings")?;
            Ok(Box::new(amt::AmtDriver::new(settings, setup)?))
        }
        DriverKind::Plug => {
            let settings = machine.plug.clone().ok_or("a plug machine has no [plug] settings")?;
            Ok(Box::new(plug::PlugDriver::new(settings, setup)?))
        }
        DriverKind::Redfish => {
            let settings =
                machine.redfish.clone().ok_or("a redfish machine has no [redfish] settings")?;
            Ok(Box::new(redfish::RedfishDriver::new(settings, setup)?))
        }
    }
}

/// A pixel along one side of a screen `size` pixels long: counted from
/// the top or left edge, or, when negative, back from the bottom or right
/// edge (-1 is the last pixel), so that a test can point at a corner of a
/// screen of any size. `None` when it is off the screen.
pub fn pixel(at: i32, size: u32) -> Option<u32> {
    let pixel = if at < 0 { size.checked_sub(at.unsigned_abs())? } else { at.unsigned_abs() };
    (pixel < size).then_some(pixel)
}

#[cfg(test)]
mod tests {
    use super::pixel;

    #[test]
    fn a_negative_pixel_counts_back_from_the_far_edge() {
        assert_eq!(pixel(0, 1920), Some(0));
        assert_eq!(pixel(1919, 1920), Some(1919));
        assert_eq!(pixel(1920, 1920), None);
        assert_eq!(pixel(-1, 1920), Some(1919));
        assert_eq!(pixel(-1920, 1920), Some(0));
        assert_eq!(pixel(-1921, 1920), None);
    }
}
