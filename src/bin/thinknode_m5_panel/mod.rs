use esp_idf_hal::{
    delay::{FreeRtos, TickType},
    gpio::{AnyInputPin, AnyOutputPin, Gpio0, PinDriver, Input, Output, OutputPin},
    peripheral::Peripheral,
    i2c::I2cDriver,
    spi::{config::Config, SpiDeviceDriver, SpiDriver, SpiDriverConfig},
    units::Hertz,
};
use std::time::{Duration, Instant};

pub const WIDTH: usize = 200;
pub const HEIGHT: usize = 200;
const PCA9557: u8 = 0x18;

pub type DiagnosticResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn wait_panel(busy: impl Fn() -> bool) -> DiagnosticResult {
    let start = Instant::now();
    while busy() {
        if start.elapsed() >= Duration::from_secs(8) {
            return Err("temps d'espera de BUSY exhaurit".into());
        }
        FreeRtos::delay_ms(10);
    }
    Ok(())
}

pub fn enable_panel_supply(i2c: &mut I2cDriver<'_>) -> DiagnosticResult {
    const OUTPUT: u8 = 0x01;
    const CONFIG: u8 = 0x03;
    const SUPPLY: u8 = 1 << 4;
    let timeout = TickType::new_millis(100).ticks();
    let mut previous = [0];
    i2c.write_read(PCA9557, &[OUTPUT], &mut previous, timeout)?;
    i2c.write(PCA9557, &[OUTPUT, previous[0] | SUPPLY], timeout)?;
    i2c.write_read(PCA9557, &[CONFIG], &mut previous, timeout)?;
    i2c.write(PCA9557, &[CONFIG, previous[0] & !SUPPLY], timeout)?;
    FreeRtos::delay_ms(30);
    Ok(())
}

/// Llum de la pantalla: IO5 del PCA9557 (`PCA_PIN_EINK_EN`, «really just
/// backlight power» a la variant oficial). La intensitat la regula la roda
/// del M5 per maquinari; el firmware només n'activa o en talla l'alimentació.
pub fn set_backlight(i2c: &mut I2cDriver<'_>, on: bool) -> DiagnosticResult {
    const OUTPUT: u8 = 0x01;
    const CONFIG: u8 = 0x03;
    const LIGHT: u8 = 1 << 5;
    let timeout = TickType::new_millis(100).ticks();
    let mut value = [0];
    i2c.write_read(PCA9557, &[OUTPUT], &mut value, timeout)?;
    let next = if on { value[0] | LIGHT } else { value[0] & !LIGHT };
    i2c.write(PCA9557, &[OUTPUT, next], timeout)?;
    i2c.write_read(PCA9557, &[CONFIG], &mut value, timeout)?;
    if value[0] & LIGHT != 0 {
        i2c.write(PCA9557, &[CONFIG, value[0] & !LIGHT], timeout)?;
    }
    Ok(())
}

pub struct Panel<'d> {
    dc: PinDriver<'d, AnyOutputPin, Output>,
    reset: PinDriver<'d, AnyOutputPin, Output>,
    busy: PinDriver<'d, AnyInputPin, Input>,
    spi: SpiDeviceDriver<'d, SpiDriver<'d>>,
}

impl<'d> Panel<'d> {
    pub fn new(
        spi: impl Peripheral<P = esp_idf_hal::spi::SPI2> + 'd,
        sck: impl Peripheral<P = impl OutputPin> + 'd,
        mosi: impl Peripheral<P = impl OutputPin> + 'd,
        cs: impl Peripheral<P = impl OutputPin> + 'd,
        dc: impl Peripheral<P = AnyOutputPin> + 'd,
        reset: impl Peripheral<P = AnyOutputPin> + 'd,
        busy: impl Peripheral<P = AnyInputPin> + 'd,
    ) -> DiagnosticResult<Self> {
        let mut panel = Self {
            dc: PinDriver::output(dc)?,
            reset: PinDriver::output(reset)?,
            busy: PinDriver::input(busy)?,
            spi: SpiDeviceDriver::new_single(
                spi, sck, mosi, Option::<Gpio0>::None, Some(cs),
                &SpiDriverConfig::new(),
                &Config::new().baudrate(Hertz(4_000_000)).write_only(true),
            )?,
        };
        panel.reset.set_low()?;
        FreeRtos::delay_ms(10);
        panel.reset.set_high()?;
        FreeRtos::delay_ms(20);
        wait_panel(|| panel.busy())?;
        panel.command(0x12, &[])?;
        FreeRtos::delay_ms(20);
        wait_panel(|| panel.busy())?;

        panel.command(0x01, &[199, 0, 0])?; // Driver output control.
        panel.command(0x11, &[0x03])?; // Increment X and Y.
        panel.command(0x44, &[0, 24])?;
        panel.command(0x45, &[0, 0, 199, 0])?;
        panel.command(0x3c, &[0x05])?; // Border waveform.
        panel.command(0x18, &[0x80])?; // Internal temperature sensor.
        Ok(panel)
    }

    fn command(&mut self, command: u8, data: &[u8]) -> DiagnosticResult {
        self.dc.set_low()?;
        self.spi.write(&[command])?;
        if !data.is_empty() {
            self.dc.set_high()?;
            self.spi.write(data)?;
        }
        Ok(())
    }

    fn plane(&mut self, register: u8, pixels: &[u8]) -> DiagnosticResult {
        self.command(0x4e, &[0])?;
        self.command(0x4f, &[0, 0])?;
        self.command(register, pixels)
    }

    pub fn start_refresh(&mut self, pixels: &[u8], previous: Option<&[u8]>) -> DiagnosticResult {
        self.plane(0x24, pixels)?;
        self.plane(0x26, previous.unwrap_or(pixels))?;
        self.command(0x22, &[if previous.is_some() { 0xff } else { 0xf7 }])?;
        self.command(0x20, &[])
    }

    pub fn busy(&self) -> bool {
        self.busy.is_high()
    }

    #[allow(dead_code)]
    pub fn finish_single_refresh(&mut self) -> DiagnosticResult {
        FreeRtos::delay_ms(1500);
        wait_panel(|| self.busy())?;
        self.command(0x10, &[0x01])
    }
}
