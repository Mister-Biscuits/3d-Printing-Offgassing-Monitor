//! Software (bit-banged) I2C controller on two plain GPIOs.
//!
//! The RP2350 only has two hardware I2C blocks, and every SGP30 sits at the
//! fixed address 0x58, so the third sensor gets its own bus driven in software.
//! Lines are run open-drain style: a "1" is the pin released to input (the
//! external pull-up takes it high), a "0" is the pin switched to output low.
//! The pins are never driven high.
//!
//! Implements the `embedded_hal::i2c::I2c` trait so the SGP30 code can treat it
//! exactly like the hardware buses.

use embassy_rp::Peri;
use embassy_rp::gpio::{Flex, Pin, Pull};
use embassy_time::{Duration, Instant, block_for};
use embedded_hal::i2c::{ErrorKind, ErrorType, I2c, NoAcknowledgeSource, Operation, SevenBitAddress};

/// How long a target may hold SCL low (clock stretching) before we call the bus stuck.
const SCL_STRETCH_TIMEOUT: Duration = Duration::from_millis(1);

#[derive(Debug, Clone, Copy)]
pub enum Error {
    Nack(NoAcknowledgeSource),
    /// SCL never went high after being released: shorted, missing pull-up or a hung target.
    SclStuckLow,
}

impl embedded_hal::i2c::Error for Error {
    fn kind(&self) -> ErrorKind {
        match self {
            Error::Nack(src) => ErrorKind::NoAcknowledge(*src),
            Error::SclStuckLow => ErrorKind::Bus,
        }
    }
}

pub struct BitBangI2c<'d> {
    sda: Flex<'d>,
    scl: Flex<'d>,
    half_period: Duration,
}

impl<'d> BitBangI2c<'d> {
    /// `frequency_hz` is approximate: GPIO overhead makes the real clock a bit slower.
    pub fn new(sda: Peri<'d, impl Pin>, scl: Peri<'d, impl Pin>, frequency_hz: u32) -> Self {
        let mut sda = Flex::new(sda);
        let mut scl = Flex::new(scl);
        for pin in [&mut sda, &mut scl] {
            // Output latch is low, so switching to output pulls the line low;
            // input mode releases it. The internal pull-up is only a backup for
            // the external 4.7k resistors.
            pin.set_low();
            pin.set_pull(Pull::Up);
            pin.set_as_input();
        }
        let half_us = (500_000 / frequency_hz.max(1)).max(1) as u64;
        let mut bus = Self { sda, scl, half_period: Duration::from_micros(half_us) };
        bus.recover();
        bus
    }

    /// If a target was reset mid-transfer it can hold SDA low forever. Clocking
    /// SCL up to 9 times lets it finish shifting out its byte and let go.
    fn recover(&mut self) {
        for _ in 0..9 {
            if self.sda.is_high() {
                break;
            }
            self.scl_low();
            self.delay();
            let _ = self.scl_release();
            self.delay();
        }
        self.stop();
    }

    fn delay(&self) {
        block_for(self.half_period);
    }

    fn sda_low(&mut self) {
        self.sda.set_as_output();
    }

    fn sda_release(&mut self) {
        self.sda.set_as_input();
    }

    fn scl_low(&mut self) {
        self.scl.set_as_output();
    }

    /// Release SCL and wait for it to actually go high (the target may be stretching the clock).
    fn scl_release(&mut self) -> Result<(), Error> {
        self.scl.set_as_input();
        let deadline = Instant::now() + SCL_STRETCH_TIMEOUT;
        while self.scl.is_low() {
            if Instant::now() > deadline {
                return Err(Error::SclStuckLow);
            }
        }
        Ok(())
    }

    /// START, or a repeated START if we're mid-transaction (SCL low).
    fn start(&mut self) -> Result<(), Error> {
        self.sda_release();
        self.delay();
        self.scl_release()?;
        self.delay();
        self.sda_low();
        self.delay();
        self.scl_low();
        self.delay();
        Ok(())
    }

    fn stop(&mut self) {
        self.sda_low();
        self.delay();
        let _ = self.scl_release();
        self.delay();
        self.sda_release();
        self.delay();
    }

    /// Sends a byte MSB first. Returns true if the target ACKed it.
    fn write_byte(&mut self, byte: u8) -> Result<bool, Error> {
        for bit in (0..8).rev() {
            if (byte >> bit) & 1 == 1 {
                self.sda_release();
            } else {
                self.sda_low();
            }
            self.delay();
            self.scl_release()?;
            self.delay();
            self.scl_low();
        }
        // 9th clock: target pulls SDA low to ACK.
        self.sda_release();
        self.delay();
        self.scl_release()?;
        self.delay();
        let acked = self.sda.is_low();
        self.scl_low();
        Ok(acked)
    }

    /// Reads a byte MSB first, then ACKs it (more bytes wanted) or NACKs it (last byte).
    fn read_byte(&mut self, ack: bool) -> Result<u8, Error> {
        self.sda_release();
        let mut value = 0u8;
        for _ in 0..8 {
            self.delay();
            self.scl_release()?;
            self.delay();
            value = (value << 1) | self.sda.is_high() as u8;
            self.scl_low();
        }
        if ack {
            self.sda_low();
        } else {
            self.sda_release();
        }
        self.delay();
        self.scl_release()?;
        self.delay();
        self.scl_low();
        self.sda_release();
        Ok(value)
    }

    fn run(&mut self, address: u8, operations: &mut [Operation<'_>]) -> Result<(), Error> {
        let mut prev_is_read: Option<bool> = None;
        for i in 0..operations.len() {
            let is_read = matches!(operations[i], Operation::Read(_));
            let next_is_read = matches!(operations.get(i + 1), Some(Operation::Read(_)));

            // Per embedded-hal: back-to-back operations of the same kind are one
            // continuous transfer; a change of direction gets a repeated START.
            if prev_is_read != Some(is_read) {
                self.start()?;
                if !self.write_byte((address << 1) | is_read as u8)? {
                    return Err(Error::Nack(NoAcknowledgeSource::Address));
                }
            }

            match &mut operations[i] {
                Operation::Write(bytes) => {
                    for &b in bytes.iter() {
                        if !self.write_byte(b)? {
                            return Err(Error::Nack(NoAcknowledgeSource::Data));
                        }
                    }
                }
                Operation::Read(buf) => {
                    let len = buf.len();
                    for (j, b) in buf.iter_mut().enumerate() {
                        // NACK only the very last byte of this read run.
                        let last = j + 1 == len && !next_is_read;
                        *b = self.read_byte(!last)?;
                    }
                }
            }
            prev_is_read = Some(is_read);
        }
        Ok(())
    }
}

impl ErrorType for BitBangI2c<'_> {
    type Error = Error;
}

impl I2c<SevenBitAddress> for BitBangI2c<'_> {
    fn transaction(&mut self, address: u8, operations: &mut [Operation<'_>]) -> Result<(), Error> {
        let result = self.run(address, operations);
        // Always hand the bus back, even after a NACK or timeout.
        self.stop();
        result
    }
}
