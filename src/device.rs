use std::time::{Duration, Instant};

use crate::error::{invalid, protocol};
use crate::flasher::FLASH_SIZE;
use crate::image::{Color, Framebuffer, Patch, Window};
use crate::lut::Lut227;
use crate::protocol::{
    self as wire, EXTRA_LEN, FB_CURR_SWS, InfoPayload, LUT_RAM_SWS, MAILBOX_DOORBELL_SWS,
    MAILBOX_SWS, Op, Packet, PacketDecoder, ProgressEvent, RefreshResult, exact, word16, word32,
};
use crate::{Error, Result, SwsTransport};

const NORMAL_TIMEOUT: Duration = Duration::from_secs(3);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(120);
const FLASH_TIMEOUT: Duration = Duration::from_secs(30);
const RAM_IMAGE_LIMIT: usize = 12_288;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshMode {
    Full,
    Region(Window),
    Partial { window: Window, mask: bool },
    Fast { mask: bool },
    Clean,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum SlotLoadMode {
    LoadOnly = 0,
    Full = 1,
    FastBwMask = 2,
    FastBwDiff = 3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub valid: bool,
    pub flags: u8,
    pub frame_crc32: u32,
    pub name: [u8; 32],
}
impl Slot {
    pub fn display_name(&self) -> String {
        let end = self
            .name
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(self.name.len());
        String::from_utf8_lossy(&self.name[..end]).into_owned()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub magic: u32,
    pub version: u8,
    pub boot_mode: u8,
    pub boot_slot: u8,
    pub boot_refresh_mode: u8,
    pub auto_clean_limit: u8,
    pub reserved: [u8; 3],
    pub crc32: u32,
}
impl Config {
    pub fn parse(data: &[u8]) -> Result<Self> {
        exact(data, 16)?;
        let crc32 = word32(data, 12);
        if crc32fast::hash(&data[..12]) != crc32 {
            return Err(protocol("invalid configuration CRC32"));
        }
        Ok(Self {
            magic: word32(data, 0),
            version: data[4],
            boot_mode: data[5],
            boot_slot: data[6],
            boot_refresh_mode: data[7],
            auto_clean_limit: data[8],
            reserved: data[9..12].try_into().unwrap(),
            crc32,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelInspection {
    pub options: [u8; 11],
    pub userid: [u8; 30],
    pub temp_raw: u16,
    pub ram_sample: [u8; 32],
}

pub struct NebularDevice {
    transport: SwsTransport,
    decoder: PacketDecoder,
    token: u32,
    seq: u32,
    doorbell: u8,
    info: InfoPayload,
    progress: Option<Box<dyn FnMut(ProgressEvent)>>,
}

impl NebularDevice {
    pub fn connect(port: Option<&str>) -> Result<Self> {
        Self::connect_transport(SwsTransport::open(port)?)
    }

    pub fn connect_transport(mut transport: SwsTransport) -> Result<Self> {
        transport.clear_input()?;
        let mut decoder = PacketDecoder::default();
        let mut seq = random_seq();
        let mut doorbell = rand::random();
        let mut crc_errors = 0;
        for _ in 0..2 {
            commit(
                &mut transport,
                seq,
                doorbell,
                Op::Ping,
                [0; 4],
                &[],
                [0; EXTRA_LEN],
            )?;
            match wait_for(
                &mut transport,
                &mut decoder,
                None,
                seq,
                Op::Ping,
                NORMAL_TIMEOUT,
                &mut None,
            ) {
                Ok(packet) => {
                    return Self::from_initial(transport, decoder, doorbell, &packet, Op::Ping);
                }
                Err(Error::Timeout(_)) => {
                    seq = next_seq(seq);
                    doorbell = doorbell.wrapping_add(1);
                    crc_errors = decoder.crc_errors;
                }
                Err(error) => return Err(error),
            }
        }
        if crc_errors > 0 {
            return Err(protocol(
                "resident PING timed out after receiving corrupt UART packets",
            ));
        }
        Err(Error::Timeout("resident PING reply"))
    }

    pub fn ram_boot(port: Option<&str>, firmware: &[u8]) -> Result<Self> {
        validate_ram_firmware(firmware)?;
        Self::ram_boot_transport(SwsTransport::open(port)?, firmware)
    }

    pub fn ram_boot_transport(mut transport: SwsTransport, firmware: &[u8]) -> Result<Self> {
        validate_ram_firmware(firmware)?;
        transport.activate()?;
        transport.check_register_uart()?;
        transport.write(0x40000, firmware)?;
        let token = random_seq();
        let boot_seq = random_seq();
        transport.write(MAILBOX_SWS + 0x04, &token.to_le_bytes())?;
        transport.write(MAILBOX_SWS + 0x08, &boot_seq.to_le_bytes())?;
        transport.write(MAILBOX_DOORBELL_SWS, &[0])?;
        transport.clear_input()?;
        let blocks = firmware.len().div_ceil(256) as u8;
        transport.write(0x60c, &[blocks, blocks + 1])?;
        transport.write(0x602, &[0x88])?;
        let mut decoder = PacketDecoder::default();
        let until = Instant::now() + NORMAL_TIMEOUT;
        let marker = b"NEBFW1";
        let mut banner = Vec::new();
        let mut saw_banner = false;
        let mut boot = None;
        let mut buffer = [0; 512];
        while Instant::now() < until {
            let count = transport.read(&mut buffer)?;
            let data = &buffer[..count];
            if !saw_banner {
                banner.extend_from_slice(data);
                saw_banner = banner.windows(marker.len()).any(|window| window == marker);
                banner.drain(..banner.len().saturating_sub(marker.len() - 1));
            }
            decoder.push(data);
            while let Some(packet) = decoder.next_packet() {
                if packet.op == Op::Boot as u16 && packet.token == token && packet.seq == boot_seq {
                    boot = Some(packet);
                    break;
                }
            }
            if saw_banner && let Some(packet) = boot.take() {
                if let Err(error) = packet.check(Op::Boot) {
                    let _ = transport.reset();
                    return Err(error);
                }
                let info = match InfoPayload::parse(&packet.payload) {
                    Ok(info) => info,
                    Err(error) => {
                        let _ = transport.reset();
                        return Err(error);
                    }
                };
                if !info.ram_safe() {
                    let _ = transport.reset();
                    return Err(protocol("RAM image booted without the RAM-safe build flag"));
                }
                return Ok(Self {
                    transport,
                    decoder,
                    token: packet.token,
                    seq: packet.seq,
                    doorbell: 0,
                    info,
                    progress: None,
                });
            }
        }
        let _ = transport.reset();
        Err(Error::Timeout(if saw_banner {
            "EVENT_BOOT"
        } else {
            "NEBFW1 boot banner"
        }))
    }

    fn from_initial(
        transport: SwsTransport,
        decoder: PacketDecoder,
        doorbell: u8,
        packet: &Packet,
        op: Op,
    ) -> Result<Self> {
        packet.check(op)?;
        Ok(Self {
            transport,
            decoder,
            token: packet.token,
            seq: packet.seq,
            doorbell,
            info: InfoPayload::parse(&packet.payload)?,
            progress: None,
        })
    }

    pub fn port(&self) -> &str {
        self.transport.name()
    }
    pub fn session_token(&self) -> u32 {
        self.token
    }
    /// Cached device information, updated by PING and successful state changes.
    pub fn info(&self) -> &InfoPayload {
        &self.info
    }
    pub fn into_transport(self) -> SwsTransport {
        self.transport
    }
    pub fn on_progress(&mut self, callback: impl FnMut(ProgressEvent) + 'static) {
        self.progress = Some(Box::new(callback));
    }

    pub fn ping(&mut self) -> Result<InfoPayload> {
        let data = self.command(Op::Ping, [0; 4], &[], [0; EXTRA_LEN], NORMAL_TIMEOUT)?;
        self.info = InfoPayload::parse(&data)?;
        Ok(self.info.clone())
    }

    pub fn refresh(
        &mut self,
        frame: &Framebuffer,
        mode: RefreshMode,
        keep_awake: bool,
    ) -> Result<RefreshResult> {
        let bw_window = match mode {
            RefreshMode::Partial { window, .. } => Some(window),
            RefreshMode::Fast { .. } => Some(Window::FULL),
            _ => None,
        };
        if bw_window.is_some_and(|window| frame.red_in_window(window)) {
            return Err(invalid(
                "B/W update overlaps red pixels in the byte-aligned window",
            ));
        }
        self.upload_frame(frame)?;
        self.refresh_uploaded(frame, mode, keep_awake)
    }

    pub fn refresh_patch(
        &mut self,
        patch: &Patch,
        mode: RefreshMode,
        keep_awake: bool,
    ) -> Result<RefreshResult> {
        if let RefreshMode::Region(window) | RefreshMode::Partial { window, .. } = mode
            && window != patch.window()
        {
            return Err(invalid("refresh window must match the patch window"));
        }
        if matches!(mode, RefreshMode::Partial { .. } | RefreshMode::Fast { .. }) {
            patch.validate_bw()?;
        }
        if matches!(mode, RefreshMode::Fast { .. }) && patch.frame().red_in_window(Window::FULL) {
            return Err(invalid(
                "fast update overlaps red pixels in the framebuffer",
            ));
        }
        for range in patch.ranges() {
            self.transport.write(
                FB_CURR_SWS + range.start as u32,
                &patch.frame().as_bytes()[range.clone()],
            )?;
        }
        self.refresh_uploaded(patch.frame(), mode, keep_awake)
    }

    fn upload_frame(&mut self, frame: &Framebuffer) -> Result<()> {
        self.transport.write(FB_CURR_SWS, frame.as_bytes())
    }

    fn refresh_uploaded(
        &mut self,
        frame: &Framebuffer,
        mode: RefreshMode,
        keep_awake: bool,
    ) -> Result<RefreshResult> {
        let mut extra = [0; EXTRA_LEN];
        let (op, args) = match mode {
            RefreshMode::Full => (Op::FullRefresh, [keep_awake as u32, 0, 0, 0]),
            RefreshMode::Region(window) => {
                extra[0] = keep_awake as u8;
                (Op::RegionRefresh, window.args())
            }
            RefreshMode::Partial { window, mask } => {
                extra[0] = (mask as u8) | ((keep_awake as u8) << 1);
                (Op::PartialBwRefresh, window.args())
            }
            RefreshMode::Fast { mask } => (
                Op::FastBwFull,
                [(mask as u32) | ((keep_awake as u32) << 1), 0, 0, 0],
            ),
            RefreshMode::Clean => (Op::CleanRefresh, [keep_awake as u32, 0, 0, 0]),
        };
        let data = self.command(op, args, frame.as_bytes(), extra, REFRESH_TIMEOUT)?;
        self.record_refresh(
            &data,
            keep_awake,
            matches!(op, Op::PartialBwRefresh | Op::FastBwFull),
        )
    }

    pub fn clear(&mut self, color: Color, fast: bool, keep_awake: bool) -> Result<RefreshResult> {
        if fast && color == Color::Red {
            return Err(invalid("fast clear supports white or black"));
        }
        let flags = (fast as u32) | ((keep_awake as u32) << 1);
        let data = self.command(
            Op::ClearScreen,
            [color as u32, flags, 0, 0],
            &[],
            [0; EXTRA_LEN],
            REFRESH_TIMEOUT,
        )?;
        self.record_refresh(&data, keep_awake, fast)
    }

    pub fn clean(&mut self, frame: &Framebuffer, keep_awake: bool) -> Result<RefreshResult> {
        self.refresh(frame, RefreshMode::Clean, keep_awake)
    }

    pub fn sleep(&mut self) -> Result<()> {
        self.empty_command(Op::PanelSleep, [0; 4], NORMAL_TIMEOUT)?;
        self.info.panel_awake = false;
        self.info.partial_active = false;
        Ok(())
    }

    pub fn wake(&mut self) -> Result<u16> {
        let data = self.command(Op::PanelWake, [0; 4], &[], [0; EXTRA_LEN], FLASH_TIMEOUT)?;
        exact(&data, 2)?;
        self.info.panel_awake = true;
        self.info.partial_active = false;
        self.info.temp_raw = word16(&data, 0);
        Ok(self.info.temp_raw)
    }

    pub fn inspect(&mut self) -> Result<PanelInspection> {
        let data = self.command(Op::InspectPanel, [0; 4], &[], [0; EXTRA_LEN], FLASH_TIMEOUT)?;
        exact(&data, 75)?;
        self.info.temp_raw = word16(&data, 41);
        Ok(PanelInspection {
            options: data[..11].try_into().unwrap(),
            userid: data[11..41].try_into().unwrap(),
            temp_raw: self.info.temp_raw,
            ram_sample: data[43..].try_into().unwrap(),
        })
    }

    pub fn set_led(&mut self, red: bool, green: bool) -> Result<u8> {
        let mask = (red as u32) | ((green as u32) << 1);
        let data = self.command(
            Op::SetLed,
            [mask, 0, 0, 0],
            &[],
            [0; EXTRA_LEN],
            NORMAL_TIMEOUT,
        )?;
        exact(&data, 1)?;
        self.info.led_state = data[0];
        Ok(self.info.led_state)
    }

    pub fn set_lut(&mut self, lut: &Lut227) -> Result<()> {
        let ram = lut.ram_block();
        self.transport.write(LUT_RAM_SWS, &ram)?;
        let data = self.command(
            Op::SetLut,
            [lut.border.into(), 0, 0, 0],
            &ram[..228],
            [0; EXTRA_LEN],
            NORMAL_TIMEOUT,
        )?;
        self.record_lut(&data, true)
    }

    pub fn reset_lut(&mut self) -> Result<()> {
        let data = self.command(
            Op::SetLut,
            [0, 1, 0, 0],
            &[],
            [0; EXTRA_LEN],
            NORMAL_TIMEOUT,
        )?;
        self.record_lut(&data, false)
    }

    fn record_lut(&mut self, data: &[u8], custom: bool) -> Result<()> {
        exact(data, 0)?;
        self.info.custom_lut_loaded = custom;
        self.info.partial_active = false;
        Ok(())
    }

    pub fn flash_read(&mut self, address: u32, len: u16) -> Result<Vec<u8>> {
        if !(1..=256).contains(&len) || u64::from(address) + u64::from(len) > FLASH_SIZE as u64 {
            return Err(invalid(
                "flash read must be 1..256 bytes within the 512 KiB chip",
            ));
        }
        let data = self.command(
            Op::FlashRead,
            [address, len.into(), 0, 0],
            &[],
            [0; EXTRA_LEN],
            NORMAL_TIMEOUT,
        )?;
        exact(&data, len.into())?;
        Ok(data)
    }

    pub fn slots(&mut self) -> Result<Vec<Slot>> {
        let data = self.command(Op::SlotList, [0; 4], &[], [0; EXTRA_LEN], FLASH_TIMEOUT)?;
        exact(&data, 16 * 40)?;
        Ok(data
            .as_chunks::<40>()
            .0
            .iter()
            .map(|entry| Slot {
                valid: entry[0] != 0,
                flags: entry[1],
                frame_crc32: word32(entry, 4),
                name: entry[8..40].try_into().unwrap(),
            })
            .collect())
    }

    pub fn save_slot(
        &mut self,
        slot: u8,
        flags: u8,
        name: &str,
        frame: &Framebuffer,
    ) -> Result<()> {
        validate_slot(slot)?;
        if self.info.ram_safe() {
            return Err(Error::Device {
                op: Op::SlotSave,
                status: wire::Status::RamSafeMode,
            });
        }
        if name.len() > EXTRA_LEN || name.contains('\0') {
            return Err(invalid(
                "slot name must contain at most 32 UTF-8 bytes and no NUL",
            ));
        }
        let mut extra = [0; EXTRA_LEN];
        extra[..name.len()].copy_from_slice(name.as_bytes());
        self.upload_frame(frame)?;
        exact(
            &self.command(
                Op::SlotSave,
                [slot.into(), flags.into(), 0, 0],
                frame.as_bytes(),
                extra,
                FLASH_TIMEOUT,
            )?,
            0,
        )
    }

    pub fn load_slot(
        &mut self,
        slot: u8,
        mode: SlotLoadMode,
        keep_awake: bool,
    ) -> Result<Option<RefreshResult>> {
        validate_slot(slot)?;
        let data = self.command(
            Op::SlotLoad,
            [slot.into(), mode as u32, keep_awake as u32, 0],
            &[],
            [0; EXTRA_LEN],
            REFRESH_TIMEOUT,
        )?;
        if mode == SlotLoadMode::LoadOnly {
            exact(&data, 0)?;
            return Ok(None);
        }
        self.record_refresh(&data, keep_awake, mode != SlotLoadMode::Full)
            .map(Some)
    }

    fn record_refresh(
        &mut self,
        data: &[u8],
        keep_awake: bool,
        partial: bool,
    ) -> Result<RefreshResult> {
        let result = RefreshResult::parse(data)?;
        self.info.panel_awake = keep_awake;
        self.info.partial_active = keep_awake && partial;
        self.info.partial_count = result.partial_count;
        self.info.temp_raw = result.temp_raw;
        Ok(result)
    }

    pub fn erase_slot(&mut self, slot: u8) -> Result<()> {
        validate_slot(slot)?;
        self.empty_command(Op::SlotErase, [slot.into(), 0, 0, 0], FLASH_TIMEOUT)
    }

    pub fn get_config(&mut self) -> Result<Config> {
        let data = self.command(Op::ConfigGet, [0; 4], &[], [0; EXTRA_LEN], NORMAL_TIMEOUT)?;
        let config = Config::parse(&data)?;
        self.record_config(config.boot_mode, config.boot_slot, config.auto_clean_limit);
        Ok(config)
    }

    pub fn set_config(&mut self, mode: u8, slot: u8, refresh: u8, limit: u8) -> Result<()> {
        validate_slot(slot)?;
        if mode > 1 || refresh > 1 {
            return Err(invalid("boot and boot refresh modes must be 0 or 1"));
        }
        self.empty_command(
            Op::ConfigSet,
            [mode.into(), slot.into(), refresh.into(), limit.into()],
            FLASH_TIMEOUT,
        )?;
        self.record_config(mode, slot, limit);
        Ok(())
    }

    fn record_config(&mut self, mode: u8, slot: u8, limit: u8) {
        self.info.boot_mode = mode;
        self.info.boot_slot = slot;
        self.info.auto_clean_limit = limit;
    }

    pub fn reboot(&mut self) -> Result<()> {
        self.empty_command(Op::Reboot, [0; 4], NORMAL_TIMEOUT)
    }

    fn empty_command(&mut self, op: Op, args: [u32; 4], timeout: Duration) -> Result<()> {
        exact(&self.command(op, args, &[], [0; EXTRA_LEN], timeout)?, 0)
    }

    fn command(
        &mut self,
        op: Op,
        args: [u32; 4],
        covered: &[u8],
        extra: [u8; EXTRA_LEN],
        timeout: Duration,
    ) -> Result<Vec<u8>> {
        self.seq = next_seq(self.seq);
        self.doorbell = self.doorbell.wrapping_add(1);
        commit(
            &mut self.transport,
            self.seq,
            self.doorbell,
            op,
            args,
            covered,
            extra,
        )?;
        let packet = wait_for(
            &mut self.transport,
            &mut self.decoder,
            Some(self.token),
            self.seq,
            op,
            timeout,
            &mut self.progress,
        )?;
        packet.check(op)?;
        Ok(packet.payload)
    }
}

fn validate_slot(slot: u8) -> Result<()> {
    if slot >= 16 {
        return Err(invalid("slot must be 0..15"));
    }
    Ok(())
}

pub(crate) fn validate_ram_firmware(firmware: &[u8]) -> Result<()> {
    validate_boot_image(firmware, "RAM-safe", RAM_IMAGE_LIMIT)
}

pub(crate) fn validate_boot_image(firmware: &[u8], kind: &'static str, limit: usize) -> Result<()> {
    if firmware.is_empty() {
        return Err(Error::FirmwareUnavailable(kind));
    }
    if !(32..=limit).contains(&firmware.len()) || firmware.get(8..12) != Some(b"KNLT") {
        return Err(invalid(format!(
            "{kind} image needs KNLT at offset 8 and must be 32..={limit} bytes"
        )));
    }
    let blocks = (firmware.len().div_ceil(256) * 16) as u32;
    if word32(firmware, 12) != 0x0088_0000 + blocks
        || word32(firmware, 24) as usize != firmware.len()
    {
        return Err(invalid(format!(
            "{kind} image boot header does not cover the entire binary"
        )));
    }
    Ok(())
}

fn random_seq() -> u32 {
    rand::random_range(1..=u32::MAX)
}
fn next_seq(seq: u32) -> u32 {
    seq.wrapping_add(1).max(1)
}

fn commit(
    transport: &mut SwsTransport,
    seq: u32,
    doorbell: u8,
    op: Op,
    args: [u32; 4],
    data: &[u8],
    extra: [u8; EXTRA_LEN],
) -> Result<()> {
    transport.write(
        MAILBOX_SWS + 0x08,
        &wire::mailbox_body(seq, op, args, data, extra),
    )?;
    transport.write(MAILBOX_DOORBELL_SWS, &[doorbell])
}

fn wait_for(
    transport: &mut SwsTransport,
    decoder: &mut PacketDecoder,
    token: Option<u32>,
    seq: u32,
    op: Op,
    timeout: Duration,
    progress: &mut Option<Box<dyn FnMut(ProgressEvent)>>,
) -> Result<Packet> {
    let until = Instant::now() + timeout;
    let mut data = [0; 1024];
    loop {
        while let Some(packet) = decoder.next_packet() {
            if packet.op == Op::Boot as u16 && token.is_some() {
                return Err(protocol("device rebooted during the command"));
            }
            if packet.seq != seq || token.is_some_and(|token| token != packet.token) {
                continue;
            }
            if packet.op == op as u16 {
                return Ok(packet);
            }
            if let Some(callback) = progress
                && let Ok(event) = ProgressEvent::parse(&packet)
            {
                callback(event);
            }
        }
        if Instant::now() >= until {
            return Err(Error::Timeout("NEB1 reply"));
        }
        let count = transport.read(&mut data)?;
        decoder.push(&data[..count]);
    }
}
