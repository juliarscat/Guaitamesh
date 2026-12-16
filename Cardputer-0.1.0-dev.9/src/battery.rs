//! Estimació de bateria del ThinkNode M5 (lògica pura, provable al PC).
//!
//! Maquinari, segons `variants/esp32s3/ELECROW-ThinkNode-M5/variant.h` de
//! Meshtastic (`1fb4262`): divisor 1:2 cap al GPIO8 (ADC1 canal 7),
//! `ADC_MULTIPLIER 2.0`, i detecció d'alimentació externa al GPIO12.
//! La corba de tensió en circuit obert (OCV) és la mateixa que fa servir el
//! firmware oficial per a aquesta placa: 4.200 mV (100 %) … 3.300 mV (0 %),
//! en passos del 10 %.
//!
//! El percentatge és una **estimació** a partir de la tensió. Mentre el USB
//! està connectat la tensió de càrrega no és representativa, i per això no es
//! dona cap percentatge en aquell estat. Pendent de calibrar amb el M5 real.

/// Corba OCV oficial del ThinkNode M5 (mV), de 100 % a 0 %.
pub const OCV_MV: [u16; 11] = [4200, 4077, 4028, 3946, 3873, 3807, 3734, 3652, 3562, 3464, 3300];
/// Multiplicador del divisor resistiu.
pub const DIVIDER: u32 = 2;
/// Per sota d'aquesta tensió la lectura no és plausible (bateria absent o error).
const PLAUSIBLE_MIN_MV: u16 = 2500;
const PLAUSIBLE_MAX_MV: u16 = 4500;
pub const LOW_PERCENT: u8 = 15;
pub const CRITICAL_PERCENT: u8 = 5;

/// Estat que es mostra a la pantalla i s'informa a les apps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Battery {
    /// No hi ha cap lectura plausible: no s'inventa cap valor.
    Unknown,
    /// Alimentació externa (USB) present. `mv` és la tensió mesurada.
    External { mv: u16 },
    /// Funcionant amb bateria.
    Discharging { mv: u16, percent: u8 },
}

impl Battery {
    pub fn percent(self) -> Option<u8> {
        match self {
            Self::Discharging { percent, .. } => Some(percent),
            _ => None,
        }
    }

    pub fn low(self) -> bool {
        self.percent().is_some_and(|percent| percent <= LOW_PERCENT)
    }

    pub fn critical(self) -> bool {
        self.percent().is_some_and(|percent| percent <= CRITICAL_PERCENT)
    }

    /// Nivell de bateria de Meshtastic (`DeviceMetrics.battery_level`):
    /// 0–100, o 101 quan funciona amb alimentació externa.
    pub fn meshtastic_level(self) -> Option<u32> {
        match self {
            Self::Unknown => None,
            Self::External { .. } => Some(101),
            Self::Discharging { percent, .. } => Some(u32::from(percent)),
        }
    }

    pub fn millivolts(self) -> Option<u16> {
        match self {
            Self::Unknown => None,
            Self::External { mv } | Self::Discharging { mv, .. } => Some(mv),
        }
    }

    /// Text curt per a l'E-Ink (només caràcters del tipus de lletra propi).
    pub fn label(self) -> String {
        match self {
            Self::Unknown => "BAT --".into(),
            Self::External { .. } => "USB".into(),
            Self::Discharging { percent, .. } => format!("BAT {percent}%"),
        }
    }
}

/// Converteix la tensió de bateria (mV) en percentatge amb la corba OCV.
pub fn percent_from_mv(mv: u16) -> u8 {
    if mv >= OCV_MV[0] {
        return 100;
    }
    if mv <= OCV_MV[OCV_MV.len() - 1] {
        return 0;
    }
    for step in 0..OCV_MV.len() - 1 {
        let (high, low) = (OCV_MV[step], OCV_MV[step + 1]);
        if mv <= high && mv > low {
            let base = 100 - 10 * step as u32;
            let fraction = u32::from(mv - low) * 10 / u32::from(high - low);
            return (base - 10 + fraction) as u8;
        }
    }
    0
}

/// Classifica una lectura ja filtrada. `adc_mv` és la tensió al pin (abans del
/// divisor); `external` indica alimentació USB al GPIO12.
pub fn classify(adc_mv: Option<u16>, external: bool) -> Battery {
    let mv = adc_mv.map(|mv| (u32::from(mv) * DIVIDER).min(u32::from(u16::MAX)) as u16);
    match mv {
        Some(mv) if (PLAUSIBLE_MIN_MV..=PLAUSIBLE_MAX_MV).contains(&mv) => {
            if external {
                Battery::External { mv }
            } else {
                Battery::Discharging { mv, percent: percent_from_mv(mv) }
            }
        }
        // Sense bateria plausible però amb USB: alimentat, sense dades de bateria.
        _ if external => Battery::External { mv: 0 },
        _ => Battery::Unknown,
    }
}

/// Filtre de mitjana mòbil exponencial per evitar salts de lectura de l'ADC.
#[derive(Default)]
pub struct Filter {
    value: Option<u32>,
}

impl Filter {
    pub const fn new() -> Self {
        Self { value: None }
    }

    /// Afegeix una mostra (mV al pin) i retorna el valor filtrat.
    pub fn push(&mut self, sample_mv: u16) -> u16 {
        let sample = u32::from(sample_mv) * 16;
        let value = match self.value {
            None => sample,
            // Pes 1/4 per a la mostra nova.
            Some(previous) => previous - previous / 4 + sample / 4,
        };
        self.value = Some(value);
        (value / 16) as u16
    }

    pub fn reset(&mut self) {
        self.value = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocv_curve_edges_and_interpolation() {
        assert_eq!(percent_from_mv(4300), 100);
        assert_eq!(percent_from_mv(4200), 100);
        assert_eq!(percent_from_mv(4077), 90);
        assert_eq!(percent_from_mv(3300), 0);
        assert_eq!(percent_from_mv(3000), 0);
        // A mig camí entre 3.873 (60 %) i 3.807 (50 %).
        assert_eq!(percent_from_mv(3840), 55);
        // Monotonia en tot el rang.
        let mut last = 0;
        for mv in 3300..=4200 {
            let percent = percent_from_mv(mv);
            assert!(percent >= last, "{mv} mV");
            last = percent;
        }
    }

    #[test]
    fn classification_never_invents_values() {
        assert_eq!(classify(None, false), Battery::Unknown);
        assert_eq!(classify(Some(100), false), Battery::Unknown);
        assert_eq!(classify(Some(100), true), Battery::External { mv: 0 });
        assert_eq!(classify(Some(2000), true), Battery::External { mv: 4000 });
        let battery = classify(Some(1940), false);
        assert_eq!(battery, Battery::Discharging { mv: 3880, percent: 60 });
        assert_eq!(battery.label(), "BAT 60%");
        assert_eq!(battery.meshtastic_level(), Some(60));
        assert_eq!(Battery::External { mv: 4100 }.meshtastic_level(), Some(101));
        assert!(classify(Some(1660), false).critical());
        assert_eq!(classify(Some(1800), false).percent(), Some(24));
        assert!(classify(Some(1750), false).low());
        assert!(!classify(Some(1750), true).low());
    }

    #[test]
    fn filter_smooths_spikes() {
        let mut filter = Filter::new();
        assert_eq!(filter.push(2000), 2000);
        let spiked = filter.push(1000);
        assert!(spiked > 1700 && spiked < 2000);
        for _ in 0..40 {
            filter.push(1000);
        }
        assert!(filter.push(1000) <= 1001);
    }
}
