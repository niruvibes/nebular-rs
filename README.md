# nebular-rs

Rust library and `nebular` CLI for the Hanshow Nebular-350R-N electronic shelf label. **E3HG** is the
hardware revision marked on the back. The label uses a Telink TLSR8359 microcontroller and a 384 × 184
black, white, and red SSD1685-family display.
[Hardware revision markings](https://github.com/atc1441/ATC_TLSR_Paper/issues/65)

## Wiring and OS support

Disconnect USB before wiring. Disconnect the label battery when powering it from the CH343 adapter.

| CH343 adapter | Label pad |
| --- | --- |
| GND | GND |
| VCC set to 3.3 V | VCC |
| TXD | SWS |
| RXD | TX |
| DTR# | NRST |

The link is asymmetric and half-duplex. The host sends commands and SRAM writes over the Telink
single-wire interface (SWS) on `TXD -> SWS`. Firmware replies return as framed NEB1 serial packets
at 460800 baud, 8N1, on `TX -> RXD`. Leave the label's `RX` pad disconnected.

Windows is tested and requires the CH343 driver. The CLI opens the port with DTR and RTS deasserted to
preserve a running session. On Linux and macOS, opening the port normally asserts DTR unless the
driver suppresses it at open. That pulse on `NRST` resets the MCU and ends a RAM-booted session.

### Diagnostics

- `nebular ports` lists serial ports and marks CH343 adapters. Omit `--port` when exactly one CH343 is
  detected.
- `nebular listen --seconds 5 --output uart.bin` captures raw UART from a running session.
  Omit `--output` to write to stdout.
- `nebular register-uart` resets the label and writes volatile registers over SWS to send a test message
  back over `TX -> RXD`, verifying the UART return path without writing flash.

## Build and firmware

Run `cargo build --release` and put `target/release` on your PATH, or use `cargo run -- <command>`.
Cargo embeds two Telink TC32 microcontroller firmware variants.

| Image | Use |
| --- | --- |
| `nebular_fw_ram_safe.bin` | Volatile RAM boot, built with `RAM_ONLY_SAFE=1`. On-device flash writes are disabled. |
| `nebular_fw_flash.bin` | Permanent flash-resident firmware. Persistent slot and config writes are enabled. |

Install the Telink TC32 GCC toolchain (`tc32-elf-gcc`, for example from the
[Telink SDK / ATC_TLSR_Paper toolchain](https://github.com/atc1441/ATC_TLSR_Paper)) and point
`NEBULAR_TC32_BIN` at its `bin` directory or `tc32-elf-gcc` executable, or put it on `PATH`. Setting
`NEBULAR_TC32_BIN` to an invalid path fails the build instead of falling back. Otherwise Cargo tries
`tc32-elf-gcc` on `PATH`, then local prebuilt binaries in `firmware/build/` (which is gitignored and
not checked into git), and embeds empty slices if neither exists. Set `NEBULAR_SKIP_FW_BUILD=1`
(`true` or `yes` also works) to skip compilation and use the same fallback. Cargo warns whenever it
uses prebuilts or empty slices.

`nebular build --output out` exports both embedded images as `out/nebular_fw_flash.bin` and
`out/nebular_fw_ram_safe.bin`. Offline rendering (`render-preview` and the library renderer),
`ports`, `listen`, and `register-uart` work without embedded firmware. Display commands and
`flash-read` need running firmware. `ram-boot`, `backup`, `flash`, and `restore` take embedded images or files. `backup` boots RAM-safe
firmware directly and resets the label afterward.

## Display and graphics

```powershell
nebular --port COM6 ram-boot --test --keep-awake
nebular --port COM6 info
nebular --port COM6 show --image photo.jpg --dither atkinson-bwr --fit cover --preview photo.png
nebular --port COM6 patch --rect 16 72 140 32 --text "COUNT 007" --auto-clean 5 --fallback-clean
nebular --port COM6 patch --rect 16 72 140 32 --fill white
nebular render-preview --text "HELLO" --output card
```

- `ram-boot` (alias `start-session`) resets the MCU and runs RAM-safe firmware without changing
  flash. `--test` draws the diagnostic card, `--firmware <file>` supplies a RAM-safe image, and
  `--keep-awake` leaves the panel on after drawing.
- `info` (alias `ping`) reports the firmware mode and version, MCU and flash identity, panel state,
  and uptime in milliseconds. `inspect` reads panel options, user ID, temperature, and a RAM sample.
  `led --red on --green off` sets the label's LEDs.
- `sleep` (alias `stop-session`) powers down the panel and leaves firmware running. `wake` powers up
  the panel and reads its temperature. `reboot` resets the MCU, ends any RAM session, and starts
  whatever is installed in flash.

Images accept PNG, JPEG, BMP, GIF, and WebP. Use `--fit` (`contain`, `cover`, `stretch`, `none`),
`--rotate` (`0`, `90`, `180`, `270`), and `--dither` (see `nebular show --help` for all 7 modes).
Text uses Arial or Segoe UI on Windows when available, with a built-in bitmap fallback. Use
`--font path.ttf` for a custom font. `render-preview --output <stem>` writes `<stem>.png` and
`<stem>.bin`. The binary contains an 8,832-byte black plane followed by an 8,832-byte red plane for
reuse with `show --planes <stem>.bin`. `show --preview <file.png>` writes a PNG preview (no `.bin`)
before connecting and sending the frame.

### Refresh modes

| Command | `--mode` | Waveform | Red | What it updates |
| --- | --- | --- | --- | --- |
| `show` | `full` (default) | Factory | Yes | Both planes across the screen |
| `show` | `fast-bw` | Custom B/W | No | Full black/white mask across the screen |
| `show` | `fast-bw-diff` | Custom B/W | No | Pixels changed from the previous black plane |
| `patch` | `partial` (default) | Custom B/W | No | Changed pixels in the aligned window |
| `patch` | `partial-mask` | Custom B/W | No | Every pixel in the aligned window |
| `patch` | `region` | Factory | Yes | Both planes in the aligned window. The whole screen may flash. |

Start with a `full` or `fast-bw` refresh in the current session before using `show --mode fast-bw-diff`.
For `patch` (alias `partial`), supply a nonempty `--rect x y width height` in landscape pixels and
one of `--image`, `--text`, or `--fill white|black|red`. The controller's X bytes pack eight
landscape Y pixels, so the window expands to 8-pixel boundaries along landscape Y. Landscape X stays
pixel-addressable.

B/W modes require a red-free update area. `patch` checks the old and new pixels throughout the aligned
window. Fast `show` checks the new frame and any current mirror. Use `--fallback-clean` on `show` or
`patch` to redraw the entire requested frame with the factory waveform when the check detects red.
Custom B/W results can vary with temperature and repeated updates.

`clear white|black|red` uses the factory waveform. Add `--fast` for a B/W clear to white or black on a
red-free screen. Bare `clean` redraws the mirrored frame with the factory waveform. Pass `--image`,
`--text`, or `--planes` to redraw an explicit frame. `show`, `patch`, `clear`, `clean`, and `slot load` automatically wake a sleeping panel when needed
and put it back to sleep after a refresh. Pass `--keep-awake` to leave the panel powered between
back-to-back updates and skip the wake/power-up delay.

### Framebuffer mirror

The CLI creates or updates `.nebular-state-<port>.json` in the current working directory after a
successful `show`, `patch`, `clear`, `clean`, or `ram-boot` refresh, and deletes it before any
display-changing command (`ram-boot`, `show`, `patch`, `clear`, `clean`, `reboot`, `slot load`). The
mirror is the host's copy of both framebuffer planes, stored with the port, session token, and
partial-refresh count. `patch` errors if the mirror is missing or its token or count differs from
the device. Run a new `show` or `clear` after a reset or slot load before patching. Use
`--state <path>` to share a mirror across working directories. `--no-state` skips all state-file
reads, writes, and deletions. `patch` and bare `clean` require a mirror.

### Waveform, slots, and boot settings

- `lut` uploads a volatile 227-byte B/W waveform for fast and partial modes. Set `--frames 1..=63`
  (default 32) and `--rate` in Hz (25 through 200 in 12.5 Hz steps, default 50). Use
  `--white-polarity` and `--black-polarity` with `ground`, `positive`, `negative`, or `floating`.
  White defaults to positive and black to negative. `--border` defaults to `0x80`, the SSD1685
  Hi-Z setting used by the built-in waveform. `lut <file>` or `lut --file <file>` loads binary or
  hex data. `lut --reset` restores the built-in waveform. A reboot discards the upload.
- `slot list`, `slot save <n>`, `slot load <n>`, and `slot erase <n>` manage 16 slots numbered
  0–15. Save with `--image`, `--text`, or `--planes`, an optional `--flags <byte>`, and an optional
  `--name` of up to 32 UTF-8 bytes with no NUL. Select load behavior with `--mode`: `load-only`
  (copy into SRAM without refreshing), `full` (default), `fast-bw-mask` (alias `fast-bw`), or
  `fast-bw-diff`.
- `config get` reads settings. With `config set`, select `--boot passive` to leave the display alone
  at startup, or `--boot show-slot --boot-slot <n>` to draw a slot. `--show-slot <n>` sets both the
  mode and slot. `--boot-refresh full|fast-bw` selects its waveform. Only CLI `patch` applies
  `--auto-clean N`, using a factory clean on the next changing `partial` or `partial-mask` patch
  once `partial_count >= N`. `patch --auto-clean N` overrides the stored limit. Zero disables it.

`slot list`, `slot load`, and `config get` work in RAM-safe mode. `slot save`, `slot erase`, and
`config set` require flash-resident firmware.

## Backup, flash, and restore

| 512 KiB SPI flash range | Contents |
| --- | --- |
| `0x00000..0x0EFFF` | Firmware (60 KiB, 15 sectors) |
| `0x0F000..0x0FFFF` | Configuration (4 KiB) |
| `0x10000..0x6FFFF` | 16 image slots (24 KiB each) |
| `0x70000..0x77FFF` | Unused (32 KiB) |
| `0x78000..0x7FFFF` | Factory calibration and identity (32 KiB) |

```powershell
nebular --port COM6 backup factory.bin
nebular --port COM6 flash --confirm-flash
nebular --port COM6 flash-read 0x78000 4096 --output factory-sector.bin
nebular --port COM6 restore factory.bin --confirm-restore
```

`backup` boots RAM-safe firmware directly, reads all 512 KiB in CRC-checked packets, resets the
label afterward, and writes the image and a same-stem JSON manifest with its SHA-256. Both output
paths must be unused. `flash-read <address> <length> --output <file>` reads a byte range through
running firmware. Keep a verified factory backup before programming and keep the label powered
through readback.

Host `flash` and `restore` program SPI flash directly over SWS. Both boot `nebular_fw_ram_safe.bin`
to read back and SHA-256-verify flash through NEB1 flash-read packets, then reset the MCU into the
installed flash image when verification succeeds. Supply the RAM-safe image from disk with
`--ram-firmware <file>` on `backup`, `flash`, or `restore`. Before writing, `flash`, `restore`,
`slot save`, `slot erase`, and `config set` check for a 512 KiB chip with `JEDEC[2] == 0x13`
and a manufacturer byte other than `0x00` or `0xFF`.

- `flash` requires `--confirm-flash`, erases only the sectors covering the image, and preserves
  config, slots, and factory sectors. Use `--firmware <file>` for a custom image. Flash images must
  be 32–61,440 bytes inclusive. RAM-boot images must be 32–12,288 bytes inclusive. Both require
  `KNLT` at byte offset 8 and valid TLSR8359 boot-header load and size fields.
- `restore` requires `--confirm-restore`, a 512 KiB image, and a matching SHA-256 from its
  accompanying `.json` manifest or `--sha256 <hex>`. `--allow-unverified` permits a backup without
  a supplied digest. By default, restore writes `0x00000..0x77FFF` and verifies all 512 KiB using
  the device's original factory tail for the preserved region. Use `--include-factory-sectors` to
  restore the tail from that label's backup.

## Library

Set `default-features = false` on the Cargo dependency to disable the default `cli` feature and drop
`clap` and `anyhow`. `NebularDevice::connect` attaches to running RAM or flash firmware.
`NebularDevice::ram_boot` starts RAM-safe firmware. Pass `keep_awake = true` to `refresh` to leave
the panel powered, or `false` to put it to sleep after refresh.

```rust
use nebular_rs::{Canvas, DitherMode, Framebuffer, NebularDevice, RefreshMode};

fn show_card(port: &str) -> nebular_rs::Result<()> {
    let canvas = Canvas::test_card("NEBULAR");
    let frame = Framebuffer::from_canvas(&canvas, DitherMode::Threshold)?;
    let mut device = NebularDevice::connect(Some(port))?;
    device.refresh(&frame, RefreshMode::Full, false)?;
    Ok(())
}
```

- `protocol` defines NEB1, the framed host–firmware serial packet protocol, and includes the decoder
  and typed payloads such as `InfoPayload::uptime_ms`.
- `Canvas` renders images and text with `FitMode`, `Rotation`, and `TextFont`. `Framebuffer` packs
  `Color` values with `DitherMode` and turns a `Rect` into a `Patch` with a byte-aligned `Window`.
- `NebularDevice` handles `RefreshMode`, `SlotLoadMode`, `Slot`, `Config`, and `PanelInspection`.
  `Flasher` handles backup, flash, and restore. `SwsTransport` provides low-level serial and SWS access.
- `LutBuilder` builds waveforms using `FrameRate` and `Polarity`. `Lut227` loads and validates them.
  Library operations use `Error` and `Result`.

Run `cargo test` for the hardware-free suite. Waveform layout, frame-rate codes, and inspection fields
follow the [SSD1685 Rev. 0.11 datasheet](https://www.laskakit.cz/user/related_files/ssd1685.pdf).
