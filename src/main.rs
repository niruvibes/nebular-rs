#![forbid(unsafe_code)]

use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use clap::{Args, Parser, Subcommand, ValueEnum};
use nebular_rs::{
    Canvas, DitherMode, EMBEDDED_FW_FLASH, EMBEDDED_FW_RAM_SAFE, FitMode, Flasher, Framebuffer,
    NebularDevice, Rotation, SwsTransport,
    device::{Config, PanelInspection, RefreshMode, SlotLoadMode},
    flasher::{BackupManifest, FLASH_SIZE},
    image::{Color, FrameMirror, HEIGHT, Rect, TextFont, WIDTH, Window},
    lut::{DEFAULT_BORDER, FrameRate, Lut227, LutBuilder, Polarity},
    protocol::{InfoPayload, RefreshResult, temperature_c},
    sws,
};

#[derive(Parser)]
#[command(version, about = "Wired tools for the Hanshow Nebular-350R-N E3HG")]
struct Cli {
    /// Serial port. A single CH343 is automatically selected otherwise.
    #[arg(long, global = true)]
    port: Option<String>,
    /// Framebuffer mirror path. Defaults to a per-port file in the working directory.
    #[arg(long, global = true, conflicts_with = "no_state")]
    state: Option<PathBuf>,
    /// Operate without recording a framebuffer mirror.
    #[arg(long, global = true)]
    no_state: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List serial ports and identify CH343 adapters.
    Ports,
    /// Display MCU, firmware, flash and panel information.
    #[command(visible_alias = "ping")]
    Info,
    /// Reset and load firmware into volatile RAM.
    #[command(visible_alias = "start-session")]
    RamBoot {
        /// Override the embedded RAM-safe firmware image.
        #[arg(long)]
        firmware: Option<PathBuf>,
        /// Display a default diagnostic card after boot.
        #[arg(long, conflicts_with_all = ["image", "text", "planes"])]
        test: bool,
        #[command(flatten)]
        render: Render,
        #[arg(long)]
        keep_awake: bool,
    },
    /// Draw an image or diagnostic card across the panel.
    Show {
        #[command(flatten)]
        render: Render,
        #[arg(long, value_enum, default_value = "full")]
        mode: ShowMode,
        #[arg(long)]
        keep_awake: bool,
        /// Save the packed image as a PNG preview before connecting.
        #[arg(long, num_args = 0..=1, default_missing_value = "preview.png")]
        preview: Option<PathBuf>,
        /// Run a factory-waveform clean when a fast update overlaps red.
        #[arg(long)]
        fallback_clean: bool,
    },
    /// Replace a landscape rectangle in the current mirrored frame.
    #[command(visible_alias = "partial")]
    Patch {
        #[arg(long, num_args = 4, value_names = ["X", "Y", "W", "H"], required = true)]
        rect: Vec<u32>,
        #[command(flatten)]
        render: ImageRender,
        #[arg(long, value_enum, conflicts_with_all = ["image", "text"])]
        fill: Option<Color>,
        #[arg(long, value_enum, default_value = "partial")]
        mode: PatchMode,
        /// Clean at this many consecutive B/W refreshes. Zero disables it.
        #[arg(long)]
        auto_clean: Option<u8>,
        /// Run a clean with the patched image if the aligned window overlaps red.
        #[arg(long)]
        fallback_clean: bool,
        #[arg(long)]
        keep_awake: bool,
    },
    /// Clear the entire display.
    Clear {
        #[arg(value_enum)]
        color: Color,
        #[arg(long)]
        fast: bool,
        #[arg(long)]
        keep_awake: bool,
    },
    /// Reload both planes with the factory waveform to clear ghosting.
    Clean {
        #[command(flatten)]
        render: Render,
        #[arg(long)]
        keep_awake: bool,
    },
    /// Power down the panel.
    #[command(visible_alias = "stop-session")]
    Sleep,
    /// Power up the panel and read temperature.
    Wake,
    /// Read SSD1685-family OPTIONS, USERID, temperature and RAM sample.
    Inspect,
    /// Load or reset the custom B/W waveform.
    Lut {
        #[arg(value_name = "FILE", conflicts_with = "reset")]
        file: Option<PathBuf>,
        #[arg(long = "file", value_name = "FILE", conflicts_with_all = ["file", "reset"])]
        file_option: Option<PathBuf>,
        #[arg(long)]
        reset: bool,
        #[arg(long, conflicts_with_all = ["file", "file_option", "reset"])]
        frames: Option<u8>,
        /// SSD1685 frame rate in Hz, such as 50 or 62.5.
        #[arg(long, conflicts_with_all = ["file", "file_option", "reset"])]
        rate: Option<f32>,
        #[arg(long, value_parser = parse_byte, conflicts_with = "reset")]
        border: Option<u8>,
        #[arg(long, value_enum, conflicts_with_all = ["file", "file_option", "reset"])]
        white_polarity: Option<Polarity>,
        #[arg(long, value_enum, conflicts_with_all = ["file", "file_option", "reset"])]
        black_polarity: Option<Polarity>,
    },
    /// Set the onboard LEDs.
    Led {
        #[arg(long, value_enum)]
        red: Option<Switch>,
        #[arg(long, value_enum)]
        green: Option<Switch>,
    },
    /// Manage persistent flash image slots.
    Slot {
        #[command(subcommand)]
        command: SlotCommand,
    },
    /// Read or change the persistent boot settings.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Read a complete flash backup and write a SHA-256 manifest.
    Backup {
        #[arg(default_value = "nebular-backup.bin")]
        output: PathBuf,
        #[arg(long)]
        ram_firmware: Option<PathBuf>,
    },
    /// Permanently program firmware and verify every byte written.
    Flash {
        #[arg(long)]
        firmware: Option<PathBuf>,
        #[arg(long)]
        ram_firmware: Option<PathBuf>,
        #[arg(long)]
        confirm_flash: bool,
    },
    /// Restore a 512 KiB backup and verify the resulting flash.
    Restore {
        backup: PathBuf,
        #[arg(long)]
        sha256: Option<String>,
        /// Accept a backup without a supplied SHA-256 digest.
        #[arg(long)]
        allow_unverified: bool,
        #[arg(long)]
        include_factory_sectors: bool,
        #[arg(long)]
        confirm_restore: bool,
        #[arg(long)]
        ram_firmware: Option<PathBuf>,
    },
    /// Soft-reset the MCU.
    Reboot,
    /// Render an image, card or existing raw planes offline.
    RenderPreview {
        #[command(flatten)]
        render: Render,
        /// Output path stem. Writes .png and .bin.
        #[arg(short, long, default_value = "preview")]
        output: PathBuf,
    },
    /// Capture raw UART data without resetting the label.
    Listen {
        #[arg(long, default_value_t = 5)]
        seconds: u32,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Reset and check the SWS-to-UART return path without writing flash.
    RegisterUart,
    /// Read a portion of flash from running NEB1 firmware.
    FlashRead {
        #[arg(value_parser = parse_address)]
        address: u32,
        length: usize,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Export the firmware artifacts embedded by Cargo.
    Build {
        #[arg(short, long, default_value = ".")]
        output: PathBuf,
    },
}

#[derive(Subcommand)]
enum SlotCommand {
    List,
    Save {
        #[arg(value_parser = clap::value_parser!(u8).range(0..16))]
        slot: u8,
        #[arg(long, default_value = "")]
        name: String,
        #[arg(long, value_parser = parse_byte, default_value = "0")]
        flags: u8,
        #[command(flatten)]
        render: Render,
    },
    Load {
        #[arg(value_parser = clap::value_parser!(u8).range(0..16))]
        slot: u8,
        #[arg(long, value_enum, default_value = "full")]
        mode: SlotMode,
        #[arg(long)]
        keep_awake: bool,
    },
    Erase {
        #[arg(value_parser = clap::value_parser!(u8).range(0..16))]
        slot: u8,
    },
}

#[derive(Subcommand)]
enum ConfigCommand {
    Get,
    Set {
        #[arg(long, value_enum)]
        boot: Option<BootMode>,
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..16))]
        boot_slot: Option<u8>,
        /// Set boot mode to show-slot and choose its slot in one option.
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..16), conflicts_with_all = ["boot", "boot_slot"])]
        show_slot: Option<u8>,
        #[arg(long, value_enum)]
        boot_refresh: Option<BootRefresh>,
        #[arg(long)]
        auto_clean: Option<u8>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ShowMode {
    Full,
    FastBw,
    FastBwDiff,
}
#[derive(Clone, Copy, ValueEnum)]
enum PatchMode {
    Partial,
    PartialMask,
    Region,
}
#[derive(Clone, Copy, ValueEnum)]
enum SlotMode {
    LoadOnly,
    Full,
    #[value(alias = "fast-bw")]
    FastBwMask,
    FastBwDiff,
}
#[derive(Clone, Copy, ValueEnum)]
enum BootMode {
    Passive,
    ShowSlot,
}
#[derive(Clone, Copy, ValueEnum)]
enum BootRefresh {
    Full,
    FastBw,
}
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Switch {
    On,
    Off,
}

#[derive(Args)]
struct Render {
    #[command(flatten)]
    image_render: ImageRender,
    /// Use previously packed 17,664-byte image planes.
    #[arg(long, conflicts_with_all = ["image", "text"])]
    planes: Option<PathBuf>,
}
impl Render {
    fn specified(&self) -> bool {
        self.image_render.image.is_some()
            || self.image_render.text.is_some()
            || self.planes.is_some()
    }

    fn frame(&self) -> Result<Framebuffer> {
        if let Some(path) = &self.planes {
            return Ok(Framebuffer::from_bytes(&read(path)?)?);
        }
        let render = &self.image_render;
        let canvas = if let Some(path) = &render.image {
            Canvas::load(path, WIDTH, HEIGHT, render.fit, render.rotate)
                .with_context(|| format!("rendering {}", path.display()))?
        } else {
            Canvas::test_card_with_font(
                render.text.as_deref().unwrap_or("HELLO NEBULAR"),
                &render.font()?,
            )
        };
        Ok(Framebuffer::from_canvas(&canvas, render.dither)?)
    }
}

#[derive(Args)]
struct ImageRender {
    #[arg(long, conflicts_with = "text")]
    image: Option<PathBuf>,
    #[arg(long)]
    text: Option<String>,
    #[arg(long, value_enum, default_value = "threshold")]
    dither: DitherMode,
    #[arg(long, value_enum, default_value = "contain")]
    fit: FitMode,
    #[arg(long, value_enum, default_value = "0")]
    rotate: Rotation,
    #[arg(long)]
    font: Option<PathBuf>,
}
impl ImageRender {
    fn font(&self) -> Result<TextFont> {
        self.font
            .as_ref()
            .map_or_else(|| Ok(TextFont::default()), |path| Ok(TextFont::load(path)?))
    }

    fn tile(&self, rect: Rect, fill: Option<Color>) -> Result<Canvas> {
        if let Some(path) = &self.image {
            return Canvas::load(path, rect.width, rect.height, self.fit, self.rotate)
                .with_context(|| format!("rendering {}", path.display()));
        }
        let mut canvas = Canvas::new(rect.width, rect.height);
        if let Some(color) = fill {
            canvas.clear(color);
        } else if let Some(text) = &self.text {
            canvas.centered_text(text, Color::Black, &self.font()?);
        } else {
            bail!("patch requires --image, --text or --fill");
        }
        Ok(canvas)
    }
}

struct Connection<'a> {
    port: Option<&'a str>,
    state: Option<&'a Path>,
    no_state: bool,
}
impl Connection<'_> {
    fn connect(&self) -> Result<NebularDevice> {
        let mut device =
            NebularDevice::connect(self.port).context("connecting to resident NEB1 firmware")?;
        with_progress(&mut device);
        Ok(device)
    }

    fn cache_path(&self, port: &str) -> PathBuf {
        self.state.map(Path::to_path_buf).unwrap_or_else(|| {
            let safe = port
                .bytes()
                .map(|byte| {
                    if byte.is_ascii_alphanumeric() || byte == b'-' {
                        char::from(byte).to_ascii_lowercase()
                    } else {
                        '_'
                    }
                })
                .collect::<String>();
            PathBuf::from(format!(".nebular-state-{safe}.json"))
        })
    }

    fn mirror(&self, device: &NebularDevice) -> Result<Option<FrameMirror>> {
        if self.no_state {
            return Ok(None);
        }
        let path = self.cache_path(device.port());
        let data = match fs::read(&path) {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
        };
        let mirror: FrameMirror = serde_json::from_slice(&data)
            .with_context(|| format!("decoding {}", path.display()))?;
        Ok((mirror.port.eq_ignore_ascii_case(device.port())
            && mirror.token == device.session_token()
            && mirror.partial_count == device.info().partial_count)
            .then_some(mirror))
    }

    fn invalidate(&self, port: &str) -> Result<()> {
        if self.no_state {
            return Ok(());
        }
        let path = self.cache_path(port);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).with_context(|| format!("invalidating {}", path.display())),
        }
    }

    fn record(&self, device: &NebularDevice, frame: &Framebuffer, count: u16) -> Result<()> {
        if self.no_state {
            return Ok(());
        }
        let path = self.cache_path(device.port());
        let temp = path.with_extension(format!("{:016x}.tmp", rand::random::<u64>()));
        let data = serde_json::to_vec(&FrameMirror::new(
            device.port().to_owned(),
            device.session_token(),
            count,
            frame,
        ))?;
        let write = || -> Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            file.write_all(&data)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, &path)?;
            Ok(())
        };
        let result = write();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result.with_context(|| format!("saving framebuffer mirror {}", path.display()))
    }

    fn refresh(
        &self,
        device: &mut NebularDevice,
        frame: &Framebuffer,
        mode: RefreshMode,
        keep_awake: bool,
    ) -> Result<()> {
        self.invalidate(device.port())?;
        let result = device.refresh(frame, mode, keep_awake)?;
        print_refresh(result);
        self.record(device, frame, result.partial_count)
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let connection = Connection {
        port: cli.port.as_deref(),
        state: cli.state.as_deref(),
        no_state: cli.no_state,
    };
    match cli.command {
        Command::Ports => {
            for port in sws::ports()? {
                let label = if sws::is_ch343(&port) { " [CH343]" } else { "" };
                println!("{}{label}  {:?}", port.port_name, port.port_type);
            }
        }
        Command::Info => print_info(connection.connect()?.info()),
        Command::RamBoot {
            firmware,
            test,
            render,
            keep_awake,
        } => {
            let image = (test || render.specified())
                .then(|| render.frame())
                .transpose()?;
            let firmware = firmware_bytes(firmware.as_deref(), EMBEDDED_FW_RAM_SAFE)?;
            let mut device = NebularDevice::ram_boot(connection.port, &firmware)?;
            connection.invalidate(device.port())?;
            with_progress(&mut device);
            print_info(device.info());
            if let Some(frame) = image {
                connection.refresh(&mut device, &frame, RefreshMode::Full, keep_awake)?;
            }
        }
        Command::Show {
            render,
            mode,
            keep_awake,
            preview,
            fallback_clean,
        } => {
            let frame = render.frame()?;
            if let Some(path) = preview {
                frame.save_png(path)?;
            }
            let mut device = connection.connect()?;
            let mode = match mode {
                ShowMode::Full => RefreshMode::Full,
                ShowMode::FastBw => RefreshMode::Fast { mask: true },
                ShowMode::FastBwDiff => RefreshMode::Fast { mask: false },
            };
            let mode = if matches!(mode, RefreshMode::Fast { .. }) {
                let previous = connection
                    .mirror(&device)?
                    .map(|state| state.frame())
                    .transpose()?;
                let red = frame.red_in_window(Window::FULL)
                    || previous
                        .as_ref()
                        .is_some_and(|frame| frame.red_in_window(Window::FULL));
                bw_or_cleanup(mode, red, fallback_clean)?
            } else {
                mode
            };
            connection.refresh(&mut device, &frame, mode, keep_awake)?;
        }
        Command::Patch {
            rect,
            render,
            fill,
            mode,
            auto_clean,
            fallback_clean,
            keep_awake,
        } => {
            let rect = Rect {
                x: rect[0],
                y: rect[1],
                width: rect[2],
                height: rect[3],
            };
            rect.window()?;
            let tile = render.tile(rect, fill)?;
            let mut device = connection.connect()?;
            let mirror = connection.mirror(&device)?.context(
                "patch needs a current framebuffer mirror; first run show or clear in this session",
            )?;
            let dither = if fill.is_some() {
                DitherMode::Threshold
            } else {
                render.dither
            };
            let patch = mirror.frame()?.patch_rect(rect, &tile, dither)?;
            if patch.ranges().is_empty() {
                println!("Image unchanged");
                return Ok(());
            }
            let mode = match mode {
                PatchMode::Region => RefreshMode::Region(patch.window()),
                PatchMode::Partial | PatchMode::PartialMask => {
                    let limit = auto_clean.unwrap_or(device.info().auto_clean_limit);
                    if limit != 0 && device.info().partial_count >= u16::from(limit) {
                        eprintln!(
                            "Reached {limit} partial refreshes. Running a clean with the patched image."
                        );
                        RefreshMode::Clean
                    } else {
                        let mode = RefreshMode::Partial {
                            window: patch.window(),
                            mask: matches!(mode, PatchMode::PartialMask),
                        };
                        bw_or_cleanup(mode, patch.validate_bw().is_err(), fallback_clean)?
                    }
                }
            };
            if matches!(mode, RefreshMode::Clean) {
                connection.refresh(&mut device, patch.frame(), mode, keep_awake)?;
            } else {
                connection.invalidate(device.port())?;
                let bytes: usize = patch.ranges().iter().map(std::ops::Range::len).sum();
                let result = device.refresh_patch(&patch, mode, keep_awake)?;
                println!("Transferred {bytes} framebuffer bytes");
                print_refresh(result);
                connection.record(&device, patch.frame(), result.partial_count)?;
            }
        }
        Command::Clear {
            color,
            fast,
            keep_awake,
        } => {
            ensure!(
                !fast || color != Color::Red,
                "--fast supports white or black"
            );
            let mut device = connection.connect()?;
            if fast && let Some(mirror) = connection.mirror(&device)? {
                ensure!(
                    !mirror.frame()?.red_in_window(Window::FULL),
                    "clear without --fast to remove existing red"
                );
            }
            connection.invalidate(device.port())?;
            let result = device.clear(color, fast, keep_awake)?;
            print_refresh(result);
            connection.record(&device, &Framebuffer::filled(color), result.partial_count)?;
        }
        Command::Clean { render, keep_awake } => {
            let explicit = render.specified().then(|| render.frame()).transpose()?;
            let mut device = connection.connect()?;
            let frame = match explicit {
                Some(frame) => frame,
                None => connection
                    .mirror(&device)?
                    .context(
                        "clean needs a current framebuffer mirror or --image, --text, or --planes",
                    )?
                    .frame()?,
            };
            connection.refresh(&mut device, &frame, RefreshMode::Clean, keep_awake)?;
        }
        Command::Sleep => connection.connect()?.sleep()?,
        Command::Wake => print_temp(connection.connect()?.wake()?),
        Command::Inspect => print_inspection(&connection.connect()?.inspect()?),
        Command::Lut {
            file,
            file_option,
            reset,
            frames,
            rate,
            border,
            white_polarity,
            black_polarity,
        } => {
            if reset {
                connection.connect()?.reset_lut()?;
                println!("Built-in LUT selected");
            } else {
                let border = border.unwrap_or(DEFAULT_BORDER);
                let lut = if let Some(path) = file.or(file_option) {
                    Lut227::load(path, border)?
                } else {
                    let defaults = LutBuilder::default();
                    LutBuilder {
                        frames: frames.unwrap_or(defaults.frames),
                        border,
                        rate: rate
                            .map(FrameRate::from_hz)
                            .transpose()?
                            .unwrap_or(defaults.rate),
                        white: white_polarity.unwrap_or(defaults.white),
                        black: black_polarity.unwrap_or(defaults.black),
                    }
                    .build()?
                };
                connection.connect()?.set_lut(&lut)?;
                println!(
                    "Uploaded 227-byte LUT at {} Hz, border 0x{:02x}",
                    lut.rate().hz(),
                    lut.border
                );
            }
        }
        Command::Led { red, green } => {
            ensure!(red.is_some() || green.is_some(), "specify --red or --green");
            let mut device = connection.connect()?;
            let previous = device.info().led_state;
            let state = device.set_led(
                red.map_or(previous & 1 != 0, |value| value == Switch::On),
                green.map_or(previous & 2 != 0, |value| value == Switch::On),
            )?;
            print_led(state);
        }
        Command::Slot { command } => slots(&connection, command)?,
        Command::Config { command } => config(&connection, command)?,
        Command::Backup {
            output,
            ram_firmware,
        } => {
            let ram = firmware_bytes(ram_firmware.as_deref(), EMBEDDED_FW_RAM_SAFE)?;
            let (path, info) = Flasher::new(connection.port, &ram).backup(&output)?;
            println!(
                "{} bytes saved to {} (SHA-256 {})",
                info.size,
                output.display(),
                info.sha256
            );
            println!("Manifest: {}", path.display());
        }
        Command::Flash {
            firmware,
            ram_firmware,
            confirm_flash,
        } => {
            ensure!(confirm_flash, "permanent flash requires --confirm-flash");
            let flash = firmware_bytes(firmware.as_deref(), EMBEDDED_FW_FLASH)?;
            let ram = firmware_bytes(ram_firmware.as_deref(), EMBEDDED_FW_RAM_SAFE)?;
            let result = Flasher::new(connection.port, &ram).flash(&flash, confirm_flash)?;
            println!(
                "Wrote {} bytes, verified {} bytes (SHA-256 {})",
                result.written, result.verified, result.sha256
            );
        }
        Command::Restore {
            backup,
            sha256,
            allow_unverified,
            include_factory_sectors,
            confirm_restore,
            ram_firmware,
        } => {
            ensure!(confirm_restore, "restore requires --confirm-restore");
            let manifest_path = backup.with_extension("json");
            let sha256 = if sha256.is_none()
                && !backup
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                && manifest_path.try_exists()?
            {
                let manifest: BackupManifest = serde_json::from_slice(&read(&manifest_path)?)?;
                Some(manifest.sha256)
            } else {
                sha256
            };
            ensure!(
                sha256.is_some() || allow_unverified,
                "restore requires a backup SHA-256 manifest or --sha256. Use --allow-unverified to restore without a digest"
            );
            let ram = firmware_bytes(ram_firmware.as_deref(), EMBEDDED_FW_RAM_SAFE)?;
            let flasher = Flasher::new(connection.port, &ram);
            let bytes = read(&backup)?;
            let result = if let Some(expected) = sha256.as_deref() {
                flasher.restore(
                    &bytes,
                    Some(expected),
                    include_factory_sectors,
                    confirm_restore,
                )?
            } else {
                flasher.restore_without_backup_digest(
                    &bytes,
                    include_factory_sectors,
                    confirm_restore,
                )?
            };
            println!(
                "Restored {} bytes, verified {} bytes (SHA-256 {})",
                result.written, result.verified, result.sha256
            );
        }
        Command::Reboot => {
            let mut device = connection.connect()?;
            connection.invalidate(device.port())?;
            device.reboot()?;
        }
        Command::RenderPreview { render, output } => {
            let frame = render.frame()?;
            frame.save_png(output.with_extension("png"))?;
            fs::write(output.with_extension("bin"), frame.as_bytes())?;
            println!(
                "Rendered {} and {}",
                output.with_extension("png").display(),
                output.with_extension("bin").display()
            );
        }
        Command::Listen { seconds, output } => {
            let mut transport = SwsTransport::open(connection.port)?;
            let until = Instant::now() + Duration::from_secs(u64::from(seconds));
            let mut buffer = [0; 1024];
            let mut sink: Box<dyn Write> = match output {
                Some(path) => Box::new(fs::File::create(path)?),
                None => Box::new(std::io::stdout().lock()),
            };
            while Instant::now() < until {
                let count = transport.read(&mut buffer)?;
                sink.write_all(&buffer[..count])?;
            }
            sink.flush()?;
        }
        Command::RegisterUart => {
            let mut transport = SwsTransport::open(connection.port)?;
            transport.activate()?;
            let result = transport.check_register_uart();
            transport.reset()?;
            result?;
            println!("SWS register UART acknowledgement received");
        }
        Command::FlashRead {
            address,
            length,
            output,
        } => {
            ensure!(
                length > 0 && u64::from(address).saturating_add(length as u64) <= FLASH_SIZE as u64,
                "flash read range must fit inside 512 KiB"
            );
            let mut device = connection.connect()?;
            let mut bytes = Vec::with_capacity(length);
            for offset in (0..length).step_by(256) {
                bytes.extend(
                    device
                        .flash_read(address + offset as u32, (length - offset).min(256) as u16)?,
                );
            }
            fs::write(output, bytes)?;
        }
        Command::Build { output } => {
            ensure!(
                nebular_rs::EMBEDDED_FW_AVAILABLE,
                "Cargo did not embed both firmware images"
            );
            fs::create_dir_all(&output)?;
            fs::write(output.join("nebular_fw_flash.bin"), EMBEDDED_FW_FLASH)?;
            fs::write(output.join("nebular_fw_ram_safe.bin"), EMBEDDED_FW_RAM_SAFE)?;
            println!("Exported both firmware images to {}", output.display());
        }
    }
    Ok(())
}

fn slots(connection: &Connection<'_>, command: SlotCommand) -> Result<()> {
    match command {
        SlotCommand::List => {
            for (index, slot) in connection.connect()?.slots()?.into_iter().enumerate() {
                if slot.valid {
                    println!(
                        "{index:2}  flags=0x{:02x}  crc32={:08x}  {:?}",
                        slot.flags,
                        slot.frame_crc32,
                        slot.display_name()
                    );
                } else {
                    println!("{index:2}  empty");
                }
            }
        }
        SlotCommand::Save {
            slot,
            name,
            flags,
            render,
        } => {
            ensure!(
                render.specified(),
                "slot save requires --image, --text or --planes"
            );
            ensure!(
                name.len() <= 32 && !name.contains('\0'),
                "slot name must contain at most 32 UTF-8 bytes and no NUL"
            );
            let frame = render.frame()?;
            let mut device = connection.connect()?;
            ensure!(
                !device.info().ram_safe(),
                "slot save requires flash-resident firmware"
            );
            connection.invalidate(device.port())?;
            device.save_slot(slot, flags, &name, &frame)?;
            println!("Saved slot {slot}");
        }
        SlotCommand::Load {
            slot,
            mode,
            keep_awake,
        } => {
            let mode = match mode {
                SlotMode::LoadOnly => SlotLoadMode::LoadOnly,
                SlotMode::Full => SlotLoadMode::Full,
                SlotMode::FastBwMask => SlotLoadMode::FastBwMask,
                SlotMode::FastBwDiff => SlotLoadMode::FastBwDiff,
            };
            let mut device = connection.connect()?;
            connection.invalidate(device.port())?;
            if let Some(result) = device.load_slot(slot, mode, keep_awake)? {
                print_refresh(result);
            }
            println!("Loaded slot {slot}");
        }
        SlotCommand::Erase { slot } => {
            connection.connect()?.erase_slot(slot)?;
            println!("Erased slot {slot}");
        }
    }
    Ok(())
}

fn config(connection: &Connection<'_>, command: ConfigCommand) -> Result<()> {
    let mut device = connection.connect()?;
    let current = device.get_config()?;
    match command {
        ConfigCommand::Get => print_config(current),
        ConfigCommand::Set {
            boot,
            boot_slot,
            show_slot,
            boot_refresh,
            auto_clean,
        } => {
            ensure!(
                boot.is_some()
                    || boot_slot.is_some()
                    || show_slot.is_some()
                    || boot_refresh.is_some()
                    || auto_clean.is_some(),
                "specify a configuration setting"
            );
            let mode = if show_slot.is_some() {
                1
            } else {
                boot.map_or(current.boot_mode, |mode| mode as u8)
            };
            let slot = show_slot.or(boot_slot).unwrap_or(current.boot_slot);
            let refresh = boot_refresh.map_or(current.boot_refresh_mode, |mode| mode as u8);
            let limit = auto_clean.unwrap_or(current.auto_clean_limit);
            device.set_config(mode, slot, refresh, limit)?;
            print_config(device.get_config()?);
        }
    }
    Ok(())
}

fn bw_or_cleanup(mode: RefreshMode, red: bool, fallback: bool) -> Result<RefreshMode> {
    if !red {
        return Ok(mode);
    }
    ensure!(
        fallback,
        "B/W refresh overlaps red; use --fallback-clean or a colour refresh"
    );
    eprintln!("B/W refresh overlaps red. Running a clean with the requested image.");
    Ok(RefreshMode::Clean)
}

fn with_progress(device: &mut NebularDevice) {
    device.on_progress(|event| {
        if event.stage == 1 {
            eprintln!("Refresh started (mode 0x{:02x})", event.mode);
        }
    });
}

fn print_info(info: &InfoPayload) {
    println!(
        "Firmware {}.{}.{} ({})",
        info.fw_major,
        info.fw_minor,
        info.fw_patch,
        if info.ram_safe() { "RAM-safe" } else { "flash" }
    );
    println!(
        "MCU chip ID {}, flash JEDEC {}, status 0x{:02x}",
        hex::encode(info.chip_id),
        hex::encode(info.jedec),
        info.flash_status
    );
    println!(
        "Panel awake={}, partial active={}, partial count={}, custom LUT={}",
        info.panel_awake, info.partial_active, info.partial_count, info.custom_lut_loaded
    );
    print_temp(info.temp_raw);
    print_led(info.led_state);
    println!(
        "Boot mode {}, slot {}, auto-clean limit {}, uptime {} ms",
        info.boot_mode, info.boot_slot, info.auto_clean_limit, info.uptime_ms
    );
}

fn print_refresh(result: RefreshResult) {
    println!(
        "Refresh completed in {} ms, partial count {}",
        result.refresh_ms, result.partial_count
    );
    print_temp(result.temp_raw);
}

fn print_temp(raw: u16) {
    println!("Temperature {:.2} C (raw 0x{raw:04x})", temperature_c(raw));
}

fn print_led(state: u8) {
    let on = |bit| if state & bit != 0_u8 { "on" } else { "off" };
    println!("LEDs red {}, green {}", on(1), on(2));
}

fn print_inspection(panel: &PanelInspection) {
    let options = panel.options;
    println!("OPTIONS {}", hex::encode(options));
    println!("  VCOM OTP selection 0x{:02x}", options[0]);
    if options[1] <= 0x78 && options[1].is_multiple_of(4) {
        println!("  VCOM -{:.2} V", f32::from(options[1]) / 40.0);
    } else {
        println!("  VCOM register 0x{:02x}", options[1]);
    }
    println!(
        "  Display modes {}, ping-pong {}",
        hex::encode(&options[2..7]),
        options[6] & 0x40 != 0
    );
    println!("  Waveform version {}", hex::encode(&options[7..11]));
    println!("USERID {}", hex::encode(panel.userid));
    print_temp(panel.temp_raw);
    println!("RAM {}", hex::encode(panel.ram_sample));
}

fn print_config(config: Config) {
    let mode = if config.boot_mode == 0 {
        "passive"
    } else {
        "show-slot"
    };
    let refresh = if config.boot_refresh_mode == 0 {
        "full"
    } else {
        "fast-bw"
    };
    println!(
        "Config v{}, boot {mode}, slot {}, refresh {refresh}, auto-clean limit {} (CRC32 {:08x})",
        config.version, config.boot_slot, config.auto_clean_limit, config.crc32
    );
}

fn firmware_bytes(path: Option<&Path>, embedded: &[u8]) -> Result<Vec<u8>> {
    match path {
        Some(path) => read(path),
        None => Ok(embedded.to_vec()),
    }
}

fn read(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).with_context(|| format!("reading {}", path.display()))
}

fn parse_address(value: &str) -> Result<u32> {
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        Ok(u32::from_str_radix(hex, 16)?)
    } else {
        Ok(value.parse()?)
    }
}

fn parse_byte(value: &str) -> Result<u8> {
    u8::try_from(parse_address(value)?).map_err(|_| anyhow!("expected a byte from 0 to 255"))
}

#[cfg(test)]
mod tests {
    use super::{Cli, Connection, fs};
    use clap::CommandFactory;

    #[test]
    fn cli_arguments_are_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn no_state_skips_invalidation_of_existing_mirror() {
        let path = std::env::temp_dir().join(format!(
            "nebular-mirror-{:016x}.json",
            rand::random::<u64>()
        ));
        fs::write(&path, b"existing mirror").unwrap();
        let connection = Connection {
            port: Some("mock"),
            state: Some(&path),
            no_state: true,
        };
        let result = connection
            .invalidate("mock")
            .and_then(|()| Ok(fs::read(&path)?));
        let _ = fs::remove_file(&path);
        assert_eq!(result.unwrap(), b"existing mirror");
    }
}
