<!--
SPDX-FileCopyrightText: 2026 The Dukovo contributors
SPDX-License-Identifier: Apache-2.0 OR MIT
-->

# Test files

Each lab test is one TOML file in Dukovo's repository, at
`lab/tests/<category>/<name>.toml`. The folder is the category and the
file name is the test's name, so `lab/tests/network/link-pull.toml` is the
test `network/link-pull`. A new file shows up in `dukovo-lab list` and
the runner page with no other change.

```toml
about = "The network cable comes out and goes back in, and the network comes back"
time = "3m"          # the longest the test may take, boot included
fresh = false        # true: boot afresh for this test
own_boot = false     # true: boot afresh, and share the boot with no test after
small_root = false   # true: keep the lab image's small root, on a boot of its own

[[step]]
link = "down"
[[step]]
wait = "10s"
[[step]]
link = "up"
[[step]]
run = "ip link"
expect = "LOWER_UP"
expect_not = "NO-CARRIER"
```

## Keys

| Key | Required | Meaning |
| --- | --- | --- |
| `about` | yes | What the test checks, in one line. |
| `time` | yes | The longest it may take on KVM or real hardware: a whole number and `s`, `m` or `h`, at most `192h` (eight days), for a server's week-long soak. QEMU without KVM multiplies it by the machine's `tcg_slowdown`. On a real machine, the time to write its disk before a fresh boot is added. |
| `fresh` | no | `true` boots the machine afresh, from a clean disk, for this test. Otherwise a test shares the boot the test before it left, when that test passed. |
| `own_boot` | no | `true` gives the test a boot of its own: afresh, as `fresh` does, and not shared with the test after it, for a test that leaves the machine as no later test should find it (as one that turns on a catalog, whose installs bind apps to it for good). |
| `small_root` | no | `true` keeps the lab image's own root, 512 MiB, for this test: on a real machine the lab grows the root to the end of the disk after each fresh boot, so a test that fills the disk would write the whole disk, and with `small_root` it fills 512 MiB. The lab does not grow the root, and its health check does not hold the small root to the space a grown one has. The test boots afresh and its boot is not shared, as the next test expects a grown root. It changes nothing on QEMU beyond the boot of its own. |
| `boot` | no | `"image"` (the default) boots the image under test. `"stick"` boots the install stick with a blank disk, and `"dvd"` the install DVD in the optical drive: see [Installer tests](#installer-tests). |
| `disk` | no | With `boot = "stick"` or `"dvd"`, the blank disk's size: `8G` by default, from `1G` to `2048G`. |
| `host_needs` | no | Programs the test's `host` steps run on the lab PC, as `["krb5kdc", "kdb5_util"]`. A lab PC without one skips the test and names it: see [The lab PC as a peer](#the-lab-pc-as-a-peer). |
| `cf` | no | A CompactFlash card in an IDE adapter for the test to format, of this size, from `1M` to `128G`: see [CompactFlash tests](#compactflash-tests). |
| `hardware` | no | A virtual machine's devices the test needs, which its boot gives the machine: `guest-agent` (a QEMU guest agent channel, whose host end a host step reaches as `{guest-agent}`) and `virtio-scsi` (a blank 1 GiB disk on a virtio SCSI adapter). The test boots afresh with them and its boot is not shared. A machine that cannot give them, as a real one, skips the test. |
| `attacker` | no | Which machine `attack` steps run on: `"image"`, a second Dukovo guest (the default), or `"linux"`, Linux from the run's red-team kit. Without `--redteam` a `"linux"` test is skipped. See [The red-team kit](#the-red-team-kit). |
| `kit` | no | The kit of the run's `--kit` that the Linux twin of this test boots, such as `"desktop"`, in place of `--linux`'s: lower-case letters, digits and dashes, only in a test with a `bench` or `measure` step. A run without that kit skips those steps. See [Performance tests](#performance-tests). |
| `only_by_name` | no | `true` runs the test only when a run names its id, on the command line, in a preset or in a schedule. `--all` and a category leave it out, and a preset that names its category does not include it. `list` and the runner page show it as "(only by name)". For a test that takes days. |
| `stall` | no | How long a `run` step or a wait for console text may be silent before it ends as stalled: a length of time as `time` is written, or `"off"`. Three minutes by default. See [Steps that go silent](#steps-that-go-silent). |
| `[[step]]` | at least one | The steps, in order. |

## Categories

`categories.toml` beside the category folders names the categories, in
the order lists and the runner page show them, and the title the page
gives each. A category is a folder; a folder it does not name is an
error, so a test can't hide in a folder no list shows.

```toml
[[category]]
name = "network"                 # the folder: letters, digits, dashes
title = "Network"                # what lists and the page show, 40 characters at most
about = "Addresses, routes, names, ports, the firewall and the cable"
```

A suite with no `categories.toml` gets the built-in list: `boot`,
`drivers`, `features`, `performance`, `stress`, `security`, `console`,
`web` and `desktop`. Dukovo's suite names its own; add a category there
when a new kind of test needs one.

## Steps

Each step has exactly one action key, and only the options that go with it.

| Action | Options | Does | Control |
| --- | --- | --- | --- |
| `run = "<command>"` | `exit` (default 0), `expect`, `expect_not`, `root`, `input`, `or_skip` | Runs the command over SSH as the `lab` account, or as root with `root = true` (see below). Passes when it exits with `exit` and its output (standard output and errors together) holds every `expect` text and no `expect_not` text. Each of those is a string or a list of strings. `input` is the command's standard input, at most 16 KiB, where `{password}` is the lab password: a file's text for `cat > file`, or a password a command asks for. With `or_skip`, a command that does not pass skips the test with that reason, not fails it (see [Tests for one kind of machine](#tests-for-one-kind-of-machine)). | ssh |
| `bench = "<command>"` | `rows` (required), `limit` (default 1.00), `root` | Runs a benchmark program over SSH and holds each of its `rows` to the same row on the machine's Linux twin: passes when Dukovo takes at most `limit` times Linux's time per operation (see [Performance tests](#performance-tests)). | ssh, linux |
| `measure = "<command>"` | `root` | Runs a benchmark program over SSH after the machine's Linux twin has measured, and keeps every `BENCH` row it prints in the step's note. Passes when the program exits 0 and printed at least one row; it never holds a row to Linux's (see [Measuring without a bar](#measuring-without-a-bar)). | ssh, linux |
| `attack = "<command>"` | `exit` (default 0), `expect`, `expect_not`, `root` | Runs the command on the attacker, a second machine on a private network only it and the machine under test share, and holds its output as `run` does. `{target}` in the command, `expect` or `expect_not` becomes the machine's address on that network. See [Attack tests](#attack-tests-the-security-range). | attack |
| `host = "<command>"` | `exit` (default 0), `expect`, `expect_not`, `root`, `input`, or `background` and `ready` | Runs the command on the lab PC, in a folder of the test's own, and holds it as `run` does; with `background = true`, starts a server there that runs until the test ends, waiting until its output holds `ready` when given. See [The lab PC as a peer](#the-lab-pc-as-a-peer). | peer |
| `browser = "<script>"` | `engines`, `port` | Opens the page the machine serves in real browsers on the lab PC, one engine after another, and runs `script`, a `.mjs` file in the test's folder, against it. Passes when the script ends in every engine that runs; an engine the lab PC does not have, or cannot start, is skipped. See [Browser tests](#browser-tests). | peer |
| `serial = "<text>"` | `early` | Waits for the text on the serial console, after the last text a step found. A test that booted the machine searches its whole boot; a test sharing a boot sees only what came after it started; after `power = "on"` or `"reset"`, only what the new boot printed. `early = true` says the text comes from the firmware, GRUB, or the system before its network is up or after it goes down (its last lines before a power-off): a console that starts with the network, a plug machine's netlog, never shows it, so the step needs `early-console` and a machine without it skips the test rather than waiting out its limit. | serial, or early-console with `early` |
| `power = "on"` | | Powers the machine on. | power |
| `power = "off"` | | Presses the power button and waits until the machine is off. Fails if it is still on at the time limit. | button |
| `power = "button"` | | Presses the power button and goes on at once. | button |
| `power = "reset"` | | Presses reset. | power |
| `power = "cut"` | | Pulls the power cord: the system gets no warning. | cord |
| `link = "down"` or `"up"` | | Pulls or plugs in the network cable. | link |
| `usb = "plug"` | `image` or `blank` | Plugs in a USB stick: a copy of `image`, a file in the test's folder, or with `blank = "64M"` an empty stick of that size, from `1M` to `4G` (`K`, `M` or `G`). | usb |
| `usb = "unplug"` | | Pulls the stick out. A stick, card or disc a test leaves in is taken out by the lab when the test ends on a QEMU machine, so the next test that shares the boot starts with the ports empty; the test's log says so. On a real machine a person plugs and pulls, and what they leave stays. | usb |
| `card = "insert"` | `image` or `blank` | Puts a memory card in the card reader: a copy of `image`, or with `blank = "64M"` an empty card of that size, as `usb = "plug"` takes them. The reader stays plugged in; only the card comes and goes. See [Card reader tests](#card-reader-tests). | card |
| `card = "remove"` | | Takes the card out of the reader, whether or not the machine let go of it. | card |
| `card = "reinsert"` | | Puts the card taken out last back in, holding what the machine wrote on it. | card |
| `sd = "insert"`, `"remove"`, `"reinsert"` | as `card` | As `card`, in the machine's own SD card slot, on PCI as a laptop's is, instead of a USB card reader. See [SD card slot tests](#sd-card-slot-tests). | sd |
| `disc = "insert"` | `image` or `blank` | Puts a disc in the optical drive: `image`, a disc image (an ISO) in the test's folder, which the machine only reads, or a music CD's cue sheet; or with `blank = "cd-r"` a blank disc of that kind for the machine to burn: `cd-r`, `cd-rw`, `dvd-r`, `dvd+r`, `dvd+rw`, `bd-r` or `bd-re`. See [Optical drive tests](#optical-drive-tests) and [Disc burning tests](#disc-burning-tests). | disc, or burner with `blank` |
| `disc = "eject"` | | Opens the drive's tray and takes the disc out, whether or not the machine let go of it. | disc |
| `disc = "reinsert"` | | Puts the disc taken out last back in. | disc |
| `disc = "button"` | | Presses the drive's eject button: a drive whose disc the machine locked in keeps it and asks the machine to let it go; one the machine did not lock opens, and the disc is taken out. | disc |
| `floppy = "insert"` | `image` or `blank`, `protected` | Puts a floppy disk in the floppy drive: a copy of `image`, a 720 KB or 1.44 MB disk image in the test's folder, or with `blank = "720K"` or `"1.44M"` an unformatted disk of that size. With `protected = true` its write-protect tab is open, and the drive writes nothing to it. See [Floppy drive tests](#floppy-drive-tests). | floppy |
| `floppy = "eject"` | | Takes the disk out of the drive, whether or not the machine let go of it. | floppy |
| `floppy = "reinsert"` | | Puts the disk taken out last back in, holding what the machine wrote on it, its tab as it was. | floppy |
| `keys = ["ctrl-alt-delete"]` | | Presses each combination in turn: QEMU key names joined by `-`. | keys |
| `type = "<text>"` | | Types the text on a US keyboard: `\n` is Enter, and `{password}` types the lab password, which is never shown or kept. A character with no key on a US keyboard is an error when the suite loads. | keys |
| `point = [x, y]` | | Moves the pointer to that pixel of the screen, counted from its top left corner. A negative number counts back from the right or bottom edge, so `[-1, -1]` is the bottom right corner of a screen of any size. An error if the screen is smaller. | mouse |
| `click = "left"` | | Presses a pointer button where the pointer is and lets it go: `left`, `right` or `middle`. | mouse |
| `screen = "<text>"` | | Waits until the screen shows the text, a string or a list of strings that must all show, each within one row (see [Reading the screen](#reading-the-screen)). | screen |
| `screen_gone = "<text>"` | | Waits until the screen no longer shows the text. | screen |
| `screenshot = "<name>"` | | Keeps the screen in the bundle as `screenshots/<machine>/<category>-<test>-<name>.png`, and, when the run has the console's fonts, its text beside it as `.txt`. | screen |
| `wait = "ready"` | | Waits until the machine has booted, its ready line anywhere in the boot going now (since the last `power = "on"` or `"reset"`, even if a `serial` step found it), and, when it has an SSH channel, SSH answers. Use it after `power = "on"` or `"reset"`, and after a restart from inside, as `reboot`, with a `serial` step for the new boot's ready line first. | |
| `wait = "off"` | | Waits until the machine turns itself off, as after `poweroff`. Fails if it is still on at the time limit. | power |
| `wait = "<time>"` | | Waits that long. | |

Every test also needs `power` and `serial`, for the boot it starts with.

## Steps a machine may lack

A step that needs a control of the machine itself (`power`, `link`,
`usb`, `card`, `sd`, `disc`, `floppy`, `keys`, `type`, `point`, `click`,
`screen`, `screen_gone`, `screenshot`) may say `optional = true`. The
other steps run over channels every machine that runs the test has, and
the suite refuses `optional` on them: "optional is only for a step that
needs a control".

Without `optional`, a machine that lacks the control skips the whole
test. With it, the control does not count when the lab decides whether
the machine fits the test, and the step is left out where the machine
lacks it: its record says "left out: qemu has no link", or, for a control
a person does, "left out: optiplex needs a person for link, and the run
has no --with-person". Its result is a pass, and the test goes on.

```toml
[[step]]
link = "down"
optional = true    # a machine with no cable to pull still runs the rest
```

## Keeping a step's output

A `run`, `attack` or `host` step with `save = "<name>"` keeps its output,
trimmed of white space at both ends, once it passes. Later steps of the
same test write `{saved:<name>}` in their command, `input`, `expect` or
`expect_not`, and the output takes its place. This carries a value one
step made to a step on another machine: a session cookie or a token the
machine printed, which an `attack` step then presents from the attacker.
A name is `a-z`, `0-9` and `-`. A `{saved:<name>}` that no earlier step of
the test kept is an error when the suite loads, and what a step keeps
goes when the test ends. The value shows in the log where the command
that holds it does, so keep only values of the test's own accounts.

```toml
[[step]]
run = "reader-token"
save = "token"
[[step]]
attack = "curl -s -H 'Authorization: Bearer {saved:token}' http://{target}/"
```

## Steps that go silent

A `run` step whose command prints nothing, while the machine's console
shows no new line either, is hung more often than at work. Rather than
wait out the test's time limit, the step ends as failed after the stall
time, ten minutes unless the test says otherwise (a suite piped through
`tail` prints only at its end), with a reason that starts `stalled: no
output for 10 min`. It then names the console's last line and shows what
the command had printed, so the hang can be found. A `serial` step stalls
the same way when the console shows no new line for three minutes while
it waits for its text. A stall is a failure of the test,
as a hang is Dukovo's.

A step that is quiet by nature takes a longer time, or turns the check
off, with `stall` on the test or on the step; a step's own `stall` wins
over the test's:

```toml
about = "A long job that prints only when it ends"
time = "30m"
stall = "10m"            # every run and serial step of this test

[[step]]
run = "sh -c 'sleep 900; echo done'"
stall = "off"            # this one never stalls
```

`stall` goes only with `run` and `serial`. These steps never stall, as
they are quiet by design or watch something else: `wait` (a time, `"ready"` or
`"off"`), a boot (a fresh boot, the install stick or DVD, the Linux twin),
`bench`, `measure`, `power`, `link`, the media steps, `keys`, `type`, `point`,
`click`, the steps that read the screen, a step a person does, and the
steps that run on the lab PC or the attacker (`host`, `attack`,
`browser`). The command that grows the root, sets the clock and checks the
machine's health after a fresh boot is not a step, and never stalls.

## Running as root

Root never signs in over SSH, and elevate always asks for a password, so
a `run`, `bench` or `measure` step with `root = true` runs its command as
`elevate -S <command>` and gives elevate the lab password on its standard input (ADR 0408 in
Dukovo's repository). `dukovo-lab key` makes the password beside the lab
key, `~/.config/dukovo-lab/lab_password`, and `ob image --lab` puts its
hash in the image. The password never leaves the lab PC: anything a
command prints has it replaced by `********` before it is shown or kept.
Without the file, a run that picks a root step stops before it starts
and says how to make one.

Only the first command is elevated: in `run = "a | b"` only `a` runs as
root. To run a pipeline, redirection or several commands as root, hand
them to a shell: `run = "sh -c 'mkfs-fat /devices/sdb && fsck-fat -n /devices/sdb'"`.

```toml
[[step]]
run = "service --status-all"
root = true
expect = "[ + ]  sshd"
```

## Tests for one kind of machine

A test of what only some machines have, such as Azure's or VMware's
devices, starts with a `run` step that checks the machine is of that
kind, with `or_skip` giving the reason the test is skipped elsewhere. A
command that ends but does not pass skips the test, with what the check
found below the reason; one SSH cannot run, or that is still running at
the time limit, fails as any step does. Put the check first: a test
skipped at its first step changed nothing, so the next test goes on in
the same boot.

```toml
[[step]]
run = "cat /kernel/class/dmi/id/sys_vendor"
expect = "VMware"
or_skip = "needs a VMware machine"
```

## Reading the screen

`screen` and `screen_gone` read the console's text from a screenshot,
with no OCR: Dukovo's console says on the serial console where its cells
are (`consoled: console of 160x50 cells with font 8x16 at (0, 0)`), and
each cell's lit pixels are looked up in the console's own fonts, which
`ob lab` passes with `--fonts`. A cell no font draws, such as the
cursor, reads as `?`. A run without fonts skips tests that read the
screen and says how to get them.

A step polls the screen twice a second until the text shows, or is gone,
or the test's time runs out. A failing step shows what the screen held
then. A boot that reaches the machine's ready line without the kernel
saying where the console's cells are has no screen to read, as on a real
machine with no monitor or display emulator plug, and the step fails at
once and says so. Text stays on the screen as it scrolls up, so wait for something
new: to wait for a command's output and not the command line that typed
it, split a label in two in the command, as
`type = "echo \"in\"\": $(whoami)\"\n"` then `screen = "in: lab"`.

```toml
[[step]]
screen = "Name:"
[[step]]
type = "lab\n"
[[step]]
screen = "Password:"
[[step]]
type = "{password}\n"
[[step]]
screen = "lab@dukovo ~ $"
```

A test that types `{password}` needs the lab password, as a root step
does (see [Running as root](#running-as-root)).

## Installer tests

A test with `boot = "stick"` starts from the install stick, which `ob
lab` builds and passes with `--stick`: the machine boots with the stick
plugged in and first in the boot order, and a blank disk of `disk`'s
size. The runner waits for nothing, as an installer has no SSH; the
test's steps drive the installer's screens and check them. `usb =
"unplug"` pulls the stick, after which the machine boots from the disk.
The test after it boots afresh from the image under test, as the disk no
longer holds it. A run without a stick skips these tests and says why.

A test with `boot = "dvd"` starts the same way from the install DVD, an
ISO that `ob lab` builds with `ob image --iso` and passes with `--dvd`
(ADR 0433 in Dukovo's repository): the machine has an optical drive
holding the disc, first in the boot order, and the blank disk. `disc =
"eject"` takes the disc out, after which the machine boots from the
disk. Such a test uses the optical drive, as an [optical drive
test](#optical-drive-tests) does, so it runs on machines whose driver
puts discs in.

```toml
about = "The installer erases a blank disk and installs Dukovo"
time = "30m"
boot = "stick"

[[step]]
screen = ["Step 1 of 5", "How do you want to install?"]
[[step]]
keys = ["ret"]
```

## Performance tests

A `bench` step measures Dukovo against Linux on the same machine. Its
command is a benchmark program that prints lines in the format of
Dukovo's benchmark programs and `ob bench`:

```text
BENCH name=<row> ns=<nanoseconds per operation> iterations=<count>
```

Linux's numbers come from the machine's Linux twin: a Linux kernel and
an initramfs (the Linux kit) booted on a machine set up the same way,
whose first program runs the same benchmarks built for Linux, prints the
same lines on the serial console, and then says it is done. `ob lab`
builds the kit from the Linux kernel `ob bench` holds Dukovo to (ADR
0290 in Dukovo's repository) and passes `--linux`, so the lab and CI
measure against the same Linux and the same benchmark code.

```toml
[[step]]
bench = "/system/tests/posix/bench"
rows = ["posix_fork_wait", "posix_fork_exec_wait"]
```

- Each row passes when Dukovo's time is at most `limit` times Linux's:
  1.00 by default, parity, the bar every row of `ob bench` is held to.
  `limit` goes from 0.1 to 10, for a row with a known gap that is being
  worked on. A row printed more than once keeps its fastest.
- A test boots the kit of `--linux`, unless its `kit` key names another,
  as `kit = "desktop"` beside `time`, for the kit given as
  `--kit desktop=DIR`. The name is lower-case letters, digits and dashes,
  and `kit` goes only with a test that has a `bench` or `measure` step. A
  large kit, such as a desktop's, then boots only for the tests that name
  it.
- The twin boots once a run on each machine for each kit, the first time a
  bench step that uses the kit runs there, and its numbers serve every
  bench step after that uses the same kit. Linux's time
  for a row moves from boot to boot more than Dukovo's does (624 to 664
  ns for the event queue's wait on an OptiPlex 7040, where Dukovo's
  stayed within 2%), so the store keeps each machine's twin boots,
  `twins/<machine>.json` (the latest 20 of each kit name, so kits that
  take turns do not push each other out), and each row is held to the median of the
  machine's latest five boots of the same kit at the same clock, this
  run's among them. A new kit, known by its kernel's and initramfs's
  SHA-256, starts afresh. The test's log names the runs whose boots the
  median is of. On QEMU the
  machine under test is paused while the twin runs, so the two never
  share the host. A real machine is its own twin: when a test with a
  bench step runs there before the twin is measured, the machine boots
  Linux from the lab network first and then boots afresh for the test,
  so the steps before the bench step run on the boot the bench uses.
- Both systems print a `cpu_cycle` row, the nanoseconds per clock cycle
  once the clock has settled, so a step's table has a line above it with
  the clock each ran at: `clock: Dukovo 3.19 GHz, Linux 3.19 GHz`. When
  the two clocks differ by more than 3% the step is an error, not a
  finding, as times taken at different clocks say nothing about the
  systems (Dukovo's ADR 0557). A kit or program that prints no
  `cpu_cycle` row has no line and no check.
- A step's note, whether it passed, failed or found differing clocks,
  ends with the `BENCH` and `BENCHCOUNT` lines the program printed, under
  "Dukovo printed:", so the bundle keeps every clock row.
- One machine measures at a time, so machines running side by side do
  not slow each other's numbers.
- A failing step names the rows over their limit and shows the table of
  both systems' times; the Linux boot's console is kept in the bundle as
  `logs/<machine>/linux-boot-<n>.log`, or
  `linux-boot-<n>-<name>.log` for a kit given with `--kit`.
- Each step's record notes the lab PC's load (`lab_pc_load` in
  results.json, see [Commands](commands.md#results-bundles)). A bench or
  browser step that ends while the lab PC is busy, more than 0.75 of its
  CPUs' time over the last minute, says so in its note and the test's
  log: "the lab PC was busy (load 0.92 per CPU), so this step's times may
  be slow". The result is not changed, but a slow run can be told from a
  slow Dukovo.
- Numbers from an emulator mean little, so on QEMU without KVM a bench
  step still runs and keeps both tables, then is skipped rather than
  passed or failed.
- The kit's benchmarks take time of their own, which the kit's `kit.toml`
  gives as `time`, such as `time = "15m"`. A test that measures the twin
  adds it, once, to its time limit: the benchmarks run on the test's
  clock but are the kit's time, not the test's. Without `time` nothing is
  added.
- A run without a kit (no `--linux`) skips tests with bench steps and
  says why, and a run without the `--kit` a test names skips it, naming
  the kit. Machines with no Linux twin (`linux = "none"`) skip them too.

### Measuring without a bar

A `measure` step runs a benchmark program as a `bench` step does, with the
same twin, kit and rules for a machine that is its own twin, but holds no
row to Linux's. It is for a result that is published whole rather than
judged by the lab.

```toml
[[step]]
measure = "/system/tests/posix/bench --network"
```

- It takes `root` and nothing else: `rows` and `limit` go only with
  `bench`.
- It passes when the program exits 0 and printed at least one `BENCH` row.
  A program that exits otherwise, or is still running at the test's time
  limit, fails the step, and so does one that prints no row. How slow a
  row is never fails it.
- The step's note holds every `BENCH` and `BENCHCOUNT` line the program
  printed, under "Dukovo printed:". When both systems printed a
  `cpu_cycle` row, the note's first line is the clock line, `clock:
  Dukovo 3.19 GHz, Linux 3.19 GHz`. Clocks that differ do not fail the
  step: whatever reads the bundle decides what they mean.
- Like a `bench` step, it is skipped without a kit, on a machine with no
  Linux twin, and on QEMU without KVM, where the note still keeps the
  rows.

## Attack tests (the security range)

A test with an `attack` step probes the machine under test from the
outside, the way someone on the same network would. For it the runner
sets up a security range: a private network that only the machine under
test and an attacker share, reachable from nowhere else — not the lab's
own network, not the internet. The attacker is a second machine the
driver stands up for the test; under QEMU it is a second Dukovo guest
joined to the machine by a private virtual network, with no way out of
its own.

```toml
about = "The machine answers SSH on its port and nothing else"
time = "5m"
fresh = true

[[step]]
attack = "nc -z -w2 {target} 22"
[[step]]
attack = "nc -z -w2 {target} 23"
exit = 1
```

- `{target}` becomes the machine under test's address on the private
  network (`10.9.9.1`); the attacker's is `10.9.9.2`. A test uses
  `{target}` rather than a fixed address, so the same test reads on any
  machine. It is replaced in the command and in `expect` and
  `expect_not`.
- An `attack` step runs its command on the attacker and passes on the
  same terms as a `run` step: the exit status, and the text its output
  must and must not hold. It runs over SSH as the attacker's `lab`
  account, or as root with `root = true`.
- The first `attack` step of a boot brings the attacker up and gives each
  side its address on the private network. That setup runs as root, so an
  attack test needs the lab password, as a root step does (see [Running
  as root](#running-as-root)).
- The private network port is there only on a boot armed for an attack,
  so an idle port never shows up in a network test: an attack test always
  boots afresh, and its boot is never shared with the test after it.
- A machine with no attacker (`attack = "none"` in its file) skips these
  tests and says so. The attacker is the machine's own, never a person's.

### The red-team kit

A test that needs tools only Linux has (`nmap`, `hping3`, `scapy`) says
`attacker = "linux"` at test level. Its `attack` steps then run on Linux
booted from the kit the run was given with `--redteam`, on the same
private network and under the same rules as the Dukovo guest: the
attacker's own network has `restrict=on`, so it reaches only the machine
under test. Tests without `attacker = "linux"` keep the Dukovo guest
whether or not a kit is given, since they use Dukovo's own tools. Without
a kit, a `"linux"` test is skipped, and its reason names `--redteam` and
`ob lab redteam-kit`, which builds the kit.

The kit is a folder with a `kit.toml` (see [commands](commands.md#run))
naming a `kernel`, an `initrd`, the kernel's `cmdline`, and optionally the
`user` that steps run as (default `root`) and a `ready` line. The driver
boots the kernel and initramfs directly, with no disk, and drives the
attacker over SSH on a port forwarded from the lab PC's loopback. The
kit's init has to meet this contract, which the driver states on the
kernel command line after the kit's own `cmdline`:

- `lab.addr=10.9.9.2/24`: give the network card that is not the one with
  the forwarded SSH port (the private network's, MAC `52:54:00:4c:a1:02`)
  this address and bring it up. The lab does not set it, as it does on the
  Dukovo guest; the machine under test gets its address as always.
- `lab.key=<base64>`: the lab's public key line, base64 encoded because a
  command line has no room for its spaces. Start an SSH server on port 22
  that lets `user` in with that key and no other way.
- Send the console to `ttyS0` (the serial log is kept in the bundle as
  `attacker-serial-<boot>.log`). When `ready` is given, print that line
  once the SSH server is up; the lab then waits for it before it tries SSH.

An `attack` step with `root = true` runs as the kit's `user` when that is
`root`, with no `elevate`, and fails when it is another account. Only an
`initrd` kit is read; a kit that boots from a disk is not supported.

Attack tests live under `lab/tests/security/`. Keep them to probing the
machine from the outside over the private range; a check of the machine's
own state belongs in a `run` step.

## The lab PC as a peer

Some of what Dukovo does needs another computer: a file share has a far
end, Kerberos has a KDC, a WireGuard tunnel has a peer. A `host` step
runs a command on the lab PC itself, so a test stands that far end up
with the lab PC's own programs (Samba, MIT Kerberos, NFS-Ganesha,
wireguard-go) and checks Dukovo against them both ways: the machine as
the client of the lab PC's servers, and the lab PC's clients against the
machine's servers.

```toml
about = "kinit takes a ticket from MIT's KDC on the lab PC"
time = "5m"
host_needs = ["krb5kdc", "kdb5_util", "kadmin.local"]

[[step]]
host = "sh {here}/kdc.sh {port:kdc}"
background = true
ready = "kdc ready"
[[step]]
run = "cat > krb5.conf"
input = """
[realms]
DUKOVO.TEST = { kdc = {peer}:{port:kdc} }
"""
[[step]]
run = "KRB5_CONFIG=krb5.conf kinit alice@DUKOVO.TEST"
input = "alice's password\n"
```

Placeholders name the two ends, so the same test reads on QEMU and on a
real machine. The runner fills them in, in the command, `input`,
`expect`, `expect_not` and `ready`, when the step runs:

| Placeholder | Becomes | In |
| --- | --- | --- |
| `{peer}` | The lab PC's address as the machine sees it: under QEMU, `10.0.2.2`, where the guest reaches the lab PC's own loopback. | run, host |
| `{port:NAME}` | A port of the lab PC's, free for TCP and UDP when the test first names it and the same for the rest of the test, for one of its servers: `{port:kdc}`, `{port:smb}`. | run, host |
| `{machine}` | The machine's address as the lab PC reaches it: under QEMU, `127.0.0.1`. | host |
| `{net}` | The machine's network port that the lab network's cable is in, as Dukovo names it: `net0`, unless the machine file's `net` names another, as a server cabled to its second port does. | run, host |
| `{amt}` | The address of the machine's Intel AMT on the lab network, for its web and WS-Management ports (16992, or 16993 over TLS from AMT 16.1 on). A test that names it needs the `amt` control: machines without AMT, as QEMU, skip it. | host |
| `{amt-web}` | The URL of the machine's AMT's web server: `http://` on port 16992, or `https://` on port 16993 when the machine file pins AMT's key (`amt.pin`), as AMT from release 16.1 on serves nothing in the clear. AMT's certificate is its own, so `curl` needs `-k` to reach it; the lab's own calls to AMT check its pin. Needs the `amt` control, as `{amt}` does. | host |
| `{guest-agent}` | The lab PC's end of the machine's QEMU guest agent channel, a Unix socket, for a test with `hardware = ["guest-agent"]`: `socat - UNIX-CONNECT:{guest-agent}` speaks to the agent as a hypervisor does. | host |
| `{machine-port:N}` | The lab PC's port that reaches the machine's TCP port N, so the lab PC's clients reach the machine's servers: under QEMU, a free port forwarded to the guest's port N for the rest of the boot. `{machine-udp-port:N}` for UDP. | host |
| `{work}` | The test's own folder on the lab PC, where host steps run. It goes when the test ends. | host |
| `{here}` | The folder the test file is in, for a script beside the test. | host |

- A `host` step runs its command with `sh -c` as the account the lab
  runs as, in `{work}`, and passes on the same terms as a `run` step.
  With `root = true` it runs as root on the lab PC: as it is when the
  lab runs as root, else through `sudo -n`. A lab whose sudo asks for a
  password skips the test and says so.
- A `background` step starts a server and goes on: once its output holds
  `ready`, or at once without `ready`. Its output and errors are kept in
  the bundle as `logs/<machine>/<category>-<test>-host-<n>.log`. When the
  test ends, passed or not, the runner ends the server and everything it
  started (SIGTERM to its process group, and SIGKILL five seconds
  later), so run the server in the foreground: `exec` it last in a
  script. A server that ends or never prints `ready` is an error of the
  lab's, not a failure of Dukovo's.
- A foreground `host` command must end; whatever it started and left
  running is ended with it. A server that must stay up is a
  `background` step.
- A host command that exits with 77 says the lab PC cannot do its part
  (a kernel with no NFS client, say): the test is skipped, with what the
  command printed as the reason.
- Keep what a test needs on the lab PC in its folder: a script beside
  the test (`sh {here}/kdc.sh`), its files in `{work}`, its servers on
  `{port:NAME}` ports. Never change the lab PC's own settings or
  services; a root step that must (a network interface for WireGuard)
  undoes it when its server ends.
- `host_needs` lists the programs the test runs on the lab PC. The
  runner looks for each on the PATH and in the `sbin` folders, and skips
  the test, naming what is missing, before it boots anything.
- A machine whose driver cannot reach the lab PC (`peer = "none"`)
  skips these tests, as does any test whose `run` steps name `{peer}`
  or a `{port:NAME}`.

## Browser tests

The admin console is used in browsers, and the engines behind them differ.
A `browser` step runs a script that drives a page the machine serves, the
way a person does, in Chromium, Firefox and WebKit on the lab PC. The
script checks the page with axe-core against WCAG 2.2 A and AA, and the
screenshots it takes go in the run's bundle. The browsers are
[Playwright](https://playwright.dev)'s, from a kit that `ob lab` builds
(below).

```toml
about = "The overview page shows its heading in dark and light and passes the accessibility check"
time = "5m"

[[step]]
browser = "overview.mjs"              # a script beside the test file
engines = ["chromium", "firefox"]     # optional; all three by default
port = 9090                           # optional; the machine's port; 9090 by default
by_address = false                    # optional; true opens the machine at its address, not `localhost`
```

`overview.mjs` is an ES module whose default export is a function. It is
given `t`, which opens pages and checks them:

```js
export default async function check(t) {
  for (const colorScheme of ["dark", "light"]) {
    const page = await t.open("/overview", { colorScheme });
    await t.see(page.getByRole("heading", { name: "Overview" }));
    await page.getByRole("button", { name: "Refresh" }).click();
    await t.axe(page);
    await t.screenshot(page, colorScheme);
  }
}
```

The page is at `https://{machine}:{machine-port:PORT}`, filled in as a
`host` step's placeholders are, so under QEMU the port is forwarded for
the rest of the boot. On a real machine the browser is given
`https://127.0.0.1:FREE` instead, an SSH forward on the lab PC's
loopback to the machine's own `PORT` for the rest of the test, so the
machine sees the page opened as `localhost`, as under QEMU (see
real-machines.md, "Browsers open the machine by `localhost`"). Only the
browser's page changes: `{machine}` and `{machine-port:N}` in `host` and
`run` steps stay the machine's address. When the forward does not start,
the browser is given the machine's address and the test's log says why.
`by_address = true` asks for that address on purpose: the step's page is
`https://{machine}:{machine-port:PORT}` on a real machine too, and the
machine sees the browser's own address on the lab network, not
127.0.0.1. A test about where a browser connects from (a firewall rule
for the browser's address, the card the console is reached through, the
address a session shows) sets it, and gives up the name `localhost`: a
passkey made through the forward is not the machine's by this address.
The machine must accept the lab PC's address on that port, and a console
that listens on loopback only, or whose firewall or reach setting turns
the lab network away, needs an earlier `run` step that opens it. Under
QEMU the page is the forwarded port as before, whatever the key says.
The script finds the machine as the other steps name it, `host:port`
from `{machine}` and `{machine-port:PORT}`, in the environment variable
`DUKOVO_LAB_MACHINE`: a file a `host` step names after the machine is
found by it, not by the page's address.
`page` is a Playwright
[Page](https://playwright.dev/docs/api/class-page): the script finds
elements by their role and name, as a person using a screen reader does,
and acts on them with Playwright's own calls.

| Member | Does |
| --- | --- |
| `t.url` | The page address, `https://host:port`, with no slash at its end. |
| `t.engine` | `"chromium"`, `"firefox"` or `"webkit"`. |
| `await t.open(path, options)` | Opens a new browser context and page, goes to `path` on `t.url` and waits for `load`. `options` go to Playwright's [`newContext`](https://playwright.dev/docs/api/class-browser#browser-new-context) over the defaults `{ ignoreHTTPSErrors: true, viewport: { width: 1280, height: 800 }, locale: "en-US" }`, so a test can ask for `colorScheme`, `forcedColors`, `contrast`, `reducedMotion`, `timezoneId`, `viewport`, `isMobile` and the rest. Tracing is on for the context. Gives the page. |
| `await t.see(locator)` | Waits up to 15 seconds for the locator to be visible, else throws an error naming it. |
| `await t.gone(locator)` | Waits up to 15 seconds for the locator to be hidden or gone, else throws. |
| `await t.violations(page)` | Runs axe-core against WCAG 2.2 A and AA (the tags `wcag2a`, `wcag2aa`, `wcag21a`, `wcag21aa` and `wcag22aa`) and gives its violations as `[{ id, help, targets }]`, `targets` the selectors of the first three elements. For a test that expects a fault, as a check of the check. axe-core is run by the engine, not added to the page as a script, so a page's content security policy stays on: no `bypassCSP` is needed. |
| `await t.axe(page)` | Throws when `t.violations(page)` finds any, with a line for each: `<id>: <help> (<targets>)`. |
| `await t.screenshot(page, name)` | Keeps the whole page as a PNG, `screenshots/<machine>/<category>-<test>-<engine>-<name>.png` in the bundle. `name` is letters, digits and `-`. |
| `t.skip(reason)` | Skips the engine with that reason. For an engine that cannot do what the test checks. |

`ignoreHTTPSErrors` is on because a page test checks pages, not
certificates: a test of the console's TLS is a test of its own.

### What passes, fails and skips

The step runs the script once for each engine, in the order `engines`
gives, and an engine's run ends in one of three ways:

- It **passes** when the script returns.
- It **fails** when the script throws, whether an assertion of its own, a
  `t` call that found a fault, or a Playwright error such as a click that
  found no button. The message is the error's, without the call log
  Playwright adds below it, which the trace holds. The step keeps a
  screenshot of each page still open,
  `screenshots/<machine>/<category>-<test>-<engine>-failed-<n>.png`, and
  a Playwright trace of each context,
  `logs/<machine>/<category>-<test>-<engine>-trace-<n>.zip`, which
  `npx playwright show-trace` opens to step through what the page did.
- It is **skipped** when the engine is not in the browser kit, when it will
  not start on the lab PC (on Linux nearly always a system library the engine
  needs, which `sudo npx playwright install-deps` installs), or when the
  script calls `t.skip`.

The step fails when any engine failed, and says why with a line for each,
`<engine>: <message>`. When every engine was skipped the step is skipped.
Otherwise it passes, and its note says what ran: `passed in chromium;
skipped firefox (firefox is not in the browser kit), webkit (...)`. The
test's log shows each engine's output below the note. A browser step that
ends while the lab PC is busy adds a line to its note, as a bench step does
(see [Performance tests](#performance-tests)).

A run given no kit (no `--browsers`) skips the step, as does a lab PC with
no `node`: the runner needs Node.js 22 or later. A machine whose driver
cannot reach the lab PC (`peer = "none"`) skips it as it skips `host`
steps. A script that does not end within the test's time is ended with its
browser, and the step fails.

### The kit

`--browsers` names the browser kit: a folder with `node_modules/playwright`
and `node_modules/axe-core`, and `browsers` when the engines are the kit's
own. Dukovo's `ob lab` builds it in `out/lab-browsers` from the versions
pinned in the repository's `lab/browsers/package.json`, and installs the
three engines in it. A machine that has engines of its own, as the cloud
build machines do, sets `PLAYWRIGHT_BROWSERS_PATH`, and the runner leaves
the variable as it is. An engine the kit lacks is skipped, with its name.

The script runs under the runner, which the lab writes into the test's
folder on the lab PC as `browser-runner.mjs` and starts with `node`. It
is the same file for every test; read its comments in the lab's
`src/browser/runner.mjs` for the exact messages.

Browser tests of the admin console live under `lab/tests/web-console/`.

## Card reader tests

A test with a `card` step uses a card reader: a drive whose medium comes
and goes while the drive stays (ADR 0430 in Dukovo's repository). Its
`card = "insert"`, `card = "remove"` and `card = "reinsert"` steps put
a memory card in, take it out and put it back, as a person does with an
SD card.

```toml
about = "A card formatted in the reader is mounted at its label when put back"
time = "3m"

[[step]]
card = "insert"
blank = "64M"
[[step]]
wait = "5s"
[[step]]
run = "lsblk -dn | awk '$2 == \"64M\" { print $1 }' > ~/lab-card && cat ~/lab-card"
expect = "sd"
[[step]]
run = "sh -c 'mkfs-fat -n LABCARD /devices/$(cat /users/lab/lab-card)'"
root = true
[[step]]
card = "remove"
[[step]]
card = "reinsert"
[[step]]
wait = "5s"
[[step]]
run = "ls /volumes"
expect = "LABCARD"
```

- On QEMU the reader is a USB card reader with no card in it at boot,
  there only on a boot for a test with `card` steps, so that its empty
  drive never shows up in another test's disks: a card test always boots
  afresh, and its boot is never shared with the test after it.
- `card = "reinsert"` puts back the card taken out last, as it was when
  it came out, so a test can format a blank card and see it mounted when
  it goes back in, or check that what it wrote is still there.
- The machine looks at the reader every two seconds, so give a step that
  reads the card a moment, as `wait` above does.
- `card = "remove"` takes the card out by force: whether the machine
  let go of it first is for the test's own steps to check, as with
  `eject`.
- On a real machine a person puts the card in and takes it out, so card
  tests are Needs you tests there until a machine has a card it can
  switch.

Card reader tests live under `lab/tests/storage/`.

## SD card slot tests

A test with an `sd` step puts its cards in the machine's own SD card
reader, on PCI as a laptop's is, rather than a USB one: the slot is a
drive whose card comes and goes while the slot stays (ADR 0437 in
Dukovo's repository), and its steps are the card steps', `sd =
"insert"`, `sd = "remove"` and `sd = "reinsert"`, which take what they
take.

```toml
[[step]]
sd = "insert"
blank = "64M"
[[step]]
wait = "5s"
[[step]]
run = "cat /kernel/block/mmcblk0/size"
expect = "131072"
```

- A test puts its cards in one reader: card steps or sd steps, not
  both.
- On QEMU the slot is an `sd-card` with no medium in an `sdhci-pci`
  reader, there only on a boot for a test with sd steps, as the USB card
  reader is for card steps. QEMU's SD cards are a power of two in size,
  so a card of another size is padded to the next.
- A machine whose own reader takes no SD card, or has none, sets `sd =
  "none"`, and its SD card slot tests are skipped; on one that has a
  slot a person puts the card in, as with `card`.

## Optical drive tests

A test with a `disc` step uses an optical drive, a CD, DVD or Blu-ray
drive whose disc comes and goes while the drive stays (ADR 0431 in
Dukovo's repository). Its `disc = "insert"`, `disc = "eject"` and
`disc = "reinsert"` steps put a disc in, take it out and put it back,
and `disc = "button"` presses the drive's eject button (ADR 0432).

```toml
about = "A disc put in the drive is mounted at its label, read-only"
time = "3m"

[[step]]
disc = "insert"
image = "optical.iso"
[[step]]
wait = "5s"
[[step]]
run = "findmnt /volumes/LABDISC"
expect = ["iso9660", "ro"]
[[step]]
disc = "eject"
```

- A disc is an image in the test's folder, such as one `xorriso -as
  mkisofs` makes, and is never written: the machine reads it, so there
  is no blank disc, and no copy is made.
- On QEMU the drive is a DVD drive on the chipset's AHCI controller with
  no disc in it at boot, there only on a boot for a test with `disc`
  steps, so that its empty drive never shows up in another test's disks:
  a disc test always boots afresh, and its boot is never shared with the
  test after it.
- The machine looks at the drive every two seconds, and a disc takes a
  moment to spin up, so give a step that reads the disc a moment, as
  `wait` above does.
- `disc = "eject"` opens the tray by force, as a paper clip in the
  drive's hole does: whether the machine let go of the disc first is for
  the test's own steps to check, as with `eject`.
- `disc = "button"` presses the drive's button, as a person does. A
  drive whose disc the machine locked in keeps it and tells the machine,
  which unmounts the disc and opens the tray; the disc stays in the open
  tray until a `disc = "eject"` takes it out. A drive the machine did not
  lock opens at once, and the disc is out.
- A music CD is a cue sheet in the test's folder, with the files it
  names beside it (ADR 0447 in Dukovo's repository). QEMU's drives hold
  no music CD, so in QEMU it goes in a second drive: an emulated USB CD
  drive that Dukovo's `ob disc-drive` serves, plugged in through a
  `usb-redir` device. It is there on a boot with an optical drive when
  the run was given Dukovo's ob with `--ob`, as `ob lab` does; without
  it, a music CD's `disc = "insert"` fails and says so. The `eject`,
  `reinsert` and `button` steps work it as they work the other drive.
  On a real machine, a person puts in a CD-R burned from the cue sheet,
  with its CD-Text.
- On a real machine a person puts the disc in and takes it out, so disc
  tests are Needs you tests there.

Optical drive tests live under `lab/tests/storage/` too.

## Disc burning tests

A test that puts a blank disc in with `disc = "insert"` and `blank`
uses a burner: an optical drive that writes discs, which the machine
burns with its `burn` command (ADR 0449 in Dukovo's repository).

```toml
about = "A folder burned onto a CD-R reads back as it was"
time = "10m"

[[step]]
disc = "insert"
blank = "cd-r"
[[step]]
wait = "8s"
[[step]]
run = "burn -q --label LABDISC /home/lab/folder"
root = true
expect = "burned"
[[step]]
disc = "eject"
```

- A blank disc is `cd-r`, `cd-rw`, `dvd-r`, `dvd+r`, `dvd+rw`, `bd-r` or
  `bd-re`. It holds what the machine burned until it is taken out, so a
  test reads its disc back before `disc = "eject"`.
- QEMU has no burner, so in QEMU the blank disc goes in the emulated USB
  drive of music CDs, which records the commands a burner takes as
  MMC-6 says a burner does. It needs Dukovo's ob, as music CDs do. That
  drive keeps no disc it let go of, so a `disc = "reinsert"` after a
  blank disc fails there.
- A machine whose optical drive writes no discs, or that has none, sets
  `burner = "none"`, and its burning tests are skipped. On a real
  machine a person puts in a new blank disc of the kind asked, or a
  rewritable one erased, and takes it out, so burning tests are Needs
  you tests there.

## CompactFlash tests

A test with `cf = "64M"` formats a CompactFlash card in an IDE adapter,
which the kernel drives by PIO (ADR 0446 in Dukovo's repository). The
card is in for the whole boot, as True IDE mode has no hot-plug, so the
test's steps only run commands; the kernel's log names the card.

```toml
about = "A CompactFlash card in an IDE adapter is formatted"
time = "3m"
cf = "64M"

[[step]]
run = '''sh -c 'dmesg | grep -o "sd[a-z]* is a CompactFlash card" | cut -d" " -f1' '''
expect = "sd"
```

- On QEMU, the test's boot gives the machine a blank card of that size:
  an `ide-cf` on a PIIX3 IDE controller of its own. No other test's
  boot has it, as it would show up in a disk test.
- A real machine with a card in an IDE adapter lists the `cf` control
  as `driver`; its card is formatted whatever its size.

CompactFlash tests live under `lab/tests/storage/`.

## Floppy drive tests

A test with a `floppy` step uses a floppy drive, whose disk comes and
goes while the drive stays (ADR 0435 in Dukovo's repository). Its
`floppy = "insert"`, `floppy = "eject"` and `floppy = "reinsert"` steps
put a floppy disk in, take it out and put it back.

```toml
about = "A write-protected floppy disk is mounted read-only at its label"
time = "3m"

[[step]]
floppy = "insert"
image = "floppy.img"
protected = true
# The drive is never polled: have the machine look in it.
[[step]]
run = "rdisk --reread /devices/fd0"
root = true
[[step]]
wait = "3s"
[[step]]
run = "findmnt /volumes/LABFLOPPY"
expect = ["vfat", "ro"]
```

- A disk is a 720 KB (737280 bytes) or 1.44 MB (1474560 bytes) image in
  the test's folder, such as `mkfs.fat -C -n LABFLOPPY floppy.img 1440`
  makes, copied for each `insert` so the test's file is never written;
  an image of another size is an error when the suite loads. A `blank`
  disk is all zeros, as a disk never formatted reads.
- On QEMU the drive is a 3.5-inch 1.44 MB drive, which reads 720 KB
  disks too, on an ISA floppy disk controller, with no disk in it at
  boot. It is there only on a boot for a test with `floppy` steps, so
  that its empty drive never shows up in another test's disks: a floppy
  test always boots afresh, and its boot is never shared with the test
  after it.
- A floppy drive cannot tell the machine a disk went in, so Dukovo never
  polls it: it looks in the drive at boot and when asked, as
  `rdisk --reread` above does, and finds a disk taken out at the next
  read. Give a step that reads the disk a moment after the look.
- `protected = true` opens the disk's write-protect tab: the drive
  reports the disk write-protected and refuses writes, as a real one
  does. `floppy = "reinsert"` puts the disk back with its tab as it was.
- `floppy = "eject"` takes the disk out at once, as the drive's button
  does: a floppy drive has no lock, so whether the machine let go of the
  disk first is for the test's own steps to check, as with `eject`.
- On a real machine a person puts the disk in and takes it out, so
  floppy tests are Needs you tests there.

Floppy drive tests live under `lab/tests/storage/` too.

## How a test runs

1. If the test is `fresh`, the test before it failed, or the machine is
   off, the machine boots from a clean disk holding the image under test
   and the runner waits until it is ready: the machine's ready line (by
   default `Boot complete.`) on the serial console, then SSH answering.
   That boot counts as the test's first step. A real machine's root is
   grown, its clock set and its health checked before the test's first
   step (see [Real machines](real-machines.md#the-health-check)).
2. The steps run in order. The first that fails ends the test; when the
   machine can take screenshots, the screen is kept as
   `<category>-<test>-at-failure.png`. A `run` or `serial` step that goes
   silent fails as stalled instead of waiting out the time limit.
3. The test passes when every step passed within its time limit.

The test's log is written after each step, with a last line that says
`Still running: step 2 of 9 done at <time>`, so a test that takes days
keeps what it did if the lab PC restarts. The log the test ends with
replaces it and has no such line.

A test that needs a control the machine does not have is skipped there.
A test whose controls include one a person does on that machine is a
Needs you test there. Runs skip those unless they are given
`--with-person`, or the test is ticked in the runner page's Needs you
group; then each step a person does waits for them to say it is done.
See [machine files](machine-files.md).

## Presets

`presets.toml` beside the category folders names sets of tests to run
together. The runner page offers them, with how long each took last time;
`dukovo-lab run --preset <name>` runs one.

```toml
[[preset]]
name = "quick"                 # what --preset takes: letters, digits, dashes
title = "Quick check"          # what the page shows
about = "A few minutes: boots, runs commands, pulls the cable"
tests = ["boot/reaches-ready", "ssh/commands", "network/link-pull"]   # tests and categories
```

A preset naming a test or category that does not exist stops every
command, as a broken test file does.

## Writing a good lab test

- Check what a person would see: a command's output, a line on the
  console, a screen.
- Keep each test to one thing, so its name says what broke.
- Give `time` some room: it is a limit for a hang, not a benchmark.
- Run as root only the steps that need it, so the rest check what an
  ordinary account sees.
- Find a USB stick by its size (`lsblk -dn`), never by a fixed device
  name, before formatting it: the system disk's name differs from
  machine to machine.
- To hand something from a `lab` step to a root step, put it in the lab
  account's home, `/users/lab`: each account on Dukovo has a `/tmp` of
  its own.
- Prefer sharing a boot. Use `fresh = true` only when the test needs a
  machine no test before it changed, or checks the boot itself, and
  `own_boot = true` only when it changes the machine in a way later tests
  should not inherit: a `fresh` test's boot goes on to the next test when
  it passes.
- A test that signs in at the console signs out at its end, so the next
  test finds the sign-in as a fresh boot leaves it.
