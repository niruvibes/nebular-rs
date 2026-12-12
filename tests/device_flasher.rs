use std::{
    collections::VecDeque,
    fs,
    io::{self, Read, Write},
    sync::{Arc, Mutex},
    thread::sleep,
    time::Duration,
};

use nebular_rs::{
    Canvas, Color, Config, DitherMode, Error, Flasher, Framebuffer, LutBuilder, NebularDevice,
    Rect, RefreshMode, Slot, SlotLoadMode, SwsTransport,
    flasher::{BackupManifest, FACTORY_START, FLASH_SIZE, PAGE_SIZE, SECTOR_SIZE},
    image::FRAME_LEN,
    protocol::{
        EXTRA_LEN, FB_CURR_SWS, LUT_RAM_SWS, MAILBOX_DOORBELL_SWS, MAILBOX_SWS, Op, ProgressEvent,
        Status,
    },
    sws::BAUD,
};
use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPort, StopBits};
use sha2::{Digest, Sha256};

mod support;

const SRAM_BASE: u32 = 0x40000;
const TOKEN: u32 = 0x1234_abcd;
const TEMP: u16 = 0x1a80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cpu {
    Stock,
    Resident,
    Halted,
    Ram,
}

#[derive(Debug, PartialEq, Eq)]
struct Request {
    doorbell: u8,
    seq: u32,
    op: u32,
    args: [u32; 4],
    extra: [u8; EXTRA_LEN],
}

struct MockLabel {
    cpu: Cpu,
    sram: Vec<u8>,
    flash: Vec<u8>,
    uart: VecDeque<u8>,
    jedec: [u8; 3],
    token: u32,
    doorbell: Option<u8>,
    pending_body: bool,
    lose_first_ping: bool,
    stale_boot_replies: bool,
    omit_matching_boot: bool,
    ram_safe: bool,
    reboot_during_refresh: bool,
    corrupt_extra: bool,
    corrupt_readback: bool,
    resets: usize,
    ram_boots: usize,
    partial_count: u16,
    requests: Vec<Request>,
    spi: Vec<u8>,
    write_enabled: bool,
    fifo_enabled: bool,
    erased: Vec<usize>,
    programmed: Vec<usize>,
}

impl MockLabel {
    fn new(cpu: Cpu) -> Self {
        Self {
            cpu,
            sram: vec![0; 0x10000],
            flash: vec![0xff; FLASH_SIZE],
            uart: VecDeque::new(),
            jedec: [0xeb, 0x60, 0x13],
            token: TOKEN,
            doorbell: None,
            pending_body: false,
            lose_first_ping: false,
            stale_boot_replies: false,
            omit_matching_boot: false,
            ram_safe: true,
            reboot_during_refresh: false,
            corrupt_extra: false,
            corrupt_readback: false,
            resets: 0,
            ram_boots: 0,
            partial_count: 0,
            requests: Vec::new(),
            spi: Vec::new(),
            write_enabled: false,
            fifo_enabled: false,
            erased: Vec::new(),
            programmed: Vec::new(),
        }
    }

    fn sram(&self, addr: u32, len: usize) -> &[u8] {
        let offset = (addr - SRAM_BASE) as usize;
        &self.sram[offset..offset + len]
    }

    fn write_sws(&mut self, addr: u32, data: &[u8]) {
        if addr >= SRAM_BASE {
            let offset = (addr - SRAM_BASE) as usize;
            self.sram[offset..offset + data.len()].copy_from_slice(data);
            if addr == MAILBOX_SWS + 8 {
                if self.cpu == Cpu::Halted {
                    assert_eq!(data.len(), 4, "boot initializes only the sequence");
                } else {
                    assert!(
                        matches!(self.cpu, Cpu::Ram | Cpu::Resident),
                        "probed stock SRAM"
                    );
                    assert_eq!(data.len(), 60, "write the entire body before committing");
                    assert!(!self.pending_body);
                    self.pending_body = true;
                }
            } else if addr == MAILBOX_DOORBELL_SWS {
                assert_eq!(data.len(), 1, "doorbell writes must be atomic");
                if self.cpu == Cpu::Halted {
                    assert_eq!(data, &[0]);
                    self.doorbell = Some(0);
                } else {
                    self.commit(data[0]);
                }
            }
            return;
        }

        match (addr, data) {
            (0x602, [0x05]) => self.cpu = Cpu::Halted,
            (0x602, [0x88]) => self.boot(),
            (0x90..=0x93, [byte]) => {
                assert_eq!(self.cpu, Cpu::Halted);
                self.uart.push_back(*byte);
            }
            (0x0d, [0]) => assert!(self.spi.is_empty()),
            (0x0d, [1]) => self.finish_spi(),
            (0xb3, [mode]) => self.fifo_enabled = *mode == 0x80,
            (0x0c, data) => {
                assert_eq!(self.cpu, Cpu::Halted);
                if self.fifo_enabled {
                    assert_eq!(data[0], 0x02);
                    self.spi.extend_from_slice(data);
                } else {
                    self.spi.push(data[0]);
                    if data.len() == 2 {
                        assert_eq!(data[1], 1);
                        self.finish_spi();
                    } else {
                        assert_eq!(data.len(), 1);
                    }
                }
            }
            _ => {}
        }
    }

    fn finish_spi(&mut self) {
        let command = std::mem::take(&mut self.spi);
        let op = command[0];
        match op {
            0xab => {}
            0x06 => self.write_enabled = true,
            0x01 | 0x02 | 0x20 => {
                assert!(self.write_enabled);
                self.write_enabled = false;
                if op == 0x01 {
                    assert!(matches!(command.as_slice(), [1, 0] | [1, 0, 0]));
                    return;
                }
                let [high, mid, low] = command[1..4].try_into().unwrap();
                let addr = u32::from_be_bytes([0, high, mid, low]) as usize;
                if op == 0x20 {
                    assert_eq!(addr % SECTOR_SIZE, 0);
                    self.flash[addr..addr + SECTOR_SIZE].fill(0xff);
                    self.erased.push(addr);
                } else {
                    let bytes = &command[4..];
                    assert_eq!(addr % PAGE_SIZE, 0);
                    assert!((1..=PAGE_SIZE).contains(&bytes.len()));
                    for (dst, byte) in self.flash[addr..addr + bytes.len()].iter_mut().zip(bytes) {
                        *dst &= *byte;
                    }
                    self.programmed.push(addr);
                }
            }
            _ => panic!("unexpected SPI opcode {op:#x}"),
        }
    }

    fn boot(&mut self) {
        assert_eq!(self.cpu, Cpu::Halted);
        assert_eq!(&self.sram[8..12], b"KNLT");
        assert_eq!(
            self.doorbell,
            Some(0),
            "initialize the doorbell before release"
        );
        self.cpu = Cpu::Ram;
        self.ram_boots += 1;
        self.token = word(self.sram(MAILBOX_SWS + 4, 4));
        let seq = word(self.sram(MAILBOX_SWS + 8, 4));
        assert_ne!(self.token, 0);
        assert_ne!(seq, 0);
        let info = self.info();
        self.uart.extend(b"NEBFW1\r\n");
        if self.stale_boot_replies {
            self.packet(self.token ^ 1, seq, Op::Boot as u32, 0, &info);
            self.packet(self.token, seq ^ 1, Op::Boot as u32, 0, &info);
        }
        if !self.omit_matching_boot {
            self.packet(self.token, seq, Op::Boot as u32, 0, &info);
        }
    }

    fn info(&self) -> [u8; 28] {
        let mut info = [0; 28];
        info[..4].copy_from_slice(&[1, 0, 0, u8::from(self.cpu == Cpu::Ram && self.ram_safe)]);
        info[4..8].copy_from_slice(&[1, 2, 0x62, 0x55]);
        info[8..11].copy_from_slice(&self.jedec);
        info[11] = 0x2c;
        info[14..16].copy_from_slice(&self.partial_count.to_le_bytes());
        info[16..18].copy_from_slice(&TEMP.to_le_bytes());
        info[20..23].copy_from_slice(&[1, 9, 5]);
        info[24..28].copy_from_slice(&123_456_u32.to_le_bytes());
        info
    }

    fn packet(&mut self, token: u32, seq: u32, op: u32, status: u16, payload: &[u8]) {
        let mut packet = b"NEB1".to_vec();
        packet.extend(token.to_le_bytes());
        packet.extend(seq.to_le_bytes());
        packet.extend((op as u16).to_le_bytes());
        packet.extend(status.to_le_bytes());
        packet.extend((payload.len() as u16).to_le_bytes());
        packet.extend([0, 0]);
        packet.extend(payload);
        packet.extend(crc32fast::hash(&packet[4..]).to_le_bytes());
        self.uart.extend(packet);
    }

    fn commit(&mut self, doorbell: u8) {
        assert!(
            self.pending_body,
            "doorbell rung before the mailbox body was written"
        );
        self.pending_body = false;
        let body = self.sram(MAILBOX_SWS + 8, 60);
        let [seq, op, a, b, c, d, sent_crc] =
            std::array::from_fn(|i| word(&body[i * 4..i * 4 + 4]));
        let args = [a, b, c, d];
        let mut extra: [u8; EXTRA_LEN] = body[28..].try_into().unwrap();
        if self.corrupt_extra {
            extra[31] ^= 1;
        }
        let data = match op {
            2..=6 | 0x12 => self.sram(FB_CURR_SWS, FRAME_LEN),
            8 if b == 0 => self.sram(LUT_RAM_SWS, 228),
            _ => &[],
        };
        let crc = crc32fast::hash(&[&body[..24], &extra, data].concat());
        let first_ping = self.requests.is_empty() && op == Op::Ping as u32;
        self.requests.push(Request {
            doorbell,
            seq,
            op,
            args,
            extra,
        });
        if self.doorbell.replace(doorbell) == Some(doorbell) || (self.lose_first_ping && first_ping)
        {
            return;
        }
        if crc != sent_crc {
            self.packet(self.token, seq, op, 1, &[]);
            return;
        }
        let mode = match op {
            2..=6 => Some(op),
            7 => Some(if a != Color::Red as u32 && b & 1 != 0 {
                5
            } else {
                2
            }),
            0x13 if b != 0 => Some(if b == 1 { 2 } else { 5 }),
            _ => None,
        };
        let payload = if let Some(mode) = mode {
            self.packet(self.token, seq, Op::Progress as u32, 0, &[1, mode as u8]);
            if self.reboot_during_refresh {
                self.packet(self.token, seq, Op::Boot as u32, 0, &self.info());
            }
            self.partial_count = if matches!(mode, 4 | 5) {
                self.partial_count.saturating_add(1)
            } else {
                0
            };
            [
                12_u32.to_le_bytes().as_slice(),
                &self.partial_count.to_le_bytes(),
                &TEMP.to_le_bytes(),
            ]
            .concat()
        } else {
            match op {
                1 => self.info().to_vec(),
                8 if b == 0 => {
                    let lut = self.sram(LUT_RAM_SWS, 236);
                    assert_eq!(&lut[228..232], b"NLUT");
                    assert_eq!(word(&lut[232..]), crc32fast::hash(&lut[..228]));
                    Vec::new()
                }
                8 | 9 | 0x13 | 0x16 => Vec::new(),
                10 => TEMP.to_le_bytes().to_vec(),
                11 => {
                    let mut inspect = vec![0x5a; 75];
                    inspect[41..43].copy_from_slice(&TEMP.to_le_bytes());
                    inspect
                }
                12 => vec![a as u8],
                0x10 => {
                    let mut bytes = self.flash[a as usize..(a + b) as usize].to_vec();
                    if self.corrupt_readback && self.ram_boots == 2 && a == 0 {
                        bytes[0] ^= 1;
                    }
                    bytes
                }
                _ => panic!("unexpected mailbox opcode {op:#x}"),
            }
        };
        self.packet(self.token, seq, op, 0, &payload);
    }
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().unwrap())
}

type Label = Arc<Mutex<MockLabel>>;

#[derive(Clone)]
struct MockSerial(Label);

fn transport(label: &Label) -> SwsTransport {
    SwsTransport::from_port("mock-label", Box::new(MockSerial(label.clone())))
}

impl Write for MockSerial {
    fn write(&mut self, raw: &[u8]) -> io::Result<usize> {
        assert_eq!(raw[0], 0x80);
        assert!(raw.ends_with(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0xfe]));
        let (symbols, remainder) = raw[..raw.len() - 10].as_chunks::<10>();
        assert!(remainder.is_empty());
        let bytes: Vec<_> = symbols
            .iter()
            .map(|symbol| {
                assert_eq!(symbol[9], 0xfe);
                symbol[1..9].iter().fold(0, |value, symbol| {
                    assert!(matches!(symbol, 0x80 | 0xfe));
                    (value << 1) | u8::from(*symbol == 0x80)
                })
            })
            .collect();
        assert_eq!(bytes[0], 0x5a);
        assert_eq!(bytes[4], 0);
        let addr = u32::from_be_bytes([0, bytes[1], bytes[2], bytes[3]]);
        self.0.lock().unwrap().write_sws(addr, &bytes[5..]);
        if addr == 0x602 && bytes[5..] == [0x05] {
            sleep(Duration::from_millis(20));
        }
        Ok(raw.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for MockSerial {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut label = self.0.lock().unwrap();
        let count = label.uart.len().min(buffer.len()).min(53);
        for (dst, byte) in buffer[..count].iter_mut().zip(label.uart.drain(..count)) {
            *dst = byte;
        }
        drop(label);
        if count == 0 {
            sleep(Duration::from_millis(10));
            Err(io::ErrorKind::TimedOut.into())
        } else {
            Ok(count)
        }
    }
}

impl SerialPort for MockSerial {
    fn name(&self) -> Option<String> {
        Some("mock-label".into())
    }
    fn baud_rate(&self) -> serialport::Result<u32> {
        Ok(BAUD)
    }
    fn data_bits(&self) -> serialport::Result<DataBits> {
        Ok(DataBits::Eight)
    }
    fn flow_control(&self) -> serialport::Result<FlowControl> {
        Ok(FlowControl::None)
    }
    fn parity(&self) -> serialport::Result<Parity> {
        Ok(Parity::None)
    }
    fn stop_bits(&self) -> serialport::Result<StopBits> {
        Ok(StopBits::One)
    }
    fn timeout(&self) -> Duration {
        Duration::from_millis(10)
    }
    fn set_baud_rate(&mut self, _: u32) -> serialport::Result<()> {
        unreachable!()
    }
    fn set_data_bits(&mut self, _: DataBits) -> serialport::Result<()> {
        unreachable!()
    }
    fn set_flow_control(&mut self, _: FlowControl) -> serialport::Result<()> {
        unreachable!()
    }
    fn set_parity(&mut self, _: Parity) -> serialport::Result<()> {
        unreachable!()
    }
    fn set_stop_bits(&mut self, _: StopBits) -> serialport::Result<()> {
        unreachable!()
    }
    fn set_timeout(&mut self, _: Duration) -> serialport::Result<()> {
        unreachable!()
    }
    fn write_request_to_send(&mut self, _: bool) -> serialport::Result<()> {
        unreachable!()
    }
    fn write_data_terminal_ready(&mut self, active: bool) -> serialport::Result<()> {
        if active {
            let mut label = self.0.lock().unwrap();
            label.resets += 1;
            label.cpu = Cpu::Stock;
            label.doorbell = None;
            label.uart.clear();
        }
        Ok(())
    }
    fn read_clear_to_send(&mut self) -> serialport::Result<bool> {
        unreachable!()
    }
    fn read_data_set_ready(&mut self) -> serialport::Result<bool> {
        unreachable!()
    }
    fn read_ring_indicator(&mut self) -> serialport::Result<bool> {
        unreachable!()
    }
    fn read_carrier_detect(&mut self) -> serialport::Result<bool> {
        unreachable!()
    }
    fn bytes_to_read(&self) -> serialport::Result<u32> {
        unreachable!()
    }
    fn bytes_to_write(&self) -> serialport::Result<u32> {
        unreachable!()
    }
    fn clear(&self, buffer: ClearBuffer) -> serialport::Result<()> {
        assert!(matches!(buffer, ClearBuffer::Input));
        self.0.lock().unwrap().uart.clear();
        Ok(())
    }
    fn try_clone(&self) -> serialport::Result<Box<dyn SerialPort>> {
        Ok(Box::new(self.clone()))
    }
    fn set_break(&self) -> serialport::Result<()> {
        unreachable!()
    }
    fn clear_break(&self) -> serialport::Result<()> {
        unreachable!()
    }
}

fn boot_image(len: usize) -> Vec<u8> {
    let mut bytes = vec![0x2a; len];
    bytes[8..12].copy_from_slice(b"KNLT");
    bytes[12..16].copy_from_slice(&(0x88_0000 + (len.div_ceil(256) * 16) as u32).to_le_bytes());
    bytes[24..28].copy_from_slice(&(len as u32).to_le_bytes());
    bytes
}

fn mock_flasher<'a>(label: &'a Label, ram: &'a [u8]) -> Flasher<'a> {
    Flasher::with_transport_opener(ram, || Ok(transport(label)))
}

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[test]
fn connect_retries_with_a_new_doorbell_and_sequence() {
    let mut mock = MockLabel::new(Cpu::Resident);
    mock.lose_first_ping = true;
    let label = Arc::new(Mutex::new(mock));
    let mut device = NebularDevice::connect_transport(transport(&label)).unwrap();
    assert_eq!(device.port(), "mock-label");
    assert_eq!(device.session_token(), TOKEN);
    assert_eq!(device.info().jedec, [0xeb, 0x60, 0x13]);
    assert_eq!(device.info().chip_id, [1, 2, 0x62, 0x55]);
    assert_eq!(device.info().uptime_ms, 123_456);
    assert_eq!(device.info().temp_raw, TEMP);
    assert!(!device.info().ram_safe());
    assert_eq!(device.ping().unwrap(), *device.info());
    let label = label.lock().unwrap();
    assert_eq!(label.requests.len(), 3);
    for pair in label.requests.windows(2) {
        assert_eq!(pair[1].op, Op::Ping as u32);
        assert_eq!(pair[1].seq, pair[0].seq.wrapping_add(1).max(1));
        assert_eq!(pair[1].doorbell, pair[0].doorbell.wrapping_add(1));
    }
}

#[test]
fn ram_boot_ignores_stale_packets_and_starts_at_doorbell_zero() {
    let mut mock = MockLabel::new(Cpu::Stock);
    mock.stale_boot_replies = true;
    let label = Arc::new(Mutex::new(mock));
    let firmware = boot_image(263);
    let mut device = NebularDevice::ram_boot_transport(transport(&label), &firmware).unwrap();
    assert!(device.info().ram_safe());
    assert_eq!(device.session_token(), label.lock().unwrap().token);
    let inspect = device.inspect().unwrap();
    assert_eq!(inspect.temp_raw, TEMP);
    assert_eq!(inspect.options, [0x5a; 11]);
    assert_eq!(inspect.userid, [0x5a; 30]);
    assert_eq!(inspect.ram_sample, [0x5a; 32]);
    let label = label.lock().unwrap();
    assert_eq!(label.sram(SRAM_BASE, firmware.len()), firmware);
    assert_eq!(label.requests[0].doorbell, 1);
}

#[test]
fn ram_boot_requires_a_matching_token_and_sequence() {
    let mut mock = MockLabel::new(Cpu::Stock);
    mock.stale_boot_replies = true;
    mock.omit_matching_boot = true;
    let label = Arc::new(Mutex::new(mock));
    assert!(matches!(
        NebularDevice::ram_boot_transport(transport(&label), &boot_image(256)),
        Err(Error::Timeout("EVENT_BOOT"))
    ));
}

#[test]
fn ram_boot_checks_header_before_reset_and_requires_ram_safe_build() {
    let mut mock = MockLabel::new(Cpu::Stock);
    mock.ram_safe = false;
    let label = Arc::new(Mutex::new(mock));
    let firmware = boot_image(256);
    for index in [8, 12, 24] {
        let mut broken = firmware.clone();
        broken[index] ^= 1;
        assert!(matches!(
            NebularDevice::ram_boot_transport(transport(&label), &broken),
            Err(Error::Invalid(_))
        ));
    }
    assert_eq!(label.lock().unwrap().resets, 0);
    assert!(matches!(
        NebularDevice::ram_boot_transport(transport(&label), &firmware),
        Err(Error::Protocol(message)) if message.contains("RAM-safe build flag")
    ));
}

#[test]
fn refreshes_commit_mode_bits_and_frame_crc_with_one_doorbell() {
    let label = Arc::new(Mutex::new(MockLabel::new(Cpu::Resident)));
    let mut device = NebularDevice::connect_transport(transport(&label)).unwrap();
    let frame = Framebuffer::default();
    let mut tile = Canvas::new(2, 8);
    tile.clear(Color::Black);
    let patch = frame
        .patch_rect(
            Rect {
                x: 4,
                y: 8,
                width: 2,
                height: 8,
            },
            &tile,
            DitherMode::Threshold,
        )
        .unwrap();
    let window = patch.window();
    for keep_awake in [false, true] {
        let flag = u32::from(keep_awake);
        for (mode, op, args, extra) in [
            (RefreshMode::Full, Op::FullRefresh, [flag, 0, 0, 0], 0),
            (
                RefreshMode::Region(window),
                Op::RegionRefresh,
                window.args(),
                flag,
            ),
            (
                RefreshMode::Partial {
                    window,
                    mask: false,
                },
                Op::PartialBwRefresh,
                window.args(),
                flag << 1,
            ),
            (
                RefreshMode::Partial { window, mask: true },
                Op::PartialBwRefresh,
                window.args(),
                1 | (flag << 1),
            ),
            (
                RefreshMode::Fast { mask: false },
                Op::FastBwFull,
                [flag << 1, 0, 0, 0],
                0,
            ),
            (
                RefreshMode::Fast { mask: true },
                Op::FastBwFull,
                [1 | (flag << 1), 0, 0, 0],
                0,
            ),
            (RefreshMode::Clean, Op::CleanRefresh, [flag, 0, 0, 0], 0),
        ] {
            for use_patch in [false, true] {
                let count = label.lock().unwrap().requests.len();
                let result = if use_patch {
                    device.refresh_patch(&patch, mode, keep_awake)
                } else {
                    device.refresh(&frame, mode, keep_awake)
                }
                .unwrap();
                let mock = label.lock().unwrap();
                assert_eq!(mock.requests.len(), count + 1);
                let request = &mock.requests[count];
                assert_eq!(
                    request.doorbell,
                    mock.requests[count - 1].doorbell.wrapping_add(1)
                );
                assert_eq!(request.op, op as u32);
                assert_eq!(request.args, args);
                assert_eq!(request.extra[0], extra as u8);
                assert_eq!(request.extra[1..], [0; EXTRA_LEN - 1]);
                let expected = if use_patch { patch.frame() } else { &frame };
                assert_eq!(mock.sram(FB_CURR_SWS, FRAME_LEN), expected.as_bytes());
                assert_eq!(device.info().panel_awake, keep_awake);
                assert_eq!(
                    device.info().partial_active,
                    keep_awake && matches!(op, Op::PartialBwRefresh | Op::FastBwFull)
                );
                assert_eq!(device.info().partial_count, result.partial_count);
                assert_eq!(device.info().temp_raw, TEMP);
            }
        }
    }
    label.lock().unwrap().corrupt_extra = true;
    assert!(matches!(
        device.sleep(),
        Err(Error::Device {
            op: Op::PanelSleep,
            status: Status::Crc
        })
    ));
}

#[test]
fn progress_is_reported_and_same_token_boot_aborts_the_command() {
    let label = Arc::new(Mutex::new(MockLabel::new(Cpu::Resident)));
    let mut device = NebularDevice::connect_transport(transport(&label)).unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let callback_events = events.clone();
    device.on_progress(move |progress| callback_events.lock().unwrap().push(progress));
    label.lock().unwrap().reboot_during_refresh = true;
    assert!(matches!(
        device.refresh(&Framebuffer::default(), RefreshMode::Full, false),
        Err(Error::Protocol(message)) if message == "device rebooted during the command"
    ));
    assert_eq!(
        *events.lock().unwrap(),
        [ProgressEvent { stage: 1, mode: 2 }]
    );
}

#[test]
fn successful_mutations_update_cached_info() {
    let label = Arc::new(Mutex::new(MockLabel::new(Cpu::Resident)));
    let mut device = NebularDevice::connect_transport(transport(&label)).unwrap();
    device.clear(Color::Black, true, true).unwrap();
    assert!(device.info().panel_awake && device.info().partial_active);
    assert_eq!(device.info().partial_count, 1);
    device.sleep().unwrap();
    assert!(!device.info().panel_awake && !device.info().partial_active);
    assert_eq!(device.info().partial_count, 1);
    assert_eq!(device.wake().unwrap(), TEMP);
    assert!(device.info().panel_awake && !device.info().partial_active);
    device.set_led(true, true).unwrap();
    assert_eq!(device.info().led_state, 3);
    device
        .set_lut(&LutBuilder::default().build().unwrap())
        .unwrap();
    assert!(device.info().custom_lut_loaded);
    device.reset_lut().unwrap();
    assert!(!device.info().custom_lut_loaded);
    device.set_config(0, 2, 1, 4).unwrap();
    assert_eq!(
        (
            device.info().boot_mode,
            device.info().boot_slot,
            device.info().auto_clean_limit
        ),
        (0, 2, 4)
    );
    assert!(
        device
            .load_slot(2, SlotLoadMode::LoadOnly, false)
            .unwrap()
            .is_none()
    );
    assert!(device.info().panel_awake);
    device.load_slot(2, SlotLoadMode::FastBwMask, true).unwrap();
    assert!(device.info().partial_active);
    assert_eq!(device.info().partial_count, 2);
    device.clean(&Framebuffer::default(), false).unwrap();
    assert!(!device.info().panel_awake && !device.info().partial_active);
    assert_eq!(device.info().partial_count, 0);
}

#[test]
fn config_crc_and_slot_names() {
    let mut config = [0; 16];
    config[..9].copy_from_slice(b"NCFG\x01\x01\x08\x01\x0a");
    let crc = crc32fast::hash(&config[..12]);
    config[12..].copy_from_slice(&crc.to_le_bytes());
    let info = Config::parse(&config).unwrap();
    assert_eq!(
        (
            info.magic,
            info.version,
            info.boot_mode,
            info.boot_slot,
            info.boot_refresh_mode,
            info.auto_clean_limit
        ),
        (u32::from_le_bytes(*b"NCFG"), 1, 1, 8, 1, 10)
    );
    config[8] ^= 1;
    assert!(Config::parse(&config).is_err());
    assert!(Config::parse(&config[..15]).is_err());

    let mut slot = Slot {
        valid: true,
        flags: 0,
        frame_crc32: 0,
        name: [b'x'; 32],
    };
    assert_eq!(slot.display_name(), "x".repeat(32));
    slot.name[..5].copy_from_slice(b"caf\xff\0");
    assert_eq!(slot.display_name(), "caf\u{fffd}");
}

#[test]
fn backup_boots_ram_directly_and_resets_before_returning() {
    let dir = support::TestDir::new();
    let mut mock = MockLabel::new(Cpu::Stock);
    mock.flash[0] = 0x12;
    mock.flash[FLASH_SIZE - 1] = 0x34;
    let label = Arc::new(Mutex::new(mock));
    let image = boot_image(256);
    let flasher = mock_flasher(&label, &image);
    assert!(matches!(
        flasher.backup(&dir.0.join("backup.JsOn")),
        Err(Error::Invalid(_))
    ));
    assert_eq!(label.lock().unwrap().resets, 0);
    let path = dir.0.join("backup.bin");
    let (manifest_path, manifest) = flasher.backup(&path).unwrap();
    let mock = label.lock().unwrap();
    assert_eq!(fs::read(path).unwrap(), mock.flash);
    assert_eq!(manifest_path, dir.0.join("backup.json"));
    assert_eq!(manifest.sha256, sha(&mock.flash));
    let saved: BackupManifest = serde_json::from_slice(&fs::read(manifest_path).unwrap()).unwrap();
    assert_eq!(saved.sha256, manifest.sha256);
    assert_eq!(saved.size, FLASH_SIZE);
    assert_eq!(saved.jedec, mock.jedec);
    assert_eq!(mock.ram_boots, 1);
    assert_eq!(mock.resets, 2);
    assert_eq!(mock.cpu, Cpu::Stock);
    assert_eq!(mock.requests.len(), FLASH_SIZE / PAGE_SIZE);
    assert!(
        mock.requests
            .iter()
            .all(|request| request.op == Op::FlashRead as u32)
    );
}

#[test]
fn flash_requires_ram_safe_firmware_before_opening_transport() {
    let flasher = Flasher::with_transport_opener(&[], || panic!("must validate before opening"));
    assert!(matches!(
        flasher.flash(&boot_image(32), true),
        Err(Error::FirmwareUnavailable("RAM-safe"))
    ));
}

#[test]
fn flash_and_restore_reject_unrecognized_flash_before_erasing() {
    let mut wrong_capacity = MockLabel::new(Cpu::Stock);
    wrong_capacity.jedec[2] = 0x12;
    let flash_label = Arc::new(Mutex::new(wrong_capacity));
    let mut unknown_manufacturer = MockLabel::new(Cpu::Stock);
    unknown_manufacturer.jedec[0] = 0xff;
    let restore_label = Arc::new(Mutex::new(unknown_manufacturer));
    let ram = boot_image(256);
    let backup = vec![0; FLASH_SIZE];
    let results = [
        mock_flasher(&flash_label, &ram).flash(&boot_image(32), true),
        mock_flasher(&restore_label, &ram).restore(&backup, Some(&sha(&backup)), false, true),
    ];
    for (label, result) in [&flash_label, &restore_label].into_iter().zip(results) {
        assert!(
            matches!(result, Err(Error::Invalid(message)) if message.contains("512 KiB SPI flash"))
        );
        let mock = label.lock().unwrap();
        assert!(mock.erased.is_empty() && mock.programmed.is_empty());
        assert_eq!(mock.cpu, Cpu::Stock);
    }
}

#[test]
fn flash_programs_covering_sectors_and_verifies_sha256_readback() {
    let mut mock = MockLabel::new(Cpu::Stock);
    mock.flash.fill(0);
    let label = Arc::new(Mutex::new(mock));
    let ram = boot_image(256);
    let image = boot_image(SECTOR_SIZE + 33);
    let verified = mock_flasher(&label, &ram).flash(&image, true).unwrap();
    assert_eq!(
        (verified.written, verified.verified),
        (image.len(), image.len())
    );
    assert_eq!(verified.sha256, sha(&image));
    let mock = label.lock().unwrap();
    assert_eq!(&mock.flash[..image.len()], image);
    assert_eq!(mock.flash[image.len()], 0xff);
    assert_eq!(mock.flash[2 * SECTOR_SIZE], 0);
    assert_eq!(mock.erased, [0, SECTOR_SIZE]);
    assert_eq!(
        mock.programmed,
        (0..image.len()).step_by(PAGE_SIZE).collect::<Vec<_>>()
    );
    assert_eq!(mock.ram_boots, 2);
    assert_eq!(mock.cpu, Cpu::Stock);
}

#[test]
fn flash_detects_readback_mismatch_and_resets() {
    let mut mock = MockLabel::new(Cpu::Stock);
    mock.corrupt_readback = true;
    let label = Arc::new(Mutex::new(mock));
    let ram = boot_image(256);
    let image = boot_image(32);
    let result = mock_flasher(&label, &ram).flash(&image, true);
    assert!(
        matches!(result, Err(Error::Verification { expected, actual }) if expected == sha(&image) && expected != actual)
    );
    assert_eq!(label.lock().unwrap().cpu, Cpu::Stock);
}

#[test]
fn restore_preserves_factory_tail_and_verifies_the_combined_image() {
    let mut mock = MockLabel::new(Cpu::Stock);
    mock.flash[FACTORY_START..].fill(0x5a);
    let label = Arc::new(Mutex::new(mock));
    let ram = boot_image(256);
    let mut backup = vec![0xff; FLASH_SIZE];
    backup[0] = 0x12;
    backup[FACTORY_START - 1] = 0x34;
    backup[FACTORY_START] = 0x56;
    let flasher = mock_flasher(&label, &ram);
    assert!(
        matches!(flasher.restore(&backup, None, false, true), Err(Error::Invalid(message)) if message.contains("backup SHA-256"))
    );
    assert_eq!(label.lock().unwrap().resets, 0);
    let verified = flasher
        .restore(&backup, Some(&sha(&backup)), false, true)
        .unwrap();
    assert_eq!(
        (verified.written, verified.verified),
        (FACTORY_START, FLASH_SIZE)
    );
    backup[FACTORY_START..].fill(0x5a);
    assert_eq!(verified.sha256, sha(&backup));
    let mock = label.lock().unwrap();
    assert_eq!(mock.flash, backup);
    assert_eq!(mock.erased.last(), Some(&(FACTORY_START - SECTOR_SIZE)));
    assert_eq!(mock.cpu, Cpu::Stock);
}

#[test]
fn restore_can_include_factory_sectors_with_explicit_digest_opt_out() {
    let label = Arc::new(Mutex::new(MockLabel::new(Cpu::Stock)));
    let ram = boot_image(256);
    let mut backup = vec![0xff; FLASH_SIZE];
    backup[FACTORY_START] = 0x56;
    backup[FLASH_SIZE - 1] = 0x78;
    let verified = mock_flasher(&label, &ram)
        .restore_without_backup_digest(&backup, true, true)
        .unwrap();
    assert_eq!(
        (verified.written, verified.verified),
        (FLASH_SIZE, FLASH_SIZE)
    );
    assert_eq!(verified.sha256, sha(&backup));
    let mock = label.lock().unwrap();
    assert_eq!(mock.flash, backup);
    assert_eq!(mock.erased.last(), Some(&(FLASH_SIZE - SECTOR_SIZE)));
    assert_eq!(mock.cpu, Cpu::Stock);
}

#[test]
fn restore_detects_readback_mismatch_and_resets() {
    let mut mock = MockLabel::new(Cpu::Stock);
    mock.corrupt_readback = true;
    let label = Arc::new(Mutex::new(mock));
    let ram = boot_image(256);
    let mut backup = vec![0xff; FLASH_SIZE];
    backup[0] = 0x12;
    let result = mock_flasher(&label, &ram).restore(&backup, Some(&sha(&backup)), false, true);
    assert!(
        matches!(result, Err(Error::Verification { expected, actual }) if expected == sha(&backup) && expected != actual)
    );
    assert_eq!(label.lock().unwrap().cpu, Cpu::Stock);
}
