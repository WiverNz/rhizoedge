//! Register-level stand-ins for the gauge chips, for host tests. Each answers
//! like the part as its documents describe it, so the drivers are tested
//! against the protocol rather than against their own expectations.
#[allow(unused_imports)]
use crate::prelude::*;

use super::bq27441::{self, flag, sub};
use crate::ports::{I2cBus, SensorError};

/// A MAX17043.
#[derive(Debug)]
pub struct Max17043Chip {
    pub vcell: u16,
    pub soc: u16,
    pub config: u16,
    pub writes: Vec<Vec<u8>>,
    pub delays: Vec<u32>,
    pub dead: bool,
}

impl Max17043Chip {
    pub fn new(volts: f64, percent: f64) -> Self {
        Self {
            vcell: ((volts * 1000.0 / 1.25).round() as u16) << 4,
            soc: (percent * 256.0).round() as u16,
            config: 0x971C,
            writes: Vec::new(),
            delays: Vec::new(),
            dead: false,
        }
    }
}

impl I2cBus for Max17043Chip {
    fn write(&mut self, address: u8, bytes: &[u8]) -> Result<(), SensorError> {
        if self.dead || address != 0x36 {
            return Err(SensorError::ReadFailed);
        }
        if bytes.len() == 3 && bytes[0] == 0x0C {
            self.config = u16::from_be_bytes([bytes[1], bytes[2]]);
        }
        self.writes.push(bytes.to_vec());
        Ok(())
    }
    fn write_read(&mut self, address: u8, bytes: &[u8], out: &mut [u8]) -> Result<(), SensorError> {
        if self.dead || address != 0x36 || out.len() != 2 {
            return Err(SensorError::ReadFailed);
        }
        let v = match bytes.first() {
            Some(0x02) => self.vcell,
            Some(0x04) => self.soc,
            Some(0x08) => 0x0003,
            Some(0x0C) => self.config,
            _ => return Err(SensorError::ReadFailed),
        };
        out.copy_from_slice(&v.to_be_bytes());
        Ok(())
    }
    fn read(&mut self, _: u8, _: &mut [u8]) -> Result<(), SensorError> {
        Err(SensorError::ReadFailed)
    }
    fn delay_ms(&mut self, ms: u32) {
        self.delays.push(ms);
    }
}

/// A DFR0528 HAT's MCU.
#[derive(Debug)]
pub struct Dfr0528Chip {
    pub pid: u8,
    pub version: u8,
    pub voltage: u16,
    pub soc: u16,
    /// The charge changes from the first to the second value right after the
    /// first read of its high byte.
    pub tear_soc: Option<(u16, u16)>,
    pub writes: Vec<Vec<u8>>,
    /// Where it answers: register 0x00, 0x10 from the factory.
    pub address: u8,
}

impl Dfr0528Chip {
    pub fn new(version: u8, volts: f64, percent: f64) -> Self {
        Self {
            pid: 0xDF,
            version,
            voltage: (volts * 1000.0 / 1.25).round() as u16,
            soc: (percent * 256.0).round() as u16,
            tear_soc: None,
            writes: Vec::new(),
            address: 0x10,
        }
    }
}

impl I2cBus for Dfr0528Chip {
    fn write(&mut self, address: u8, bytes: &[u8]) -> Result<(), SensorError> {
        // Another part on the bus (a VEML7700 at 0x10) is not this HAT.
        if address == self.address {
            self.writes.push(bytes.to_vec());
        }
        Ok(())
    }
    fn write_read(&mut self, address: u8, bytes: &[u8], out: &mut [u8]) -> Result<(), SensorError> {
        if address != self.address || out.len() != 1 {
            return Err(SensorError::ReadFailed);
        }
        out[0] = match bytes.first() {
            Some(0x00) => self.address,
            Some(0x01) => self.pid,
            Some(0x02) => self.version,
            Some(0x03) => (self.voltage >> 8) as u8,
            Some(0x04) => self.voltage as u8,
            Some(0x05) => match self.tear_soc.take() {
                Some((before, after)) => {
                    self.soc = after;
                    (before >> 8) as u8
                }
                None => (self.soc >> 8) as u8,
            },
            Some(0x06) => self.soc as u8,
            _ => return Err(SensorError::ReadFailed),
        };
        Ok(())
    }
    fn read(&mut self, _: u8, _: &mut [u8]) -> Result<(), SensorError> {
        Err(SensorError::ReadFailed)
    }
    fn delay_ms(&mut self, _: u32) {}
}

/// A BQ27441 with its Control subcommands, seal, CONFIG UPDATE mode and the
/// State subclass block with its checksum (SLUUAC9A).
#[derive(Debug)]
pub struct Bq27441Chip {
    pub device_type: u16,
    pub chem: u16,
    pub sealed: bool,
    /// Sealed with a key other than 0x8000.
    pub custom_key: bool,
    unseal_count: u8,
    pub unseal_attempts: u32,
    pub cfgupmode: bool,
    pub cfgupdate_entries: u32,
    pub flags: u16,
    rom: [u8; 32],
    pub dm: [u8; 32],
    staged: [u8; 32],
    class: u8,
    result: u16,
    pub dm_writes: u32,
    pub single_byte_block_writes: bool,
    pub soft_resets: u32,
    /// Never takes a block.
    pub reject_checksum: bool,
}

impl Bq27441Chip {
    fn with(chem: u16, defaults: [u16; 4]) -> Self {
        let mut rom = [0u8; 32];
        rom[0..2].copy_from_slice(&16384u16.to_be_bytes());
        for (offset, v) in [10, 12, 16, 27].into_iter().zip(defaults) {
            rom[offset..offset + 2].copy_from_slice(&v.to_be_bytes());
        }
        rom[31] = 0x0A;
        Self {
            device_type: bq27441::DEVICE_TYPE,
            chem,
            sealed: true,
            custom_key: false,
            unseal_count: 0,
            unseal_attempts: 0,
            cfgupmode: false,
            cfgupdate_entries: 0,
            flags: flag::ITPOR | flag::BAT_DET,
            rom,
            dm: rom,
            staged: rom,
            class: 0,
            result: 0,
            dm_writes: 0,
            single_byte_block_writes: true,
            soft_resets: 0,
            reject_checksum: false,
        }
    }
    /// A G1A with its ROM defaults (SLUUAC9A table 6.4.2.3).
    pub fn g1a() -> Self {
        Self::with(bq27441::CHEM_G1A, [1340, 4960, 3200, 100])
    }
    /// A G1B.
    pub fn g1b() -> Self {
        Self::with(bq27441::CHEM_G1B, [1000, 3800, 3200, 100])
    }
    /// A power-on reset: ROM defaults, ITPOR, sealed.
    pub fn power_on_reset(&mut self) {
        self.dm = self.rom;
        self.staged = self.rom;
        self.flags |= flag::ITPOR;
        self.cfgupmode = false;
        self.sealed = true;
    }
    /// A data memory word, big-endian.
    pub fn dm_word(&self, offset: usize) -> u16 {
        u16::from_be_bytes([self.dm[offset], self.dm[offset + 1]])
    }
    fn status(&self) -> u16 {
        (if self.sealed { bq27441::STATUS_SS } else { 0 }) | bq27441::STATUS_INITCOMP
    }
    fn control(&mut self, subcommand: u16) {
        if subcommand == bq27441::UNSEAL_KEY {
            self.unseal_attempts += 1;
            self.unseal_count += 1;
            if self.unseal_count >= 2 && !self.custom_key {
                self.sealed = false;
            }
            return;
        }
        self.unseal_count = 0;
        self.result = match subcommand {
            sub::STATUS => self.status(),
            sub::DEVICE_TYPE => self.device_type,
            sub::CHEM_ID => self.chem,
            sub::SET_CFGUPDATE if !self.sealed => {
                self.cfgupmode = true;
                self.cfgupdate_entries += 1;
                0
            }
            sub::SEALED => {
                self.sealed = true;
                0
            }
            sub::SOFT_RESET if !self.sealed && self.cfgupmode => {
                self.cfgupmode = false;
                self.flags &= !flag::ITPOR;
                self.soft_resets += 1;
                0
            }
            sub::EXIT_CFGUPDATE if !self.sealed => {
                self.cfgupmode = false;
                self.flags &= !flag::ITPOR;
                0
            }
            _ => 0,
        };
    }
}

impl I2cBus for Bq27441Chip {
    fn write(&mut self, address: u8, bytes: &[u8]) -> Result<(), SensorError> {
        if address != 0x55 || bytes.is_empty() {
            return Err(SensorError::ReadFailed);
        }
        let reg = bytes[0];
        match reg {
            0x00 if bytes.len() == 3 => self.control(u16::from_le_bytes([bytes[1], bytes[2]])),
            0x61 | 0x3F => {}
            0x3E => {
                self.class = bytes[1];
                self.staged = self.dm;
            }
            0x40..=0x5F if self.cfgupmode && self.class == bq27441::STATE => {
                if bytes.len() > 2 {
                    self.single_byte_block_writes = false;
                }
                let start = usize::from(reg - 0x40);
                for (i, b) in bytes[1..].iter().enumerate() {
                    self.staged[start + i] = *b;
                }
                self.dm_writes += 1;
            }
            0x60 if self.cfgupmode
                && self.class == bq27441::STATE
                && !self.reject_checksum
                && bytes.get(1) == Some(&bq27441::checksum(&self.staged)) =>
            {
                self.dm = self.staged;
            }
            _ => {}
        }
        Ok(())
    }
    fn write_read(&mut self, address: u8, bytes: &[u8], out: &mut [u8]) -> Result<(), SensorError> {
        if address != 0x55 {
            return Err(SensorError::ReadFailed);
        }
        let reg = bytes.first().copied().unwrap_or(0xFF);
        if reg == 0x40 {
            out.copy_from_slice(&self.staged[..out.len()]);
            return Ok(());
        }
        if reg == 0x60 {
            out[0] = bq27441::checksum(&self.staged);
            return Ok(());
        }
        let flags = self.flags | if self.cfgupmode { flag::CFGUPMODE } else { 0 };
        let v: u16 = match reg {
            0x00 => self.result,
            0x02 => 2981,
            0x04 => 3871,
            0x06 => flags,
            0x0C => 3120,
            0x0E => 4870,
            0x10 => (-152i16) as u16,
            0x18 => (-588i16) as u16,
            0x1C => 64,
            0x20 => 0x0362,
            _ => return Err(SensorError::ReadFailed),
        };
        out.copy_from_slice(&v.to_le_bytes()[..out.len()]);
        Ok(())
    }
    fn read(&mut self, _: u8, _: &mut [u8]) -> Result<(), SensorError> {
        Err(SensorError::ReadFailed)
    }
    fn delay_ms(&mut self, _: u32) {}
}
