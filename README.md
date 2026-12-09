# nebular-rs

Rust library and `nebular` CLI for the Hanshow Nebular-350R-N **E3HG**. It drives the 384 x 184 black, white, and red SSD1685-family display through a CH343 USB-to-serial adapter and the TLSR8359's Telink single-wire interface (SWS).

## Wiring and build

Disconnect USB before wiring, and disconnect the label battery while powering the display from the adapter.

| CH343 adapter | Label pad |
| --- | --- |
| GND | GND |
| VCC selected to 3.3 V | VCC |
| TXD | SWS |
| RXD | TX |
| DTR# | NRST |

The label's RX pad stays unused. Commands and replies use 460800 baud, 8N1. On Windows, resident connections open with DTR and RTS deasserted so they can reconnect to a running session. RAM boot, register diagnostics, and destructive flash operations deliberately pulse reset.

Run `cargo build --release` and add `target/release` to your PATH, or use `cargo run -- <command>`. The build script compiles both TC32 variants when it finds `tc32-elf-gcc` in `NEBULAR_TC32_BIN`, on PATH, or under `../eink/upstream/ATC_TLSR_Paper/Firmware/tc32_windows/bin`. Set `NEBULAR_SKIP_FW_BUILD=1` to use prebuilt images from `firmware/build/`. When firmware images are absent, the host still builds and renders offline. Use `nebular build --output out` to export embedded images.

## Display and graphics

`--port` is optional when exactly one CH343 adapter is detected. Substitute the port reported by `ports`.

```powershell
nebular ports
nebular --port COM6 ram-boot --test --keep-awake
nebular --port COM6 ping
nebular --port COM6 show --image photo.jpg --dither atkinson-bwr --fit cover --preview photo.png
nebular --port COM6 patch --rect 16 72 140 32 --text "COUNT 007" --mode partial --auto-clean 5
nebular --port COM6 clear white
nebular --port COM6 clean
nebular --port COM6 inspect
nebular --port COM6 sleep

nebular render-preview --text "HELLO" --output card
nebular render-preview --image photo.webp --fit contain --rotate 90 --dither floyd-steinberg-bwr --output photo
```

RAM boot leaves the firmware running and preserves flash contents. `show`, `clear`, `patch` and panel commands reconnect directly to a live RAM or flash session. Images accept PNG, JPEG, BMP, GIF, and WebP. Use `--font path.ttf` for a custom font. Text defaults to Arial or Segoe UI on Windows, with a built-in bitmap fallback. A preview PNG shows the packed colour choices. The paired raw file stores the 8,832-byte black plane followed by the 8,832-byte red plane and can be reused with `show --planes card.bin`.

Start with a full image or clear before incremental updates. Successful updates record the frame and session token in `.nebular-state-<port>.json`. Use `--state` to share the same mirror across working directories. Use `--no-state` for stateless commands. `patch` requires a current mirror, and `clean` also accepts an explicit `--image`, `--text`, or `--planes`. Run a new `show` or `clear` after reset or when another client or a slot command changes the framebuffer.

`patch --mode partial` uses a differential B/W mask. `partial-mask` drives the full byte-aligned rectangle. Both reject red pixels anywhere in that aligned window unless `--fallback-clean` is supplied. `--mode region` supports red and uses the factory colour waveform, which can flash the whole screen. `show --mode fast-bw` drives the full B/W mask, and `fast-bw-diff` uses the firmware's previous black plane. The custom waveform is experimental across temperatures and long update streaks. Use `clean` to reload the factory waveform and both planes. Avoid running two clients against the same label at the same time.

```powershell
nebular wake
nebular led --red on --green off
nebular lut --frames 32 --rate 50 --border 0x3C
nebular lut --reset
nebular slot list
nebular slot save 0 --name "Counter" --planes card.bin
nebular slot load 0 --mode full
nebular config get
nebular config set --show-slot 0 --boot-refresh full --auto-clean 5
nebular config set --boot passive
nebular reboot
```

Persistent slot writes, erases, and configuration changes require flash-resident firmware. Slot list and load also work in RAM-safe mode. `listen` captures raw UART from a running session. `register-uart` resets the label and checks the return path using volatile registers.

## Backup, flash, and restore

Keep a verified factory backup before programming. `backup` reads 512 KiB in CRC-checked packets and saves both the binary and a JSON manifest. It boots RAM-safe firmware when a resident session does not answer. Keep the adapter and power connected throughout programming and verification.

```powershell
nebular --port COM6 backup factory.bin
nebular --port COM6 flash --confirm-flash
nebular --port COM6 restore factory.bin --confirm-restore
```

`flash` erases only the sectors covering the image below `0x0F000`, then verifies the written image by reading it back through firmware. `restore` rewrites `0x00000..0x77FFF` by default and verifies all 512 KiB against the backup plus the factory tail read from the device before programming. Pass `--include-factory-sectors` only when deliberately restoring the upper sectors from the correct label's backup. The host checks an accompanying manifest's SHA-256 by default, or accepts an explicit `--sha256`. For custom images use `flash --firmware image.bin` and, if necessary, `--ram-firmware nebular_fw_ram_safe.bin` for verification. Restore always needs the RAM-safe image.

## Library

```rust
use nebular_rs::{Canvas, DitherMode, Framebuffer, NebularDevice};
use nebular_rs::device::RefreshMode;

fn show_card(port: &str) -> nebular_rs::Result<()> {
    let canvas = Canvas::test_card("NEBULAR");
    let frame = Framebuffer::from_canvas(&canvas, DitherMode::Threshold)?;
    let mut device = NebularDevice::connect(Some(port))?;
    device.refresh(&frame, RefreshMode::Full, true)?;
    Ok(())
}
```

The `protocol` module exposes the NEB1 packet decoder and typed payloads. `Framebuffer::patch_rect` returns the aligned panel window and changed ranges for `NebularDevice::refresh_patch`. Run `cargo test` for the hardware-free suite.

Waveform layout, frame-rate codes, and panel inspection fields follow the [SSD1685 Rev. 0.11 datasheet](https://www.laskakit.cz/user/related_files/ssd1685.pdf).

