//! API sèrie per l'USB del M5 (CH340 → UART0, 115.200 baud).
//!
//! Detecta automàticament el client:
//! - trama Meshtastic (`0x94 0xC3`) → PhoneAPI de Meshtastic, la mateixa que per
//!   Bluetooth (sincronització, missatges, administració local);
//! - trama MeshCore (`<`) → protocol companion de MeshCore.
//!
//! Només respon si la trama és de la xarxa activa. Mentre hi ha un client, la
//! consola deixa d'escriure missatges de diagnòstic (vegeu `src/logging.rs`).
//! Després de 10 minuts sense trames, o amb un `disconnect` de Meshtastic,
//! torna al mode de diagnòstic.

use crate::mailbox::Network;
use crate::serial_frames::{encode, Parser, Protocol};
use std::time::{Duration, Instant};

#[cfg(not(feature = "cardputer-adv"))]
const UART: esp_idf_sys::uart_port_t = 0;

/// Port de la consola: UART0 (CH340) al M5; USB-Serial-JTAG integrat al Cardputer ADV.
mod port {
    #[cfg(not(feature = "cardputer-adv"))]
    use super::UART;

    /// Instal·la el controlador una sola vegada i fa que la consola l'usi.
    #[cfg(not(feature = "cardputer-adv"))]
    pub fn install() -> bool {
        // SAFETY: crides d'ESP-IDF sense punters del Rust; s'instal·la una sola vegada.
        unsafe {
            if !esp_idf_sys::uart_is_driver_installed(UART) {
                let status = esp_idf_sys::uart_driver_install(UART, 2048, 0, 0, std::ptr::null_mut(), 0);
                if status == 0 { esp_idf_sys::esp_vfs_dev_uart_use_driver(UART as i32); }
                status == 0
            } else {
                true
            }
        }
    }

    /// Cardputer ADV: la consola ja va per l'USB-Serial-JTAG (VFS, sense
    /// interrupcions). No s'instal·la el controlador amb interrupcions: a la
    /// primera prova feia saltar el gos guardià d'interrupcions en arrencar.
    /// Només es posa l'entrada en mode no bloquejant.
    #[cfg(feature = "cardputer-adv")]
    pub fn install() -> bool {
        // SAFETY: descriptor 0 (stdin) del VFS; només se'n canvien les opcions.
        unsafe {
            let flags = esp_idf_sys::fcntl(0, esp_idf_sys::F_GETFL as i32);
            flags >= 0 && esp_idf_sys::fcntl(0, esp_idf_sys::F_SETFL as i32, flags | esp_idf_sys::O_NONBLOCK as i32) >= 0
        }
    }

    #[cfg(not(feature = "cardputer-adv"))]
    pub fn write(bytes: &[u8]) {
        // SAFETY: buffer vàlid; amb el controlador instal·lat, l'escriptura és atòmica per crida.
        unsafe { esp_idf_sys::uart_write_bytes(UART, bytes.as_ptr().cast(), bytes.len()) };
    }

    #[cfg(feature = "cardputer-adv")]
    pub fn write(bytes: &[u8]) {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(bytes);
        let _ = out.flush();
    }

    /// Llegeix sense bloquejar. Retorna els bytes llegits.
    #[cfg(not(feature = "cardputer-adv"))]
    pub fn read(buffer: &mut [u8]) -> usize {
        // SAFETY: buffer vàlid; temps d'espera 0 (no bloqueja).
        let count = unsafe { esp_idf_sys::uart_read_bytes(UART, buffer.as_mut_ptr().cast(), buffer.len() as u32, 0) };
        count.max(0) as usize
    }

    #[cfg(feature = "cardputer-adv")]
    pub fn read(buffer: &mut [u8]) -> usize {
        // SAFETY: buffer vàlid; stdin en mode no bloquejant.
        let count = unsafe { esp_idf_sys::read(0, buffer.as_mut_ptr().cast(), buffer.len()) };
        count.max(0) as usize
    }
}
const IDLE: Duration = Duration::from_secs(600);
/// Parts de la sincronització Meshtastic enviades per volta del bucle (115.200 baud).
const CONFIG_PER_POLL: u32 = 4;

pub struct SerialApi {
    parser: Parser,
    client: Option<Protocol>,
    last_frame: Instant,
    config: Option<(u32, u32)>,
    ready: bool,
    /// Línia de text de la consola (mode de diagnòstic) per a l'ordre `gm diag`.
    line: Vec<u8>,
    report: bool,
    switch_test: Option<u32>,
    energy: Option<bool>,
}

impl SerialApi {
    pub fn new() -> Self {
        let ready = port::install();
        log!("GuaitaMesh 2.1 | API sèrie {} | Meshtastic (0x94 0xC3) i MeshCore (<)", if ready { "a punt" } else { "NO disponible" });
        Self { parser: Parser::new(), client: None, last_frame: Instant::now(), config: None, ready,
               line: Vec::new(), report: false, switch_test: None, energy: None }
    }

    /// S'ha demanat l'informe de diagnòstic (`gm diag`)?
    pub fn take_report(&mut self) -> bool {
        std::mem::take(&mut self.report)
    }

    /// Nombre de canvis de xarxa demanats amb `gm prova-xarxa N`.
    pub fn take_switch_test(&mut self) -> Option<u32> {
        self.switch_test.take()
    }

    /// `gm energia estalvi` (`true`) o `gm energia maxima` (`false`).
    pub fn take_energy(&mut self) -> Option<bool> {
        self.energy.take()
    }

    pub fn active(&self) -> bool {
        self.client.is_some()
    }

    fn write(&self, protocol: Protocol, payload: &[u8]) {
        if let Some(frame) = encode(protocol, payload) {
            port::write(&frame);
        }
    }

    fn start(&mut self, protocol: Protocol) {
        if self.client == Some(protocol) { return; }
        log!("GuaitaMesh 2.1 | client sèrie {:?}: la consola de diagnòstic queda en silenci", protocol);
        crate::logging::set_enabled(false);
        self.client = Some(protocol);
        if protocol == Protocol::Meshtastic { crate::thinknode_m5_mt::set_serial(true); }
    }

    fn end(&mut self, reason: &str) {
        let Some(protocol) = self.client.take() else { return };
        match protocol {
            Protocol::Meshtastic => crate::thinknode_m5_mt::set_serial(false),
            Protocol::MeshCore => crate::thinknode_m5_meshcore::serial_disconnect(),
        }
        self.config = None;
        crate::logging::set_enabled(true);
        log!("GuaitaMesh 2.1 | client sèrie {protocol:?} desconnectat ({reason}): torna la consola de diagnòstic");
    }

    /// Crida-ho a cada volta del bucle principal.
    pub fn poll(&mut self, active: Network, node: u32) {
        if !self.ready { return; }
        let mut buffer = [0u8; 256];
        loop {
            let count = port::read(&mut buffer);
            if count == 0 { break; }
            for byte in &buffer[..count] {
                if self.client.is_none() {
                    // Ordres de text del mode de diagnòstic (no interfereixen amb les trames binàries).
                    match *byte {
                        b'\r' | b'\n' => {
                            let text = String::from_utf8_lossy(&self.line).trim().to_ascii_lowercase();
                            if text == "gm diag" || text == "gm diagnostic" { self.report = true; }
                            if let Some(count) = text.strip_prefix("gm prova-xarxa") {
                                // Prova de canvis de xarxa repetits (1–500), sense emetre res.
                                self.switch_test = count.trim().parse::<u32>().ok().filter(|n| (1..=500).contains(n));
                            }
                            match text.as_str() {
                                "gm energia estalvi" => self.energy = Some(true),
                                "gm energia maxima" | "gm energia màxima" => self.energy = Some(false),
                                _ => {}
                            }
                            self.line.clear();
                        }
                        0x20..=0x7e if self.line.len() < 32 => self.line.push(*byte),
                        _ => self.line.clear(),
                    }
                }
                let Some(frame) = self.parser.push(*byte) else { continue };
                let matches = matches!((frame.protocol, active),
                    (Protocol::Meshtastic, Network::Meshtastic) | (Protocol::MeshCore, Network::MeshCore));
                if !matches {
                    // Client de l'altra xarxa: no es respon (cal canviar de xarxa al dispositiu).
                    continue;
                }
                self.last_frame = Instant::now();
                self.start(frame.protocol);
                match frame.protocol {
                    Protocol::Meshtastic => {
                        if let Some(nonce) = crate::meshtastic::phone_sync::request_nonce(&frame.payload) {
                            self.config = Some((nonce, 0));
                        } else if crate::meshtastic::phone_api::parse_to_radio(&frame.payload)
                            == Some(crate::meshtastic::phone_api::ToRadio::Disconnect) {
                            self.end("disconnect");
                        } else {
                            crate::thinknode_m5_mt::serial_to_radio(&frame.payload, node);
                        }
                    }
                    Protocol::MeshCore => {
                        let reply = crate::thinknode_m5_meshcore::serial_command(&frame.payload);
                        if !reply.is_empty() { self.write(Protocol::MeshCore, &reply); }
                        while let Some(contact) = crate::thinknode_m5_meshcore::serial_contact_next() {
                            self.write(Protocol::MeshCore, &contact);
                        }
                    }
                }
            }
        }
        match self.client {
            Some(Protocol::Meshtastic) if active == Network::Meshtastic => {
                for _ in 0..CONFIG_PER_POLL {
                    let Some((nonce, index)) = self.config else { break };
                    match crate::thinknode_m5_owner::snapshot(node, nonce, index) {
                        Some(part) => {
                            self.write(Protocol::Meshtastic, &part);
                            self.config = Some((nonce, index + 1));
                        }
                        None => self.config = None,
                    }
                }
                while let Some(frame) = crate::thinknode_m5_mt::serial_from_radio() {
                    self.write(Protocol::Meshtastic, &frame);
                }
            }
            Some(Protocol::MeshCore) if active == Network::MeshCore => {
                while let Some(push) = crate::thinknode_m5_meshcore::serial_push_next() {
                    self.write(Protocol::MeshCore, &push);
                }
            }
            Some(_) => self.end("canvi de xarxa"),
            None => {}
        }
        if self.client.is_some() && self.last_frame.elapsed() >= IDLE {
            self.end("10 minuts sense trames");
        }
        if self.parser.busy() && self.last_frame.elapsed() >= Duration::from_secs(5) && self.client.is_none() {
            self.parser.reset();
        }
    }
}
