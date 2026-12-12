use std::path::Path;

use crate::{Result, error::invalid};

pub const LUT_LEN: usize = 227;
pub const DEFAULT_BORDER: u8 = 0x80;
pub const LUT_MAGIC: u32 = 0x54554c4e;
const FR: usize = 224;
const TABLE_LEN: usize = 56;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
pub enum Polarity {
    Ground,
    Positive,
    Negative,
    Floating,
}

impl Polarity {
    const fn bits(self) -> u8 {
        match self {
            Self::Ground => 0x00,
            Self::Positive => 0x40,
            Self::Negative => 0x80,
            Self::Floating => 0xc0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameRate(u8);
impl FrameRate {
    pub const HZ_50: Self = Self(2);
    const HZ: [f32; 16] = [
        0.0, 25.0, 50.0, 75.0, 100.0, 125.0, 150.0, 175.0, 200.0, 37.5, 62.5, 87.5, 112.5, 137.5,
        162.5, 187.5,
    ];

    pub fn from_code(code: u8) -> Result<Self> {
        if !(1..=15).contains(&code) {
            return Err(invalid(
                "SSD1685 FR must be a register code from 1 through 15",
            ));
        }
        Ok(Self(code))
    }

    pub fn from_hz(hz: f32) -> Result<Self> {
        Self::HZ
            .iter()
            .position(|&rate| rate == hz)
            .and_then(|index| Self::from_code(index as u8).ok())
            .ok_or_else(|| {
                invalid("unsupported SSD1685 frame rate; use 25, 37.5, 50, 62.5, ... 200 Hz")
            })
    }

    pub const fn code(self) -> u8 {
        self.0
    }
    pub fn hz(self) -> f32 {
        Self::HZ[usize::from(self.0)]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LutBuilder {
    pub frames: u8,
    pub white: Polarity,
    pub black: Polarity,
    pub rate: FrameRate,
    pub border: u8,
}

impl Default for LutBuilder {
    fn default() -> Self {
        Self {
            frames: 32,
            white: Polarity::Positive,
            black: Polarity::Negative,
            rate: FrameRate::HZ_50,
            border: DEFAULT_BORDER,
        }
    }
}

impl LutBuilder {
    pub fn build(self) -> Result<Lut227> {
        if !(1..=63).contains(&self.frames) {
            return Err(invalid("pulse length must be 1..63 frames"));
        }
        let mut bytes = [0; LUT_LEN];
        for (table, polarity) in [Polarity::Ground, self.white, self.black, Polarity::Ground]
            .into_iter()
            .enumerate()
        {
            let base = table * TABLE_LEN;
            bytes[base] = 1; // Group 0 repeat count.
            bytes[base + 1] = self.frames | polarity.bits(); // Phase A.
            bytes[base + 5] = 1; // A/B state repeat count.
        }
        bytes[FR] = self.rate.code();
        Lut227::from_bytes(&bytes, self.border)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lut227 {
    bytes: [u8; LUT_LEN],
    pub border: u8,
}

impl Lut227 {
    pub fn from_bytes(bytes: &[u8], border: u8) -> Result<Self> {
        let bytes: [u8; LUT_LEN] = bytes
            .try_into()
            .map_err(|_| invalid("LUT must contain exactly 227 bytes"))?;
        FrameRate::from_code(bytes[FR])?;
        Ok(Self { bytes, border })
    }

    /// Accept a binary LUT or hex with optional whitespace, commas, 0x prefixes, and # comments.
    pub fn load(path: impl AsRef<Path>, border: u8) -> Result<Self> {
        let data = std::fs::read(path)?;
        if data.len() == LUT_LEN {
            return Self::from_bytes(&data, border);
        }
        let text = std::str::from_utf8(&data)
            .map_err(|_| invalid("expected a 227-byte binary LUT or UTF-8 hex"))?;
        let mut bytes = Vec::new();
        for line in text.trim_start_matches('\u{feff}').lines() {
            let content = line.split_once('#').map_or(line, |(head, _)| head);
            for value in content
                .split(|ch: char| ch.is_ascii_whitespace() || ch == ',')
                .filter(|value| !value.is_empty())
            {
                let value = value
                    .strip_prefix("0x")
                    .or_else(|| value.strip_prefix("0X"))
                    .unwrap_or(value);
                bytes.extend(
                    hex::decode(value)
                        .map_err(|_| invalid("LUT contains malformed hexadecimal data"))?,
                );
            }
        }
        Self::from_bytes(&bytes, border)
    }

    pub fn as_bytes(&self) -> &[u8; LUT_LEN] {
        &self.bytes
    }

    pub fn rate(&self) -> FrameRate {
        FrameRate(self.bytes[FR])
    }

    pub fn ram_block(&self) -> [u8; 256] {
        let mut ram = [0; 256];
        ram[..LUT_LEN].copy_from_slice(&self.bytes);
        ram[227] = self.border;
        ram[228..232].copy_from_slice(&LUT_MAGIC.to_le_bytes());
        let crc = crc32fast::hash(&ram[..228]);
        ram[232..236].copy_from_slice(&crc.to_le_bytes());
        ram
    }
}
