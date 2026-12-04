<!--
SPDX-FileCopyrightText: 2026 The Dukovo contributors
SPDX-License-Identifier: Apache-2.0 OR MIT
-->

# Net boot

A real machine starts each test from a fresh copy of the image under
test, written to its disk by a small program booted from the lab
network: the writer. The same path boots the machine's Linux twin. This
page is the contract between `dukovo-lab` and the parts `ob lab`
installs on the lab PC: dnsmasq's setup, the network GRUB and the
writer. [Real machines](real-machines.md) sets a machine up.

## What `ob lab` installs

| Part | Where | What it does |
| --- | --- | --- |
| dnsmasq | the lab card only | DHCP on the lab network, each machine's fixed address by its MAC, no gateway and no DNS server offered; TFTP from the TFTP folder; the boot file `dukovo-lab/grubx64.efi` for x86-64 UEFI clients. It never answers on any other card. |
| TFTP folder | `/srv/dukovo-lab/tftp` | Readable by dnsmasq. `dukovo-lab/boot/` in it is writable by the lab PC's user, for boot scripts. |
| Network GRUB | `dukovo-lab/grubx64.efi` in the TFTP folder | GRUB built for the network, with `http` and `tftp`, whose built-in script reads the machine's boot script and otherwise leaves for the next boot entry, the disk (below). |
| The writer's kit | `/srv/dukovo-lab/writer` | `kit.toml`, in the format of the Linux kit (`--linux`): `kernel`, `initrd`, `cmdline` and `done`, with the kernel and initrd beside it. |

The network GRUB's built-in script:

```
source (tftp)/dukovo-lab/boot/${net_default_mac}.cfg
exit
```

A machine with no boot script, booted from the network by its own boot
order or by hand, so goes on to its next boot entry, which is its disk
on most firmware. Once the writer has written an image, the machine
has a script for the boot from its disk (below).

## One boot

1. The driver writes the machine's boot script,
   `dukovo-lab/boot/<mac>.cfg` in the TFTP folder (the MAC in lower
   case, with colons). It loads a kernel and initrd from the driver's
   HTTP server, under a token new to this boot:

   ```
   set timeout=0
   insmod http
   echo 'dukovo-lab: loading the writer'
   linux (http,10.77.0.1:7431)/<token>/kernel <command line>
   initrd (http,10.77.0.1:7431)/<token>/initrd
   boot
   ```

   The server listens on four ports, from the machine file's
   `boot_port`, and each boot's URLs name the next one in turn. GRUB
   opens its connections from the same source port, 21550 and up, with
   nearly the same sequence number, on every boot, and the lab PC
   remembers a connection for a minute after it closes. A boot that came
   within that minute on the same port would be turned away, and GRUB,
   answering the lab PC's replies, keeps the old connection remembered
   for as long as it tries.

2. AMT is asked to boot the machine from the network once, and to turn
   it on. The firmware asks dnsmasq for an address and its boot file,
   GRUB reads the script, and the kernel boots. A machine on a smart
   plug (the `plug` driver) has no AMT to ask: its firmware boots from
   the network before its disk every time, so the driver power-cycles
   the plug, and the same follows.
3. As the boot ends, before the writer restarts the machine, the
   writer's script gives way to the disk's, so the boot after goes on to
   the disk. The disk's script stays between boots and after the run,
   and the next writer's replaces it:

   ```
   set timeout=0
   echo 'dukovo-lab: starting the disk'
   search --no-floppy --fs-uuid --set=root <volume ID>
   chainloader /EFI/BOOT/BOOTX64.EFI
   boot
   ```

   It names the image's EFI system partition by its FAT's volume ID, so
   it starts the disk the writer wrote even on a machine whose firmware
   comes to the network first when it should not: a Dell's BIOS takes a
   disk whose partitions have new IDs, as each new build's image has,
   for a new boot entry and puts it after the network, and its Boot
   Manager, not the next entry, follows a network GRUB that leaves.

   An image with no GPT and EFI system partition the lab can read has no
   disk script, and nor has a plug machine: their script is removed. A
   plug machine's boot after the writer, and every later power on,
   still goes to the network first, finds no script, and the network
   GRUB leaves for the disk.

The writer's command line is its kit's, then:

| Word | What |
| --- | --- |
| `console=` | The machine file's `amt.console`. A `plug` machine has no serial port, and its command line is the kit's own. |
| `dukovo.lab=` | The boot's base URL, such as `http://10.77.0.1:7431/<token>/`. |
| `dukovo.lab.ip=` | The machine's address on the lab network, with its prefix: the machine file's `machine_address` and `/24`, such as `10.77.0.2/24`. |
| `dukovo.lab.mac=` | The MAC address of the card to give it, the machine file's `mac` in lower case. |

The writer gives that card that address, with no gateway, and reaches
the base URL's host directly. The Linux twin's command line is its
kit's, then `console=`. What either prints on its console goes to the
bundle: `logs/<machine>/writer-<n>.log` for the writer,
`linux-boot-<n>.log` for the twin. A plug machine's writer has no
console the lab reads: its `writer-<n>.log` holds the requests the
writer made, and the lines it posts to `log`.

## A machine with Secure Boot on

A machine file with `secure_boot = true` ([Machine files](machine-files.md#secure-boot))
has Secure Boot on, with Dukovo's certificate enrolled beside
Microsoft's. The network GRUB `ob lab` builds is not signed, so for
such a machine dnsmasq hands out Ubuntu's signed chain instead, and the
writer boots a signed kernel. `ob lab` fetches and installs these only
when a machine file asks, each pinned by SHA-256 in `ob`'s source, and
`dukovo-lab machines check` names any that is missing.

| Part | Where | What |
| --- | --- | --- |
| Shim | `dukovo-lab/secure/shimx64.efi` in the TFTP folder | `shimx64.efi.signed` of Ubuntu's `shim-signed`, which Microsoft signed. dnsmasq's boot file for a secure machine. |
| Signed network GRUB | `dukovo-lab/secure/grubx64.efi` | `grubnetx64.efi.signed` of `grub-efi-amd64-signed`, which Canonical signed. Shim starts the file `grubx64.efi` from the folder it came from, so it has that name there, beside the shim and apart from the unsigned `dukovo-lab/grubx64.efi`. |
| Its configuration | `grub/grub.cfg` in the TFTP folder | The one file the signed GRUB reads (below). |
| The writer's kernel | `signed_kernel` in `kit.toml`, a file beside the kernel | The signed kernel of the `linux-image` package of the Linux version `ob` pins for the lab. The writer's initrd is the plain kit's. A kit with no `signed_kernel` cannot start a secure machine. |

dnsmasq tags the secure machines (`dhcp-host=<mac>,set:secureboot,...`)
and has two boot lines for x86-64 UEFI clients, one for the tag and one
for the rest: a plain machine's boot file does not change.

The chain is shim, which checks the GRUB against the keys in the
firmware's `db` or its own built-in Canonical certificate; the GRUB,
which checks the kernel through shim; then the kernel. GRUB under
Secure Boot is locked down: it refuses `insmod`, so the boot script of
a secure machine leaves out `insmod http` (the signed GRUB has `http`
and `tftp` built in) and is otherwise the one above. The firmware needs
Microsoft's certificate in `db` for the shim, which is why
`secureboot enroll dukovo` keeps it.

### Where the signed GRUB looks for its configuration

Checked against the package's own network image, `grubnetx64.efi.signed`
(its embedded script and `$prefix`), not recalled: the image's prefix
is `/grub`, on the server it was fetched from, here the TFTP server
`10.77.0.1`. Its embedded script, run first, is `normal`
over the memdisk's `grub.cfg`, and that file tries, in this order:

1. `$prefix/x86_64-efi/grub.cfg`, that is `grub/x86_64-efi/grub.cfg` in
   the TFTP folder, and if it is not there,
2. `$prefix/grub.cfg`, that is `grub/grub.cfg`.

There is no lookup by MAC address, nor by IP address. So the lab
installs one fixed file, `grub/grub.cfg`, and that file does what the
unsigned network GRUB's script does:

```
source (tftp)/dukovo-lab/boot/${net_default_mac}.cfg
exit
```

The machine's boot script, `dukovo-lab/boot/<mac>.cfg`, is written as
for any machine. A secure machine with no boot script leaves for its
next boot entry, as a plain one does. `x86_64-efi/grub.cfg` is left
free, because it is read first and would hide this file.

## The writer's protocol

Every path is under the base URL, and is 404 once the boot is over.

| Request | Answer |
| --- | --- |
| `GET plan` | The plan, as JSON (below). |
| `GET data` | The image's data: each extent's bytes, in the plan's order, back to back. |
| `POST log` | A line of progress, kept in the driver's log (`amt.log`, `plug.log`). Optional. |
| `POST done` | `{"sha256": "<hex>"}`: the SHA-256 of the disk's first `size` bytes, read back from the disk. 200 and `restart` when it is the image's; 409 when it is not. |
| `POST failed` | Why, as text. 200. |

The plan:

```json
{"version": 1, "disk": "S3Z5NB0K123456A", "size": 608174080,
 "sha256": "<hex>", "extents": [[0, 1048576], [4194304, 65536]]}
```

`size` is the image's size in bytes, `sha256` the hash of all of it,
and `extents` where it holds data, as offset and length in bytes, in
order and never touching. Everything else in the first `size` bytes is
zeros.

The writer:

1. Fails unless `version` is 1.
2. Finds the disk whose serial number is `disk`. If there is none, or
   more than one, it fails without writing anything, and says which
   disks it found, each with its serial number (`POST failed`, so the
   driver's error and `writer-<n>.log` hold it). No other disk is ever
   opened for writing.
3. Fails unless the disk holds `size` bytes and a mebibyte more.
4. Writes each extent at its offset as the data streams in, and zeroes
   the rest of the first `size` bytes. Then it zeroes the disk's last
   mebibyte, so no partition table an earlier test left there is found.
5. Flushes the disk's write cache, reads the first `size` bytes back
   past the page cache, and hashes them.
6. Posts `done`. On 200 it restarts the machine, into its disk. On any
   other answer, or any failure (after posting `failed`), it powers the
   machine off. It never restarts into the network.

It prints what it is doing on its console as it goes.

The image is written as it is: its GPT's backup header stays at the end
of the image, not of the disk, as when a smaller disk's image is copied
to a larger one.

## Safety

- Nothing the lab serves listens beyond the lab card: dnsmasq is bound
  to it, and the driver's HTTP server to the lab PC's address on it.
- A boot's URLs carry a token new to that boot, so a machine still in
  an earlier boot cannot fetch the plan or post an outcome for the boot
  going now.
- The driver checks what the writer read back against the image's own
  hash before the machine boots from its disk; a test never runs on a
  disk that is not the image.
