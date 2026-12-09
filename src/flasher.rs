use std::{
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
    thread::sleep,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::device::{NebularDevice, validate_ram_firmware};
use crate::error::invalid;
use crate::{Error, Result, SwsTransport};

pub const FLASH_SIZE: usize = 0x80000;
pub const FACTORY_START: usize = 0x78000;
pub const SECTOR_SIZE: usize = 4096;
pub const PAGE_SIZE: usize = 256;
const FIRMWARE_END: usize = 0xf000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupManifest {
    pub size: usize,
    pub sha256: String,
    pub jedec: [u8; 3],
    pub chip_id: [u8; 4],
    pub flash_status: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verification {
    pub written: usize,
    pub verified: usize,
    pub sha256: String,
}

pub struct Flasher<'a> {
    port: Option<&'a str>,
    ram_firmware: &'a [u8],
}

impl<'a> Flasher<'a> {
    pub fn new(port: Option<&'a str>, ram_firmware: &'a [u8]) -> Self {
        Self { port, ram_firmware }
    }

    pub fn backup(&self, destination: &Path) -> Result<(PathBuf, BackupManifest)> {
        let manifest_path = destination.with_extension("json");
        if destination == manifest_path
            || destination.try_exists()?
            || manifest_path.try_exists()?
        {
            return Err(invalid(
                "backup requires unused, distinct binary and .json paths",
            ));
        }
        let mut device = match NebularDevice::connect(self.port) {
            Ok(device) => device,
            Err(Error::Timeout(_)) => NebularDevice::ram_boot(self.port, self.ram_firmware)?,
            Err(error) => return Err(error),
        };
        let info = device.info().clone();
        let bytes = read_flash(&mut device, 0, FLASH_SIZE)?;
        let manifest = BackupManifest {
            size: bytes.len(),
            sha256: sha256(&bytes),
            jedec: info.jedec,
            chip_id: info.chip_id,
            flash_status: info.flash_status,
        };
        let mut encoded = serde_json::to_vec_pretty(&manifest)?;
        encoded.push(b'\n');
        write_new(destination, &bytes)?;
        write_new(&manifest_path, &encoded)?;
        Ok((manifest_path, manifest))
    }

    pub fn flash(&self, image: &[u8], confirmed: bool) -> Result<Verification> {
        if !confirmed {
            return Err(invalid("permanent flash requires --confirm-flash"));
        }
        validate_flash_image(image)?;
        let mut sws = if self.ram_firmware.is_empty() {
            let mut sws = SwsTransport::open(self.port)?;
            sws.activate()?;
            sws.check_register_uart()?;
            sws
        } else {
            let device = NebularDevice::ram_boot(self.port, self.ram_firmware)?;
            let mut sws = device.into_transport();
            sws.activate()?;
            sws
        };
        program(&mut sws, image, FlashWritePolicy::Firmware)?;
        let mut device = if self.ram_firmware.is_empty() {
            sws.reset()?;
            sleep(Duration::from_millis(300));
            NebularDevice::connect_transport(sws)?
        } else {
            NebularDevice::ram_boot_transport(sws, self.ram_firmware)?
        };
        let readback = read_flash(&mut device, 0, image.len())?;
        let digest = verify_sha(image, &readback)?;
        if !self.ram_firmware.is_empty() {
            device.into_transport().reset()?;
        }
        Ok(Verification {
            written: image.len(),
            verified: readback.len(),
            sha256: digest,
        })
    }

    pub fn restore(
        &self,
        backup: &[u8],
        expected_sha256: Option<&str>,
        include_factory: bool,
        confirmed: bool,
    ) -> Result<Verification> {
        if !confirmed {
            return Err(invalid("restoring flash requires --confirm-restore"));
        }
        if backup.len() != FLASH_SIZE {
            return Err(invalid("restore requires exactly 512 KiB"));
        }
        if let Some(expected) = expected_sha256 {
            validate_sha256(expected)?;
            check_sha(expected, &sha256(backup))?;
        }
        validate_ram_firmware(self.ram_firmware)?;
        let mut device = NebularDevice::ram_boot(self.port, self.ram_firmware)?;
        let write_end = if include_factory {
            FLASH_SIZE
        } else {
            FACTORY_START
        };
        let mut expected = backup[..write_end].to_vec();
        if !include_factory {
            expected.extend(read_flash(
                &mut device,
                FACTORY_START,
                FLASH_SIZE - FACTORY_START,
            )?);
        }
        let mut sws = device.into_transport();
        sws.activate()?;
        program(
            &mut sws,
            &backup[..write_end],
            FlashWritePolicy::Restore { include_factory },
        )?;
        let mut device = NebularDevice::ram_boot_transport(sws, self.ram_firmware)?;
        let readback = read_flash(&mut device, 0, FLASH_SIZE)?;
        let digest = verify_sha(&expected, &readback)?;
        device.into_transport().reset()?;
        Ok(Verification {
            written: write_end,
            verified: readback.len(),
            sha256: digest,
        })
    }
}

pub fn validate_flash_image(image: &[u8]) -> Result<()> {
    if image.is_empty() {
        return Err(Error::FirmwareUnavailable("flash"));
    }
    if !(32..FIRMWARE_END).contains(&image.len()) || image.get(8..12) != Some(b"KNLT") {
        return Err(invalid(
            "flash image needs KNLT at offset 8 and must be 32..61439 bytes",
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
enum FlashWritePolicy {
    Firmware,
    Restore { include_factory: bool },
}
impl FlashWritePolicy {
    fn limit(self) -> usize {
        match self {
            Self::Firmware => FIRMWARE_END,
            Self::Restore {
                include_factory: false,
            } => FACTORY_START,
            Self::Restore {
                include_factory: true,
            } => FLASH_SIZE,
        }
    }

    fn guard(self, address: usize, len: usize) -> Result<()> {
        if len == 0
            || address
                .checked_add(len)
                .is_none_or(|end| end > self.limit())
        {
            return Err(invalid(format!(
                "flash write at 0x{address:x} for {len} bytes exceeds limit 0x{:x}",
                self.limit()
            )));
        }
        Ok(())
    }
}

fn program(sws: &mut SwsTransport, data: &[u8], policy: FlashWritePolicy) -> Result<()> {
    policy.guard(0, data.len().next_multiple_of(SECTOR_SIZE))?;
    byte_command(sws, 0xab)?;
    sleep(Duration::from_millis(10));
    unlock(sws, 1)?;
    unlock(sws, 2)?;
    for (sector, bytes) in data.chunks(SECTOR_SIZE).enumerate() {
        let address = sector * SECTOR_SIZE;
        erase_sector(sws, policy, address)?;
        for (page, bytes) in bytes.chunks(PAGE_SIZE).enumerate() {
            if bytes.iter().any(|&byte| byte != 0xff) {
                program_page(sws, policy, address + page * PAGE_SIZE, bytes)?;
            }
        }
    }
    Ok(())
}

fn byte_command(sws: &mut SwsTransport, command: u8) -> Result<()> {
    sws.write(0x0d, &[0])?;
    sws.write(0x0c, &[command, 1])
}

fn unlock(sws: &mut SwsTransport, status_bytes: usize) -> Result<()> {
    byte_command(sws, 0x06)?;
    sws.write(0x0d, &[0])?;
    sws.write(0x0c, &[0x01])?;
    for _ in 1..status_bytes {
        sws.write(0x0c, &[0])?;
    }
    sws.write(0x0c, &[0, 1])?;
    sleep(Duration::from_millis(100));
    Ok(())
}

fn erase_sector(sws: &mut SwsTransport, policy: FlashWritePolicy, address: usize) -> Result<()> {
    policy.guard(address, SECTOR_SIZE)?;
    if !address.is_multiple_of(SECTOR_SIZE) {
        return Err(invalid("unaligned sector erase"));
    }
    let [_, high, mid, low] = (address as u32).to_be_bytes();
    byte_command(sws, 0x06)?;
    sws.write(0x0d, &[0])?;
    for byte in [0x20, high, mid] {
        sws.write(0x0c, &[byte])?;
    }
    sws.write(0x0c, &[low, 1])?;
    sleep(Duration::from_millis(300));
    Ok(())
}

fn program_page(
    sws: &mut SwsTransport,
    policy: FlashWritePolicy,
    address: usize,
    bytes: &[u8],
) -> Result<()> {
    policy.guard(address, bytes.len())?;
    if !address.is_multiple_of(PAGE_SIZE) || bytes.len() > PAGE_SIZE {
        return Err(invalid("page program must fit in one aligned page"));
    }
    let [_, high, mid, low] = (address as u32).to_be_bytes();
    let mut command = Vec::with_capacity(4 + bytes.len());
    command.extend([0x02, high, mid, low]);
    command.extend_from_slice(bytes);
    byte_command(sws, 0x06)?;
    sws.write(0x0d, &[0])?;
    let write = sws
        .write(0x00b3, &[0x80])
        .and_then(|()| sws.transaction(0x0c, &command));
    let fifo_off = sws.write(0x00b3, &[0]);
    let end = sws.write(0x0d, &[1]);
    write.and(fifo_off).and(end)?;
    sleep(Duration::from_millis(10));
    Ok(())
}

fn read_flash(device: &mut NebularDevice, start: usize, len: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(len);
    for offset in (0..len).step_by(PAGE_SIZE) {
        let block_len = (len - offset).min(PAGE_SIZE);
        bytes.extend(device.flash_read((start + offset) as u32, block_len as u16)?);
    }
    Ok(bytes)
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn validate_sha256(value: &str) -> Result<()> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(invalid(
            "expected SHA-256 must contain 64 hexadecimal digits",
        ));
    }
    Ok(())
}

fn check_sha(expected: &str, actual: &str) -> Result<()> {
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(Error::Verification {
            expected: expected.to_owned(),
            actual: actual.to_owned(),
        });
    }
    Ok(())
}

fn verify_sha(expected: &[u8], actual: &[u8]) -> Result<String> {
    let actual = sha256(actual);
    check_sha(&sha256(expected), &actual)?;
    Ok(actual)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flash_guard_rejects_factory_and_out_of_bounds() {
        let firmware = FlashWritePolicy::Firmware;
        assert!(
            firmware
                .guard(FIRMWARE_END - SECTOR_SIZE, SECTOR_SIZE)
                .is_ok()
        );
        assert!(firmware.guard(FIRMWARE_END, 1).is_err());
        assert!(firmware.guard(FACTORY_START, PAGE_SIZE).is_err());
        let normal = FlashWritePolicy::Restore {
            include_factory: false,
        };
        assert!(
            normal
                .guard(FACTORY_START - SECTOR_SIZE, SECTOR_SIZE)
                .is_ok()
        );
        assert!(
            normal
                .guard(FACTORY_START - PAGE_SIZE, PAGE_SIZE + 1)
                .is_err()
        );
        assert!(normal.guard(FACTORY_START, SECTOR_SIZE).is_err());
        assert!(normal.guard(usize::MAX, 2).is_err());
        let factory = FlashWritePolicy::Restore {
            include_factory: true,
        };
        assert!(
            factory
                .guard(FACTORY_START, FLASH_SIZE - FACTORY_START)
                .is_ok()
        );
        assert!(
            factory
                .guard(FLASH_SIZE - PAGE_SIZE, PAGE_SIZE + 1)
                .is_err()
        );
    }

    #[test]
    fn flash_image_constraints_and_confirmation() {
        let mut image = vec![0; FIRMWARE_END - 1];
        assert!(validate_flash_image(&image).is_err());
        image[8..12].copy_from_slice(b"KNLT");
        assert!(validate_flash_image(&image).is_ok());
        image.push(0);
        assert!(validate_flash_image(&image).is_err());
        let flasher = Flasher::new(Some("never-opened"), &[]);
        assert!(matches!(
            flasher.flash(&image, false),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            flasher.restore(&[], None, false, false),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn restore_checks_digest_before_touching_serial() {
        let data = vec![0xff; FLASH_SIZE];
        let wrong = "00".repeat(32);
        assert!(matches!(
            Flasher::new(Some("never-opened"), &[]).restore(&data, Some(&wrong), false, true),
            Err(Error::Verification { .. })
        ));
    }
}
