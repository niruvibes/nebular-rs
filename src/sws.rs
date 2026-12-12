use std::{
    io::{self, Read, Write},
    thread::sleep,
    time::{Duration, Instant},
};

use serialport::{
    ClearBuffer, DataBits, FlowControl, Parity, SerialPort, SerialPortInfo, SerialPortType,
    StopBits,
};

use crate::{Error, Result, error::invalid};

pub const BAUD: u32 = 460_800;
pub const CH343_VID: u16 = 0x1a86;
pub const CH343_PID: u16 = 0x55d3;
pub const SWS_CHUNK: usize = 128;

pub fn is_ch343(port: &SerialPortInfo) -> bool {
    matches!(&port.port_type, SerialPortType::UsbPort(usb) if (usb.vid, usb.pid) == (CH343_VID, CH343_PID))
}

pub fn ports() -> Result<Vec<SerialPortInfo>> {
    Ok(serialport::available_ports()?)
}

pub fn discover_port() -> Result<String> {
    let found: Vec<_> = ports()?
        .into_iter()
        .filter(is_ch343)
        .map(|port| port.port_name)
        .collect();
    match found.as_slice() {
        [] => Err(Error::PortNotFound),
        [name] => Ok(name.clone()),
        _ => Err(Error::AmbiguousPort(found.join(", "))),
    }
}

/// Encode a single Telink SWS write as UART symbols.
pub fn encode_write(address: u32, payload: &[u8]) -> Result<Vec<u8>> {
    if address > 0xff_ffff || payload.is_empty() {
        return Err(invalid("SWS needs a 24-bit address and at least one byte"));
    }
    let address = address.to_be_bytes();
    let header = [0x5a, address[1], address[2], address[3], 0];
    let mut output = Vec::with_capacity((header.len() + payload.len() + 1) * 10);
    for (index, value) in header
        .into_iter()
        .chain(payload.iter().copied())
        .enumerate()
    {
        output.push(if index == 0 { 0x80 } else { 0xfe });
        for bit in (0..8).rev() {
            output.push(if value & (1 << bit) != 0 { 0x80 } else { 0xfe });
        }
        output.push(0xfe);
    }
    output.extend_from_slice(&[0x80; 9]);
    output.push(0xfe);
    Ok(output)
}

pub struct SwsTransport {
    port: Box<dyn SerialPort>,
    name: String,
}

impl SwsTransport {
    /// The Windows open path sets DTR low from the start, before any data is sent.
    pub fn open(port: Option<&str>) -> Result<Self> {
        let name = match port {
            Some(port) => port.to_owned(),
            None => discover_port()?,
        };
        let mut port = serialport::new(&name, BAUD)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .flow_control(FlowControl::None)
            .timeout(Duration::from_millis(150))
            .dtr_on_open(false)
            .open()?;
        port.write_data_terminal_ready(false)?;
        port.write_request_to_send(false)?;
        Ok(Self::from_port(name, port))
    }

    /// Wrap an open serial port configured for the SWS UART.
    pub fn from_port(name: impl Into<String>, port: Box<dyn SerialPort>) -> Self {
        Self {
            port,
            name: name.into(),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Write successive SRAM/register addresses in bounded transactions.
    pub fn write(&mut self, address: u32, data: &[u8]) -> Result<()> {
        if u64::from(address) + data.len() as u64 > 0x100_0000 {
            return Err(invalid("SWS address range exceeds 24 bits"));
        }
        for (index, chunk) in data.chunks(SWS_CHUNK).enumerate() {
            self.transaction(address + (index * SWS_CHUNK) as u32, chunk)?;
        }
        Ok(())
    }

    /// Write an unbroken SWS transaction, including the SPI FIFO use case.
    pub(crate) fn transaction(&mut self, address: u32, data: &[u8]) -> Result<()> {
        self.port.write_all(&encode_write(address, data)?)?;
        self.port.flush()?;
        Ok(())
    }

    pub fn clear_input(&self) -> Result<()> {
        Ok(self.port.clear(ClearBuffer::Input)?)
    }

    pub fn read(&mut self, data: &mut [u8]) -> Result<usize> {
        match self.port.read(data) {
            Ok(n) => Ok(n),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                Ok(0)
            }
            Err(error) => Err(error.into()),
        }
    }

    pub fn reset(&mut self) -> Result<()> {
        self.port.write_data_terminal_ready(true)?;
        sleep(Duration::from_millis(100));
        self.port.write_data_terminal_ready(false)?;
        Ok(())
    }

    pub fn activate(&mut self) -> Result<()> {
        self.reset()?;
        self.write(0x6f, &[0x20])?;
        let stop = encode_write(0x602, &[0x05])?;
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until {
            self.port.write_all(&stop)?;
            self.port.flush()?;
        }
        self.write(0xb2, &[55])?;
        self.write(0x602, &[0x05])?;
        self.enable_clocks()?;
        self.write(0x622, &[0])
    }

    fn enable_clocks(&mut self) -> Result<()> {
        self.write(0x63, &[0xff])?;
        self.write(0x64, &[0xff, 0xff])?;
        self.write(0x66, &[0x86])
    }

    pub fn check_register_uart(&mut self) -> Result<()> {
        self.enable_clocks()?;
        for (address, data) in [
            (0x60, &[4][..]),
            (0x60, &[0]),
            (0xc20, &[0]),
            (0x94, &[3, 0x80, 0x0c, 0]),
            (0x98, &[0, 0]),
            (0x58b, &[2]),
            (0x58a, &[0xfd]),
            (0x58e, &[0xfd]),
            (0x5aa, &[4]),
        ] {
            self.write(address, data)?;
        }
        self.clear_input()?;
        let marker = b"NEBULAR UART TEST";
        for (index, value) in b"NEBULAR UART TEST\r\n".repeat(3).into_iter().enumerate() {
            self.write(0x90 + (index & 3) as u32, &[value])?;
            sleep(Duration::from_millis(2));
        }
        let until = Instant::now() + Duration::from_secs(1);
        let mut received = Vec::new();
        let mut chunk = [0; 256];
        while Instant::now() < until {
            let count = self.read(&mut chunk)?;
            received.extend_from_slice(&chunk[..count]);
            if received
                .windows(marker.len())
                .any(|window| window == marker)
            {
                return Ok(());
            }
        }
        Err(Error::Timeout("SWS register UART test"))
    }
}
