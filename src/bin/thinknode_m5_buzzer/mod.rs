use esp_idf_hal::ledc::LedcDriver;
use esp_idf_sys::EspError;
use std::time::{Duration, Instant};

pub struct Buzzer<'d> {
    pwm: LedcDriver<'d>,
    last_start: Option<Instant>,
    playing: bool,
}

impl<'d> Buzzer<'d> {
    pub fn new(mut pwm: LedcDriver<'d>) -> Result<Self, EspError> {
        pwm.set_duty(0)?;
        Ok(Self { pwm, last_start: None, playing: false })
    }

    pub fn notify(&mut self, now: Instant) -> Result<bool, EspError> {
        if self.last_start.is_some_and(|start| now.duration_since(start) < Duration::from_secs(2)) {
            return Ok(false);
        }
        self.pwm.set_duty(self.pwm.get_max_duty() / 2)?;
        self.last_start = Some(now);
        self.playing = true;
        Ok(true)
    }

    pub fn tick(&mut self, now: Instant) -> Result<(), EspError> {
        if self.last_start.is_some_and(|start| now.duration_since(start) >= Duration::from_millis(70)) {
            self.stop()?;
        }
        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), EspError> {
        if self.playing {
            self.pwm.set_duty(0)?;
            self.playing = false;
        }
        Ok(())
    }
}
