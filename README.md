# Open Fan Control

<p align="center">
  <img src="assets/logo.png" width="180" alt="Open Fan Control logo">
</p>

Linux fan control for Gigabyte AM4 boards (ITE **IT8792** + **IT8686**) with a
curve editor, auto presets and profiles — like Smart Fan 5, but native and
with a tinker-friendly UI.

> **Alpha.** Tested on one board: Gigabyte X470 AORUS ULTRA GAMING (BIOS F66d)
> with a Ryzen 9 3950X. Other boards / BIOS versions may shift the offsets —
> expect to re-verify the protocol tables (see `docs/PROTOCOL.md`).

## What it does

| | |
|---|---|
| Curve editor | FanControl-style drag-and-drop, infinite points, monotonic enforcement (duty never falls with rising temperature) |
| Auto mode | Picks a preset from the smoothed CPU temperature: Leise / Ausgeglichen / Kühl (3 samples hysteresis) |
| Fan stop | Native EC fan-stop below a configurable temperature |
| Profiles | 5 slots, saved in `/etc/gigafan/profiles/`, switchable from the UI |
| Multi-fan | IT8792 (3 channels via H2RAM) + IT8686 (5 channels via sysfs hwmon) |
| Both chips | IT8792 uses the EC's own curve engine via H2RAM; IT8686 uses `pwmN` sysfs |

## How it works (short)

1. A small kernel module (`kernel/h2ram.c`) enables the **H2RAM** shared-memory
   window of the IT8792 (via two PCI-config writes on the AMD LPC bridge),
   maps it and exposes `/dev/h2ram` (ioctl: read/write whitelisted curve bytes,
   audit log, bridge restore on unload).
2. The daemon (`gigafand`) writes curve parameters (tstart, tfull, startpwm,
   slope, 3 extra vectors) into the EC's curve tables and triggers the EC to
   reload them (`SMARTFAN_FEATURE_CTRL` 0→1). **The EC then regulates on its
   own** — no software loop fighting the firmware.
3. The GUI (`gigafan-gui`) is an egui desktop app: live temps, RPM, duty,
   curve editor, auto toggle, profiles, channel picker.

## Requirements

- Gigabyte AMD board with IT8792/IT8790 Super-I/O, kernel headers for the
  running kernel, `it87` driver (out-of-tree `it87-dkms-git` for the IT8686).
- Root for the kernel module and the daemon (the GUI runs as your user).

## Build

```bash
# Rust components
cargo build --release

# kernel module (needs linux-headers for the running kernel)
cd kernel
make
```

On CachyOS/Arch install headers first: `sudo pacman -S linux-headers`.
If your kernel is built with Clang/LLVM (CachyOS default), use:

```bash
make LLVM=1 -C /lib/modules/$(uname -r)/build M=$PWD modules
```

### Install

```bash
sudo cp kernel/h2ram.ko /usr/local/lib/modules/
sudo cp target/release/gigafand target/release/gigafan-cli /usr/local/bin/

# load module at boot + set the bridge registers
echo "h2ram" | sudo tee /etc/modules-load.d/h2ram.conf

# run the daemon as a system service
sudo systemd-run --unit=gigafand --collect /usr/local/bin/gigafand /etc/gigafan.conf
```

The module enables the H2RAM bridge on load and restores the original PCI
registers on unload — nothing persists in firmware.

`/etc/gigafan.conf`:

```ini
[fan3]
temp_source = ec
curve = 45=25, 60=50, 80=100

[auto]
enabled = 0
```

## Community

Join the Open Fan Control community on Fluxer for support, bug reports and
feature ideas:

<p align="center">
  <a href="https://fluxer.gg/GcM1Fnvs"><img src="https://img.shields.io/badge/Chat-Fluxer-5865F2" alt="Fluxer community"></a>
</p>

**Invite:** https://fluxer.gg/GcM1Fnvs (never expires)

## Notes

- The protocol was reverse-engineered from Gigabyte's SIV DLLs; no original
  software is included. See `docs/PROTOCOL.md` for the register/offset tables.
- `ignore_resource_conflict=1` is usually needed for the `it87` module on
  Gigabyte boards (ACPI claims the I/O area).
- The H2RAM window must be re-enabled after every boot (the systemd unit does
  that). A BIOS update may change defaults — re-check with `gigafan show`.

## License

GPL-2.0 — see `LICENSE`.
