#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Short,
    Long,
}

pub struct Button {
    sampled_down: bool,
    down: bool,
    changed_ms: u64,
    pressed_ms: u64,
    long_sent: bool,
}

impl Button {
    pub fn new() -> Self {
        Self {
            sampled_down: false,
            down: false,
            changed_ms: 0,
            pressed_ms: 0,
            long_sent: false,
        }
    }

    pub fn sample(&mut self, down: bool, now_ms: u64) -> Option<Press> {
        if self.sampled_down != down {
            self.sampled_down = down;
            self.changed_ms = now_ms;
        }
        if self.down != self.sampled_down && now_ms - self.changed_ms >= 50 {
            self.down = self.sampled_down;
            if self.down {
                self.pressed_ms = self.changed_ms;
                self.long_sent = false;
            } else if !self.long_sent {
                return Some(if self.changed_ms - self.pressed_ms >= 500 {
                    Press::Long
                } else {
                    Press::Short
                });
            }
        }
        if self.down && self.sampled_down && !self.long_sent && now_ms - self.pressed_ms >= 500 {
            self.long_sent = true;
            return Some(Press::Long);
        }
        None
    }
}

pub const OPTIONS: [&str; 3] = ["BOTONS", "PANTALLA", "SISTEMA"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Menu {
    pub selected: usize,
    pub detail: bool,
}

impl Menu {
    pub const HOME: Self = Self { selected: 0, detail: false };

    pub fn input(&mut self, lower: bool, event: Press) {
        match (lower, event) {
            (false, Press::Long) => self.detail = false,
            (true, Press::Long) => self.detail = true,
            (false, Press::Short) if !self.detail => self.selected = (self.selected + OPTIONS.len() - 1) % OPTIONS.len(),
            (true, Press::Short) if !self.detail => self.selected = (self.selected + 1) % OPTIONS.len(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_press_ignores_bounce() {
        let mut button = Button::new();
        for (down, ms) in [(true, 20), (false, 35), (true, 45), (true, 95), (false, 110), (true, 120), (false, 130)] {
            assert_eq!(button.sample(down, ms), None);
        }
        assert_eq!(button.sample(false, 180), Some(Press::Short));
        assert_eq!(button.sample(false, 250), None);
    }

    #[test]
    fn long_press_fires_once() {
        let mut button = Button::new();
        assert_eq!(button.sample(true, 10), None);
        assert_eq!(button.sample(true, 60), None);
        assert_eq!(button.sample(true, 509), None);
        assert_eq!(button.sample(true, 510), Some(Press::Long));
        assert_eq!(button.sample(true, 1000), None);
        assert_eq!(button.sample(false, 1020), None);
        assert_eq!(button.sample(false, 1070), None);
    }

    #[test]
    fn release_at_threshold_is_long() {
        let mut button = Button::new();
        assert_eq!(button.sample(true, 10), None);
        assert_eq!(button.sample(true, 60), None);
        assert_eq!(button.sample(false, 510), None);
        assert_eq!(button.sample(false, 560), Some(Press::Long));
    }

    #[test]
    fn menu_wraps_and_back_preserves_selection() {
        let mut menu = Menu::HOME;
        menu.input(false, Press::Short);
        assert_eq!(menu.selected, 2);
        menu.input(true, Press::Short);
        assert_eq!(menu, Menu::HOME);
        menu.input(true, Press::Short);
        menu.input(true, Press::Long);
        assert_eq!(menu, Menu { selected: 1, detail: true });
        menu.input(true, Press::Short);
        menu.input(false, Press::Long);
        assert_eq!(menu, Menu { selected: 1, detail: false });
    }
}
