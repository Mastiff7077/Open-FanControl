# Protocol notes — IT8792 H2RAM / Smart Fan

Reverse-engineered from Gigabyte's SIV (.NET DLLs) and validated live on a
**Gigabyte X470 AORUS ULTRA GAMING** (BIOS F66d, IT8792 rev 3, EC v0x54).
No original software is included.

## 1. H2RAM window

The IT8792 exposes a 4 KiB shared-memory window ("H2RAM") on the LPC bus.
The BIOS must not have it disabled; the OS enables it via the AMD LPC bridge
(PCI `00:14.3`):

```
read  0x48  (LPC BIOS decode enable)  -> set bit 5 (| 0x20)   -> write back
read  0x60  (LPC memory range, low dword)
        phys = (value & 0xFFFF) << 16        e.g. 0xff000000
read  0x6C  (LPC memory range)
write  0x6C = (old & 0xFFFF0000) | ((0x60 >> 16) & 0xFFFF)  -> e.g. 0xFFFFFF01
```

Enable writes: `0x48`, `0x6C` (in that order), then ~1 ms delay.
The original values are restored when the module is unloaded.

With the window disabled you read **0xFF everywhere** (BIOS flash alias).

## 2. EC space layout (base 0x900 for IT8792 rev 3)

Offsets are relative to `H2RAM + 0x900` (the DLL uses base 0x900 for this
chip variant; 0xA00/0xA80/0xA90 exist for other revisions — verify with a
dump before writing).

| Offset | Meaning |
|---|---|
| `0x04` | EC temperature sensor (live, °C) |
| `0x13` | live duty (0–255), EC writes it continuously |
| `0x47` | `SMARTFAN_FEATURE_CTRL` — write 0, wait 10 ms, write 1 → EC reloads curve tables |
| `0x50` | FAN1 control body |
| `0x60` | FAN2 control body |
| `0x70` | FAN3 control body |

### Control body (12 bytes, relative to body start)

| Off | Field |
|---|---|
| +0 | `sensor` — temperature input selection (8 = EC sensor) |
| +1 | `fanoff` — fan-stop threshold |
| +2 | `tstart` — °C where regulation starts |
| +3 | `tfull` — °C where full speed is reached |
| +4 | `startpwm` — PWM at tstart |
| +5 | `slope` — PWM rise per °C |
| +6/+7, +8/+9, +A/+B | 3 extra vectors (start temp, slope) |

EC behaviour (measured):

```
duty = startpwm + slope * (T - tstart)      while T < tfull
duty = 0xFF                                  at T >= tfull
duty = 0                                     below the fan-stop threshold
stop threshold = tstart + fanoff + 1         (hysteresis is EC-native)
```

## 3. Getting the EC to accept the curve

1. Write the control body fields (little-endian byte layout above).
2. Toggle `SMARTFAN_FEATURE_CTRL` at `0x47`: write 0, sleep 10 ms, write 1.
3. The EC recalculates and drives `0x13` (live duty) itself.

Writing `pwmN` via sysfs (the `it87` driver) does **not** work for this chip:
the firmware overwrites the value every 1–2 s. Only H2RAM is accepted.

## 4. IT8686 (secondary chip)

The IT8686 (CPU/case headers) is *not* controlled via H2RAM. It has the
classic sysfs interface from the out-of-tree `it87` driver:

```
/sys/class/hwmon/hwmonX/pwmN        0..255
/sys/class/hwmon/hwmonX/pwmN_enable 1 = manual, 2 = firmware
/sys/class/hwmon/hwmonX/fanN_input  RPM
```

Auto mode sets the attached channels to `pwmN_enable=1` and writes `pwmN`
from the same preset curve; on auto-off it restores `2`.

## 5. Auto presets

Presets are evaluated on the smoothed (EMA 0.7/0.3) CPU temperature
(k10temp Tctl), switched after 3 consecutive samples (~9 s):

| Preset | Curve (CPU °C → duty %) |
|---|---|
| Leise | 40→20, 55→40, 70→65, 90→100 |
| Ausgeglichen | 35→25, 50→45, 65→70, 80→100 |
| Kühl | 30→40, 45→60, 60→85, 75→100 |

Thresholds: EMA ≥ 72 °C → Kühl, EMA ≤ 55 °C → Leise, else Ausgeglichen.
