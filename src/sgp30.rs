//! SGP30 commands, written against `embedded_hal::i2c::I2c` so the same code
//! drives the hardware I2C0/I2C1 buses and the bit-banged one.
//!
//! Sending a command and reading its result are separate calls on purpose: the
//! main loop starts a conversion on all three sensors, waits once, then reads
//! all three, instead of waiting 3x in a row.

use embedded_hal::i2c::{Error as _, ErrorKind, I2c};

/// Fixed in the sensor, can't be changed -- hence one bus per sensor.
pub const ADDR: u8 = 0x58;

/// Iaq_init (0x2003): starts the baseline algorithm. CO2/TVOC read 400/0 for ~15 s afterwards.
pub const CMD_IAQ_INIT: [u8; 2] = [0x20, 0x03];
pub const IAQ_INIT_MS: u64 = 10;

/// Measure_IAQ (0x2008): CO2-equivalent (ppm), then TVOC (ppb).
/// Datasheet max conversion 12 ms. Must be triggered at 1 Hz for the
/// dynamic baseline compensation to work; the caller handles the pacing.
pub const CMD_MEASURE_IAQ: [u8; 2] = [0x20, 0x08];
pub const MEASURE_IAQ_MS: u64 = 15;

/// Measure_raw_signals (0x2050): raw H2, then raw Ethanol.
/// Datasheet max conversion 25 ms; no timing requirement beyond that.
pub const CMD_MEASURE_RAW: [u8; 2] = [0x20, 0x50];
pub const MEASURE_RAW_MS: u64 = 30;

#[derive(Debug, Clone, Copy)]
pub enum Error {
    #[allow(dead_code)] // only read through {:?} in the ERR lines
    Bus(ErrorKind),
    /// A word's CRC didn't match -- the reply was corrupted on the wire.
    Crc,
}

pub fn send_command<I: I2c>(bus: &mut I, cmd: &[u8; 2]) -> Result<(), Error> {
    bus.write(ADDR, cmd).map_err(|e| Error::Bus(e.kind()))
}

/// Reads the two CRC-protected words every measure command replies with.
pub fn read_words<I: I2c>(bus: &mut I) -> Result<(u16, u16), Error> {
    let mut buf = [0u8; 6];
    bus.read(ADDR, &mut buf).map_err(|e| Error::Bus(e.kind()))?;
    let word = |chunk: &[u8]| {
        if crc8(&chunk[..2]) == chunk[2] {
            Ok(u16::from_be_bytes([chunk[0], chunk[1]]))
        } else {
            Err(Error::Crc)
        }
    };
    Ok((word(&buf[0..3])?, word(&buf[3..6])?))
}

/// Sensirion CRC-8: polynomial 0x31, init 0xFF (datasheet section 6.6).
fn crc8(data: &[u8]) -> u8 {
    let mut crc = 0xFFu8;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 { (crc << 1) ^ 0x31 } else { crc << 1 };
        }
    }
    crc
}
