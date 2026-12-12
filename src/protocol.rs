use crate::{Error, Result, error::protocol};

pub const FB_CURR_SWS: u32 = 0x44000;
pub const LUT_RAM_SWS: u32 = 0x4a780;
pub const MAILBOX_SWS: u32 = 0x4a880;
pub const MAILBOX_DOORBELL_SWS: u32 = MAILBOX_SWS + 0x44;
pub const EXTRA_LEN: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Op {
    Ping = 1,
    FullRefresh = 2,
    RegionRefresh = 3,
    PartialBwRefresh = 4,
    FastBwFull = 5,
    CleanRefresh = 6,
    ClearScreen = 7,
    SetLut = 8,
    PanelSleep = 9,
    PanelWake = 10,
    InspectPanel = 11,
    SetLed = 12,
    FlashRead = 0x10,
    SlotList = 0x11,
    SlotSave = 0x12,
    SlotLoad = 0x13,
    SlotErase = 0x14,
    ConfigGet = 0x15,
    ConfigSet = 0x16,
    Reboot = 0x1f,
    Boot = 0x8000,
    Progress = 0x8001,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Status {
    #[error("OK")]
    Ok,
    #[error("CRC mismatch")]
    Crc,
    #[error("unknown operation")]
    BadOp,
    #[error("bad argument")]
    BadArg,
    #[error("hardware timeout")]
    Timeout,
    #[error("incompatible panel state")]
    PanelState,
    #[error("flash error")]
    Flash,
    #[error("slot is empty")]
    SlotEmpty,
    #[error("unavailable in RAM-safe mode")]
    RamSafeMode,
    #[error("unknown status {0}")]
    Unknown(u16),
}
impl From<u16> for Status {
    fn from(value: u16) -> Self {
        match value {
            0 => Self::Ok,
            1 => Self::Crc,
            2 => Self::BadOp,
            3 => Self::BadArg,
            4 => Self::Timeout,
            5 => Self::PanelState,
            6 => Self::Flash,
            7 => Self::SlotEmpty,
            8 => Self::RamSafeMode,
            _ => Self::Unknown(value),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub token: u32,
    pub seq: u32,
    pub op: u16,
    pub status: Status,
    pub reserved: u16,
    pub payload: Vec<u8>,
}

impl Packet {
    pub fn check(&self, op: Op) -> Result<()> {
        if self.op != op as u16 {
            return Err(protocol(format!(
                "expected {op:?}, received opcode 0x{:04x}",
                self.op
            )));
        }
        if self.status != Status::Ok {
            return Err(Error::Device {
                op,
                status: self.status,
            });
        }
        Ok(())
    }
}

/// Streaming decoder. Invalid CRC candidates are discarded and scanning resumes at
/// the next possible magic. The largest defined firmware payload is SLOT_LIST.
#[derive(Default)]
pub struct PacketDecoder {
    buffer: Vec<u8>,
    pub crc_errors: usize,
}
impl PacketDecoder {
    pub fn push(&mut self, data: &[u8]) {
        self.buffer.extend_from_slice(data);
    }

    pub fn next_packet(&mut self) -> Option<Packet> {
        const MAGIC: &[u8] = b"NEB1";
        loop {
            let Some(start) = self.buffer.windows(4).position(|bytes| bytes == MAGIC) else {
                let suffix = (1..=3)
                    .rev()
                    .find(|&len| self.buffer.ends_with(&MAGIC[..len]))
                    .unwrap_or(0);
                self.buffer.drain(..self.buffer.len() - suffix);
                return None;
            };
            self.buffer.drain(..start);
            if self.buffer.len() < 20 {
                return None;
            }
            let op = word16(&self.buffer, 12);
            let status = Status::from(word16(&self.buffer, 14));
            let len = word16(&self.buffer, 16);
            let max_len = if status == Status::Ok {
                max_payload_len(op)
            } else {
                0
            };
            if len > max_len {
                self.buffer.drain(..1);
                continue;
            }
            let end = 20 + usize::from(len);
            if self.buffer.len() < end + 4 {
                return None;
            }
            if crc32fast::hash(&self.buffer[4..end]) != word32(&self.buffer, end) {
                self.crc_errors += 1;
                self.buffer.drain(..1);
                continue;
            }
            let packet = Packet {
                token: word32(&self.buffer, 4),
                seq: word32(&self.buffer, 8),
                op,
                status,
                reserved: word16(&self.buffer, 18),
                payload: self.buffer[20..end].to_vec(),
            };
            self.buffer.drain(..end + 4);
            return Some(packet);
        }
    }
}

fn max_payload_len(op: u16) -> u16 {
    match op {
        0x01 | 0x8000 => 28,     // PING and BOOT
        0x02..=0x07 | 0x13 => 8, // Refresh, clear and slot load
        0x0a | 0x8001 => 2,      // Wake and progress
        0x0b => 75,              // Panel inspection
        0x0c => 1,               // LED state
        0x10 => 256,             // Flash read
        0x11 => 16 * 40,         // Slot list
        0x15 => 16,              // Configuration
        _ => 0,
    }
}

/// The request body from sequence through extra. Write it before ringing the doorbell.
pub(crate) fn mailbox_body(
    seq: u32,
    op: Op,
    args: [u32; 4],
    data: &[u8],
    extra: [u8; EXTRA_LEN],
) -> [u8; 60] {
    let mut body = [0; 60];
    for (field, value) in body[..24]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip([seq, op as u32].into_iter().chain(args))
    {
        field.copy_from_slice(&value.to_le_bytes());
    }
    let mut crc = crc32fast::Hasher::new();
    crc.update(&body[..24]);
    crc.update(&extra);
    match op {
        Op::FullRefresh
        | Op::RegionRefresh
        | Op::PartialBwRefresh
        | Op::FastBwFull
        | Op::CleanRefresh
        | Op::SlotSave => crc.update(data),
        Op::SetLut if args[1] == 0 => crc.update(data),
        _ => {}
    }
    body[24..28].copy_from_slice(&crc.finalize().to_le_bytes());
    body[28..].copy_from_slice(&extra);
    body
}

pub(crate) fn exact(payload: &[u8], len: usize) -> Result<()> {
    if payload.len() == len {
        Ok(())
    } else {
        Err(protocol(format!(
            "expected {len} payload bytes, received {}",
            payload.len()
        )))
    }
}

pub(crate) fn word16(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(data[at..at + 2].try_into().unwrap())
}
pub(crate) fn word32(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfoPayload {
    pub fw_major: u8,
    pub fw_minor: u8,
    pub fw_patch: u8,
    pub build_flags: u8,
    pub chip_id: [u8; 4],
    pub jedec: [u8; 3],
    pub flash_status: u8,
    pub panel_awake: bool,
    pub partial_active: bool,
    pub partial_count: u16,
    pub temp_raw: u16,
    pub led_state: u8,
    pub custom_lut_loaded: bool,
    pub boot_mode: u8,
    pub boot_slot: u8,
    pub auto_clean_limit: u8,
    pub uptime_ms: u32,
}
impl InfoPayload {
    pub fn parse(data: &[u8]) -> Result<Self> {
        exact(data, 28)?;
        Ok(Self {
            fw_major: data[0],
            fw_minor: data[1],
            fw_patch: data[2],
            build_flags: data[3],
            chip_id: data[4..8].try_into().unwrap(),
            jedec: data[8..11].try_into().unwrap(),
            flash_status: data[11],
            panel_awake: data[12] != 0,
            partial_active: data[13] != 0,
            partial_count: word16(data, 14),
            temp_raw: word16(data, 16),
            led_state: data[18],
            custom_lut_loaded: data[19] != 0,
            boot_mode: data[20],
            boot_slot: data[21],
            auto_clean_limit: data[22],
            uptime_ms: word32(data, 24),
        })
    }
    pub fn ram_safe(&self) -> bool {
        self.build_flags & 1 != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshResult {
    pub refresh_ms: u32,
    pub partial_count: u16,
    pub temp_raw: u16,
}
impl RefreshResult {
    pub fn parse(data: &[u8]) -> Result<Self> {
        exact(data, 8)?;
        Ok(Self {
            refresh_ms: word32(data, 0),
            partial_count: word16(data, 4),
            temp_raw: word16(data, 6),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgressEvent {
    pub stage: u8,
    pub mode: u8,
}
impl ProgressEvent {
    pub fn parse(packet: &Packet) -> Result<Self> {
        packet.check(Op::Progress)?;
        exact(&packet.payload, 2)?;
        Ok(Self {
            stage: packet.payload[0],
            mode: packet.payload[1],
        })
    }
}

/// SSD1685 signed 12-bit temperature in sixteenths of a degree, left-aligned.
pub fn temperature_c(raw: u16) -> f32 {
    (raw as i16 >> 4) as f32 / 16.0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mailbox_crc_coverage() {
        let frame = [0x55; 17_664];
        let extra = [0x66; 32];
        for (op, data_len) in [
            (Op::Ping, 0),
            (Op::FullRefresh, frame.len()),
            (Op::RegionRefresh, frame.len()),
            (Op::PartialBwRefresh, frame.len()),
            (Op::FastBwFull, frame.len()),
            (Op::CleanRefresh, frame.len()),
            (Op::ClearScreen, 0),
            (Op::SetLut, 228),
            (Op::PanelSleep, 0),
            (Op::PanelWake, 0),
            (Op::InspectPanel, 0),
            (Op::SetLed, 0),
            (Op::FlashRead, 0),
            (Op::SlotList, 0),
            (Op::SlotSave, frame.len()),
            (Op::SlotLoad, 0),
            (Op::SlotErase, 0),
            (Op::ConfigGet, 0),
            (Op::ConfigSet, 0),
            (Op::Reboot, 0),
            (Op::Boot, 0),
            (Op::Progress, 0),
        ] {
            for args in [[1, 0, 3, 4], [1, 1, 3, 4]] {
                let len = if op == Op::SetLut && args[1] == 1 {
                    0
                } else {
                    data_len
                };
                let source = &frame[..if op == Op::SetLut { 228 } else { frame.len() }];
                let body = mailbox_body(7, op, args, source, extra);
                let mut check = body[..24].to_vec();
                check.extend_from_slice(&extra);
                check.extend_from_slice(&source[..len]);
                let crc = word32(&body, 24);
                assert_eq!(crc, crc32fast::hash(&check), "{op:?}");
                assert_ne!(crc, word32(&mailbox_body(8, op, args, source, extra), 24));
                assert_ne!(crc, word32(&mailbox_body(7, op, args, source, [0; 32]), 24));
                assert_eq!(&body[28..], &extra);
                assert_eq!(word32(&body, 0), 7);
                assert_eq!(word32(&body, 4), op as u32);
                assert_eq!(word32(&body, 8), args[0]);
            }
        }
    }
}
