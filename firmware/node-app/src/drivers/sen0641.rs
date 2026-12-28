//! DFRobot SEN0641 PAR sensor over the shared Modbus exchange (DFRobot
//! wiki): one holding register, PPFD at 0x0000, 0-2500 umol/m2/s; a reply
//! with another address, function, length or CRC is a failed read. MOD-10:
//! moved out of `env.rs`.
use crate::ports::SensorError;
use crate::sensors::crc16;

/// Datasheet measuring range.
pub const MAX_PPFD: u16 = 2500;

/// Reads one register (PPFD) at 0x0000.
#[must_use]
pub fn request(address: u8) -> [u8; 8] {
    let mut frame = [address, 3, 0, 0, 0, 1, 0, 0];
    let crc = crc16(&frame[..6]).to_le_bytes();
    frame[6..].copy_from_slice(&crc);
    frame
}

/// PPFD from a complete reply.
pub fn decode(address: u8, frame: &[u8]) -> Result<u16, SensorError> {
    if frame.len() != 7
        || frame[0] != address
        || frame[1] != 3
        || frame[2] != 2
        || crc16(&frame[..5]) != u16::from_le_bytes([frame[5], frame[6]])
    {
        return Err(SensorError::ReadFailed);
    }
    Ok(u16::from_be_bytes([frame[3], frame[4]]))
}
