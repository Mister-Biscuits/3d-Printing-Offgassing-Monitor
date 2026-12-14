#![no_std]
#![no_main]
use embassy_executor::Spawner;
use embassy_rp::block::ImageDef;
use embassy_rp::uart::{Uart, Config};
use embassy_rp::uart::Blocking as UartBlocking;
use embassy_rp::i2c::{self, I2c};
use embassy_rp::i2c::Blocking as I2cBlocking;
use embassy_rp::peripherals::{I2C0, I2C1};
use embassy_rp::gpio::{Level, Output};
use core::fmt::Write;
use embassy_time::Timer;
use embassy_time::{Duration, Instant, Ticker};
use {defmt_rtt as _, panic_probe as _};
mod bitbang_i2c;
mod sgp30;
// Display is unplugged for now (GPIO6/7 went to I2C1); the graph code is kept for when it comes back.
#[allow(dead_code)]
mod graph;
use bitbang_i2c::BitBangI2c;

#[unsafe(link_section = ".start_block")]
#[used]
pub static IMAGE_DEF: ImageDef = ImageDef::secure_exe();

#[unsafe(link_section = ".bi_entries")]
#[used]
pub static PICOTOOL_ENTRIES: [embassy_rp::binary_info::EntryAddr; 4] = [
    embassy_rp::binary_info::rp_program_name!(c"Emissions Tracker"),
    embassy_rp::binary_info::rp_program_description!(
        c"This is a program to determine air quality and potentialy some chemical output from 3d printing filament offgas"
    ),
    embassy_rp::binary_info::rp_cargo_version!(),
    embassy_rp::binary_info::rp_program_build_attribute!(),
];

struct UartWriter<'a, 'd>(&'a mut Uart<'d, UartBlocking>);

impl<'a, 'd> core::fmt::Write for UartWriter<'a, 'd> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.0.blocking_write(s.as_bytes()).map_err(|_| core::fmt::Error)
    }
}

const SENSOR_COUNT: usize = 3;
type Reading = Result<(u16, u16), sgp30::Error>;

/// The three SGP30s, one per bus since they all live at address 0x58.
/// Sensor numbers (1..=3) are what shows up in the UART tags (H2_1, CO2_3, ...).
struct Sensors<'d> {
    s1: I2c<'d, I2C0, I2cBlocking>, // GPIO0 SDA / GPIO1 SCL
    s2: I2c<'d, I2C1, I2cBlocking>, // GPIO6 SDA / GPIO7 SCL
    s3: BitBangI2c<'d>,             // GPIO28 SDA / GPIO29 SCL
}

impl Sensors<'_> {
    /// Kicks off the same command on every sensor so they all convert in parallel.
    fn start(&mut self, cmd: &[u8; 2]) -> [Result<(), sgp30::Error>; SENSOR_COUNT] {
        [
            sgp30::send_command(&mut self.s1, cmd),
            sgp30::send_command(&mut self.s2, cmd),
            sgp30::send_command(&mut self.s3, cmd),
        ]
    }

    /// Reads back every sensor whose command went through; the others keep their start error.
    fn read(&mut self, started: [Result<(), sgp30::Error>; SENSOR_COUNT]) -> [Reading; SENSOR_COUNT] {
        let [a, b, c] = started;
        [
            a.and_then(|_| sgp30::read_words(&mut self.s1)),
            b.and_then(|_| sgp30::read_words(&mut self.s2)),
            c.and_then(|_| sgp30::read_words(&mut self.s3)),
        ]
    }
}

/// One measurement round from all sensors, held until it's printed.
struct Sample {
    t: f64,
    tags: [&'static str; 2],
    readings: [Reading; SENSOR_COUNT],
}

/// Prints e.g. `H2_2,12.345,13021`, or an `ERR,...` line if that sensor failed.
/// ERR lines aren't 3 fields, so the capture scripts just echo them.
fn print_sample(writer: &mut UartWriter, s: &Sample) {
    for (i, reading) in s.readings.iter().enumerate() {
        let n = i + 1;
        match reading {
            Ok((a, b)) => {
                write!(writer, "{}_{},{:.3},{}\r\n", s.tags[0], n, s.t, a).ok();
                write!(writer, "{}_{},{:.3},{}\r\n", s.tags[1], n, s.t, b).ok();
            }
            Err(e) => {
                write!(writer, "ERR,{:.3},S{},{}/{},{:?}\r\n", s.t, n, s.tags[0], s.tags[1], e).ok();
            }
        }
    }
}

fn now_s() -> f64 {
    Instant::now().as_millis() as f64 / 1000.0
}

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    let p = embassy_rp::init(Default::default());

    let mut led = Output::new(p.PIN_18, Level::High);

    //Uart Related
    let mut uarbest = Uart::new_blocking(p.UART1, p.PIN_26, p.PIN_27, Config::default());
    let mut writer = UartWriter(&mut uarbest);

    //i2c sensor related
    let mut sensors = Sensors {
        s1: i2c::I2c::new_blocking(p.I2C0, p.PIN_1, p.PIN_0, i2c::Config::default()),
        s2: i2c::I2c::new_blocking(p.I2C1, p.PIN_7, p.PIN_6, i2c::Config::default()),
        s3: BitBangI2c::new(p.PIN_28, p.PIN_29, 100_000),
    };

    let init = sensors.start(&sgp30::CMD_IAQ_INIT);
    Timer::after_millis(sgp30::IAQ_INIT_MS).await;
    for (i, r) in init.iter().enumerate() {
        match r {
            Ok(()) => write!(writer, "S{} init OK\r\n", i + 1).ok(),
            Err(e) => write!(writer, "ERR,{:.3},S{},init,{:?}\r\n", now_s(), i + 1, e).ok(),
        };
    }
    write!(writer, "Program Start\r\n").ok();

    const RAW_PERIOD_MS: u64 = 50; // 20Hz, within the SGP30's ~25ms raw conversion limit
    const IAQ_EVERY_N_TICKS: u32 = (1000 / RAW_PERIOD_MS) as u32; // Measure_IAQ stays pinned to 1Hz

    // Timing budget per 50 ms tick: ~30 ms raw conversion, +15 ms IAQ once a second,
    // and up to ~25 ms of UART (12 lines at 115200 baud). Done in sequence that's
    // too much, so each tick prints the *previous* tick's lines while the sensors
    // are busy converting. Timestamps are captured at read time, so the one-tick
    // print delay doesn't affect the data.
    let mut ticker = Ticker::every(Duration::from_millis(RAW_PERIOD_MS));
    let mut tick: u32 = 0;
    let mut pending_raw: Option<Sample> = None;
    let mut pending_iaq: Option<Sample> = None;

    loop {
        ticker.next().await;
        led.toggle();

        let started = sensors.start(&sgp30::CMD_MEASURE_RAW);
        let ready_at = Instant::now() + Duration::from_millis(sgp30::MEASURE_RAW_MS);

        if let Some(s) = pending_raw.take() {
            print_sample(&mut writer, &s);
        }
        if let Some(s) = pending_iaq.take() {
            print_sample(&mut writer, &s);
        }

        Timer::at(ready_at).await;
        let readings = sensors.read(started);
        pending_raw = Some(Sample { t: now_s(), tags: ["H2", "ETH"], readings });

        if tick % IAQ_EVERY_N_TICKS == 0 {
            let started = sensors.start(&sgp30::CMD_MEASURE_IAQ);
            Timer::after_millis(sgp30::MEASURE_IAQ_MS).await;
            let readings = sensors.read(started);
            pending_iaq = Some(Sample { t: now_s(), tags: ["CO2", "TVOC"], readings });
        }

        tick = tick.wrapping_add(1);
    }
}
