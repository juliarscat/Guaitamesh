//! Interfície E-Ink de GuaitaMesh 2.0 (lògica pura: es prova i es dibuixa al PC).
//!
//! Navegació comuna amb els dos botons:
//!
//! | Gest | Acció |
//! |---|---|
//! | ▲ curt | anterior |
//! | ▼ curt | següent |
//! | ▼ llarg | acceptar / obrir |
//! | ▲ llarg | enrere (a l'inici: canvi ràpid de xarxa) |
//! | ▲+▼ 2 s | bloquejar o desbloquejar els botons |
//!
//! Les accions amb efectes (canviar de xarxa, emetre un missatge, oblidar
//! vincles) sempre passen per una pantalla de confirmació.

use crate::battery::Battery;
use crate::mailbox::{Delivery, Direction, Message, Network, Protection, TimeSource};
use crate::thinknode_m5_graphics::{
    battery_icon, draw_text, fonts::{LARGE, MEDIUM, SMALL}, rectangle, text_width, triangle, GpsView,
};

/// ThinkNode M5: E-Ink de 200 × 200. Cardputer ADV: TFT de 240 × 135 amb teclat.
#[cfg(not(feature = "cardputer-adv"))]
pub const WIDTH: usize = 200;
#[cfg(not(feature = "cardputer-adv"))]
pub const HEIGHT: usize = 200;
#[cfg(feature = "cardputer-adv")]
pub const WIDTH: usize = 240;
#[cfg(feature = "cardputer-adv")]
pub const HEIGHT: usize = 135;
/// Lletra del cos: 7×13 (abans 6×10, massa petita a l'E-Ink). 27 caràcters per línia.
const COLUMNS: usize = WIDTH / 7 - 1;
#[cfg(not(feature = "cardputer-adv"))]
const BODY_TOP: usize = 22;
#[cfg(feature = "cardputer-adv")]
const BODY_TOP: usize = 21;
#[cfg(not(feature = "cardputer-adv"))]
const ROW: usize = 15;
#[cfg(feature = "cardputer-adv")]
const ROW: usize = 14;
/// Al Cardputer el peu és d'una sola línia: el teclat no necessita la llegenda dels dos botons.
#[cfg(not(feature = "cardputer-adv"))]
const FOOTER_TOP: usize = 176;
#[cfg(feature = "cardputer-adv")]
const FOOTER_TOP: usize = HEIGHT - 12;
const LIST_ROWS: usize = (FOOTER_TOP - BODY_TOP) / ROW;
/// Hi ha teclat per escriure text lliure (Cardputer ADV).
pub const CAN_TYPE: bool = cfg!(feature = "cardputer-adv");
/// Índex de «text lliure» a les llistes de missatges ràpids, després dels predefinits.
const FREE: usize = QUICK.len();
/// Mida màxima del text lliure en bytes: hi cap a Meshtastic i a MeshCore (160 amb el nom).
pub const MAX_FREE: usize = 140;

/// Missatges ràpids inicials. S'enviaran tal com estan escrits.
pub const QUICK: [&str; 13] = [
    "Estic bé.", "He arribat.", "Rebut.", "Gràcies.", "Bon dia!", "Bona nit!", "On ets?",
    "Estic de camí.", "Necessito ajuda.", "Truca'm quan puguis.", "Enviaré la meva posició.",
    "Sense novetats.", "Fins ara!",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    UpShort,
    DownShort,
    UpLong,
    DownLong,
    /// Caràcter escrit amb el teclat (Cardputer ADV).
    Char(char),
    /// Esborra el darrer caràcter (Cardputer ADV).
    Backspace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ble {
    Off,
    Waiting,
    Connected,
}

#[derive(Clone, Debug, Default)]
pub struct GpsInfo {
    pub enabled: bool,
    pub view: Option<GpsView>,
    pub position: Option<(i32, i32, i32, u8)>,
    /// Interval de lectura (0 = continu).
    pub update_secs: u32,
    /// Distància mínima de la posició intel·ligent de Meshtastic (`None` = desactivada).
    pub smart_m: Option<u32>,
}

/// Tot el que la interfície mostra. El firmware l'omple amb dades reals.
#[derive(Clone, Debug)]
pub struct Status {
    pub network: Network,
    pub ble: Ble,
    pub pin: u32,
    pub battery: Battery,
    pub gps: GpsInfo,
    /// Hora UTC i d'on ve. `None` si no hi ha cap hora fiable.
    pub time: Option<(u32, TimeSource)>,
    pub unread: usize,
    pub messages: usize,
    pub peers: usize,
    pub radio: String,
    pub tx_dbm: i8,
    pub duty_used_ms: u32,
    pub duty_budget_ms: u32,
    pub channels: Vec<(u8, String)>,
    pub version: &'static str,
    pub uptime_s: u32,
    pub boots: u32,
    pub heap_internal: u32,
    pub psram: u32,
    pub storage_kb: (u32, u32),
    pub rx_frames: u32,
    pub fingerprint: Option<[u8; 4]>,
    pub buzzer: bool,
    pub mode: Mode,
    /// Client d'API connectat per USB (nom de la xarxa), si n'hi ha.
    pub usb: Option<&'static str>,
    pub light: Light,
}

/// Llum de la pantalla. La intensitat la regula la roda del M5 (maquinari).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Light {
    Off = 0,
    /// S'encén 15 s després de prémer qualsevol botó.
    Temporary = 1,
    Always = 2,
}

impl Light {
    pub const ALL: [Light; 3] = [Light::Off, Light::Temporary, Light::Always];

    pub fn from_u8(value: u8) -> Self {
        match value { 0 => Self::Off, 2 => Self::Always, _ => Self::Temporary }
    }

    pub fn label(self) -> &'static str {
        match self { Self::Off => "Apagada", Self::Temporary => "15 s amb cada botó", Self::Always => "Sempre encesa" }
    }
}

/// Mode de funcionament, independent de la xarxa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Mode {
    /// Companion i ús autònom, amb avisos.
    Normal = 0,
    /// Com el normal, sense cap so.
    Silent = 1,
    /// Sense cap emissió LoRa: ni missatges, ni ACK, ni anuncis, ni posicions.
    ReceiveOnly = 2,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Normal, Mode::Silent, Mode::ReceiveOnly];

    pub fn from_u8(value: u8) -> Self {
        match value { 1 => Self::Silent, 2 => Self::ReceiveOnly, _ => Self::Normal }
    }

    pub fn label(self) -> &'static str {
        match self { Self::Normal => "Normal", Self::Silent => "Silenciós", Self::ReceiveOnly => "Només recepció" }
    }

    pub fn transmits(self) -> bool {
        self != Self::ReceiveOnly
    }

    pub fn sounds(self) -> bool {
        self == Self::Normal
    }
}

/// Node (Meshtastic) o contacte (MeshCore) per a la pantalla. Només hi ha
/// dades que el protocol ha donat; la resta queda com a desconeguda.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Peer {
    pub id: u32,
    pub name: String,
    pub short: String,
    /// Hora UTC de l'última activitat, si se sap.
    pub last_heard: Option<u32>,
    pub hops: Option<u8>,
    pub snr: Option<i8>,
    pub favourite: bool,
    pub kind: String,
    /// Es pot enviar un directe protegit (clau PKI coneguda o contacte MeshCore).
    pub can_direct: bool,
    pub security: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    SwitchNetwork(Network),
    SetRadioProfile(usize),
    Advert,
    AddCommunityChannel(usize),
    SendQuick { network: Network, channel: u8, text: String },
    SetGps(bool),
    MarkRead((Network, Direction, u32, u32)),
    ForgetBonds,
    SetBuzzer(bool),
    /// La interfície necessita la llista de missatges de la xarxa activa.
    LoadInbox,
    /// La interfície necessita la llista de nodes o contactes.
    LoadPeers,
    SendDirect { network: Network, peer: u32, text: String },
    SetMode(Mode),
    SetLight(Light),
    /// Esborra l'historial de la bústia d'una xarxa (es conserven els preferits).
    ClearInbox(Network),
    /// Contrasenya escrita per a la còpia xifrada de la microSD (Cardputer ADV).
    Passphrase(String),
    /// S'ha descartat la contrasenya: no es fa ni es recupera la còpia.
    PassphraseSkipped,
    /// Activa o apaga el Bluetooth (l'app és opcional). Cal reiniciar.
    SetBluetooth(bool),
    /// Hora posada a mà (UTC).
    SetClock(u32),
    /// Crea o edita un canal des de la gestió de canals (`hex: None` = clau
    /// aleatòria de 16 bytes; nom buit = conserva l'actual de la ranura).
    SaveChannel { network: Network, index: u8, name: String, hex: Option<String> },
}

/// A qui va el text lliure que s'escriu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ComposeFor {
    Channel,
    Direct(usize),
    /// Resposta a un missatge de canal (índex del canal).
    ReplyChannel(u8),
    /// Resposta directa a un node o contacte (identificador).
    ReplyDirect(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry { Inbox, Quick, Peers, Canals, Network, Gps, Mode, Light, Radio, Battery, Stats, Bluetooth, Sound, System, Credits }

const MENU: [Entry; 15] = [
    Entry::Inbox, Entry::Quick, Entry::Peers, Entry::Canals, Entry::Network, Entry::Gps, Entry::Mode, Entry::Light,
    Entry::Radio, Entry::Battery, Entry::Stats, Entry::Bluetooth, Entry::Sound, Entry::System, Entry::Credits,
];

fn entry_label(entry: Entry, network: Network) -> &'static str {
    match entry {
        Entry::Inbox => "Bústia",
        Entry::Quick => "Missatges ràpids",
        Entry::Peers => match network { Network::Meshtastic => "Nodes", Network::MeshCore => "Contactes" },
        Entry::Canals => "Canals",
        Entry::Network => "Xarxa",
        Entry::Gps => "GPS",
        Entry::Mode => "Mode",
        Entry::Light => "Llum de pantalla",
        Entry::Radio => "Ràdio",
        Entry::Battery => "Bateria",
        Entry::Stats => "Estadístiques",
        Entry::Bluetooth => "Bluetooth",
        Entry::Sound => "So",
        Entry::System => "Sistema",
        Entry::Credits => "Crèdits",
    }
}

fn menu_index(entry: Entry) -> usize {
    MENU.iter().position(|candidate| *candidate == entry).unwrap_or(0)
}

#[derive(Clone, Debug, PartialEq)]
enum Screen {
    Home,
    Menu(usize),
    Inbox(usize),
    Read(usize, usize),
    Quick(usize),
    QuickTarget(usize, usize),
    QuickConfirm(usize, u8),
    Network(bool),
    Gps,
    Radio,
    RadioProfiles(usize),
    Battery,
    /// `true`: confirmació per esborrar l'historial.
    Stats(bool),
    Bluetooth(bool),
    Sound,
    System,
    Credits,
    Peers(usize),
    Peer(usize),
    DirectQuick(usize, usize),
    DirectConfirm(usize, usize),
    Mode(usize),
    Light(usize),
    /// Escriure text lliure amb el teclat.
    Compose(ComposeFor),
    /// Contrasenya de la còpia de la microSD (`true`: se'n crea una de nova).
    Passphrase(bool),
    /// Opcions de Bluetooth: 0 = activar/apagar (app opcional), 1 = oblidar vincles.
    BtMenu(usize),
    /// Confirmació d'una resposta directa (identificador del destinatari).
    ReplyConfirm(u32),
    /// Posar l'hora a mà amb el teclat (Cardputer, sense rellotge de bateria).
    SetClock,
    /// Gestió de canals: ranura seleccionada.
    Canals(usize),
    /// Editor del nom del canal (teclat); la ranura es conserva per si cal tornar.
    CanalNom(usize),
    /// Triana de clau: aleatòria o manual en hex.
    CanalClau(usize),
    /// Clau manual escrita en hex amb el teclat.
    CanalHex(usize),
    /// Nivell de canals de la bústia: un canal (o els directes) per fila.
    InboxCanals(usize),
}

pub struct Ui {
    screen: Screen,
    pub locked: bool,
    inbox: Vec<Message>,
    /// La bústia sencera, sense filtrar: el nivell de canals n'treu les files.
    inbox_all: Vec<Message>,
    peers: Vec<Peer>,
    /// Missatge temporal (confirmacions) i fins quan es mostra.
    notice: Option<(String, u64)>,
    /// Text lliure en curs.
    custom: String,
    /// Contrasenya en curs (mai no es mostra ni es desa aquí).
    secret: String,
    /// Nom del canal en edició i xarxa a la qui pertany.
    canal_name: String,
    canal_network: Network,
    /// Clau manual en hex, en curs.
    canal_hex: String,
    /// Fila de canals oberta recentment (per tornar-hi des dels missatges).
    canal_row: usize,
}

impl Default for Ui {
    fn default() -> Self {
        Self::new()
    }
}

impl Ui {
    pub fn new() -> Self {
        Self { screen: Screen::Home, locked: false, inbox: Vec::new(), inbox_all: Vec::new(), peers: Vec::new(),
               notice: None, custom: String::new(), secret: String::new(), canal_name: String::new(),
               canal_network: Network::MeshCore, canal_hex: String::new(), canal_row: 0 }
    }

    /// La pantalla actual espera text: el teclat envia caràcters, no fletxes.
    pub fn wants_text(&self) -> bool {
        matches!(self.screen, Screen::Compose(_) | Screen::Passphrase(_) | Screen::SetClock
            | Screen::CanalNom(_) | Screen::CanalHex(_))
    }

    /// Demana la contrasenya de la còpia de la microSD (`set`: crear-ne una de nova).
    pub fn ask_passphrase(&mut self, set: bool) {
        self.secret.clear();
        self.screen = Screen::Passphrase(set);
    }

    fn quick_count() -> usize {
        QUICK.len() + usize::from(CAN_TYPE)
    }

    fn quick_items() -> Vec<&'static str> {
        let mut items: Vec<&'static str> = QUICK.to_vec();
        if CAN_TYPE { items.push("Escriu un text..."); }
        items
    }

    /// Text que s'enviarà: un dels predefinits o el text lliure.
    fn quick_text(&self, quick: usize) -> String {
        QUICK.get(quick).map_or_else(|| self.custom.trim().to_string(), |text| text.to_string())
    }

    fn type_key(&mut self, key: Key) -> Option<Action> {
        match (self.screen.clone(), key) {
            (Screen::Compose(_), Key::Char(c)) => {
                if self.custom.len() + c.len_utf8() <= MAX_FREE && !c.is_control() { self.custom.push(c); }
            }
            (Screen::Compose(_), Key::Backspace) => { self.custom.pop(); }
            (Screen::Compose(target), Key::DownLong) => {
                if self.custom.trim().is_empty() {
                    self.notice = Some(("Escriu algun text".into(), u64::MAX));
                } else {
                    self.screen = match target {
                        ComposeFor::Channel => Screen::QuickTarget(FREE, 0),
                        ComposeFor::Direct(peer) => Screen::DirectConfirm(peer, FREE),
                        ComposeFor::ReplyChannel(channel) => Screen::QuickConfirm(FREE, channel),
                        ComposeFor::ReplyDirect(peer) => Screen::ReplyConfirm(peer),
                    };
                }
            }
            (Screen::Compose(target), Key::UpLong) => {
                self.screen = match target {
                    ComposeFor::Channel => Screen::Quick(FREE),
                    ComposeFor::Direct(peer) => Screen::DirectQuick(peer, FREE),
                    ComposeFor::ReplyChannel(_) | ComposeFor::ReplyDirect(_) => Screen::Inbox(0),
                };
            }
            (Screen::SetClock, Key::Char(c)) => {
                if self.custom.len() < 16 && (c.is_ascii_digit() || matches!(c, '-' | ':' | ' ' | '/')) { self.custom.push(c); }
            }
            (Screen::SetClock, Key::Backspace) => { self.custom.pop(); }
            (Screen::SetClock, Key::DownLong) => match parse_local_time(&self.custom) {
                Some(epoch) => {
                    self.custom.clear();
                    self.screen = Screen::Home;
                    return Some(Action::SetClock(epoch));
                }
                None => self.notice = Some(("Format: 2026-12-16 08:30".into(), u64::MAX)),
            },
            (Screen::SetClock, Key::UpLong) => {
                self.custom.clear();
                self.screen = Screen::System;
            }
            (Screen::CanalNom(_), Key::Char(c)) => {
                if self.canal_name.len() < 32 && !c.is_control() { self.canal_name.push(c); }
            }
            (Screen::CanalNom(_), Key::Backspace) => { self.canal_name.pop(); }
            (Screen::CanalNom(index), Key::DownLong) => self.screen = Screen::CanalClau(index),
            (Screen::CanalNom(index), Key::UpLong) => {
                self.canal_name.clear();
                self.screen = Screen::Canals(index);
            }
            (Screen::CanalHex(_), Key::Char(c)) => {
                if self.canal_hex.len() < 64 && c.is_ascii_hexdigit() { self.canal_hex.push(c.to_ascii_lowercase()); }
            }
            (Screen::CanalHex(_), Key::Backspace) => { self.canal_hex.pop(); }
            (Screen::CanalHex(index), Key::DownLong) => {
                let hex = std::mem::take(&mut self.canal_hex);
                let valid = match self.canal_network {
                    Network::MeshCore => hex.len() == 32,
                    Network::Meshtastic => matches!(hex.len(), 2 | 32 | 64),
                };
                if !valid {
                    self.notice = Some((match self.canal_network {
                        Network::MeshCore => "MeshCore vol 32 nibles (16 bytes)".to_string(),
                        Network::Meshtastic => "Meshtastic vol 2, 32 o 64 nibles".to_string(),
                    }, u64::MAX));
                } else {
                    let name = std::mem::take(&mut self.canal_name);
                    self.screen = Screen::Canals(index);
                    return Some(Action::SaveChannel { network: self.canal_network, index: index as u8, name, hex: Some(hex) });
                }
            }
            (Screen::CanalHex(index), Key::UpLong) => {
                self.canal_hex.clear();
                self.screen = Screen::CanalClau(index);
            }
            (Screen::Passphrase(_), Key::Char(c)) => {
                if self.secret.len() < 64 && !c.is_control() { self.secret.push(c); }
            }
            (Screen::Passphrase(_), Key::Backspace) => { self.secret.pop(); }
            (Screen::Passphrase(_), Key::DownLong) => {
                if self.secret.chars().count() < 6 {
                    self.notice = Some(("Mínim 6 caràcters".into(), u64::MAX));
                } else {
                    self.screen = Screen::Home;
                    return Some(Action::Passphrase(std::mem::take(&mut self.secret)));
                }
            }
            (Screen::Passphrase(_), Key::UpLong) => {
                self.secret.clear();
                self.screen = Screen::Home;
                return Some(Action::PassphraseSkipped);
            }
            _ => {}
        }
        Some(Action::None)
    }
    pub fn set_inbox(&mut self, messages: Vec<Message>) {
        self.inbox_all = messages.clone();
        self.inbox = messages;
        if let Screen::Inbox(selected) | Screen::Read(selected, _) = &mut self.screen {
            *selected = (*selected).min(self.inbox.len().saturating_sub(1));
        }
    }

    pub fn set_peers(&mut self, peers: Vec<Peer>) {
        self.peers = peers;
        if let Screen::Peers(selected) | Screen::Peer(selected) = &mut self.screen {
            *selected = (*selected).min(self.peers.len().saturating_sub(1));
        }
    }

    pub fn wants_peers(&self) -> bool {
        matches!(self.screen, Screen::Peers(_) | Screen::Peer(_))
    }

    pub fn wants_inbox(&self) -> bool {
        matches!(self.screen, Screen::Inbox(_) | Screen::Read(..) | Screen::InboxCanals(_))
    }

    /// Canals amb missatges a la bústia, en ordre d'índex; els directes (0xff)
    /// al final. Les files del nivell de canals surten d'aquesta llista.
    fn inbox_groups(&self) -> Vec<u8> {
        let mut groups: Vec<u8> = self.inbox_all.iter().map(|message| message.channel)
            .filter(|channel| *channel != 0xff).collect();
        groups.sort_unstable();
        groups.dedup();
        if self.inbox_all.iter().any(|message| message.channel == 0xff) { groups.push(0xff); }
        groups
    }

    /// Porta les marques de llegit de la vista filtrada a la llista sencera.
    fn sync_read_flags(&mut self) {
        for message in &self.inbox {
            if message.flags & crate::mailbox::FLAG_READ != 0 {
                let key = message.key();
                if let Some(entry) = self.inbox_all.iter_mut().find(|item| item.key() == key) {
                    entry.flags |= crate::mailbox::FLAG_READ;
                }
            }
        }
    }

    pub fn notify(&mut self, text: &str, until_ms: u64) {
        self.notice = Some((text.to_string(), until_ms));
    }

    pub fn toggle_lock(&mut self) {
        self.locked = !self.locked;
        if self.locked { self.screen = Screen::Home; }
    }

    /// Aplica un gest i retorna l'acció que ha de fer el firmware.
    pub fn handle(&mut self, key: Key, status: &Status) -> Action {
        if self.locked {
            return Action::None;
        }
        self.notice = None;
        if self.wants_text() {
            if let Some(action) = self.type_key(key) { return action; }
        }
        let wrap = |value: usize, len: usize, forward: bool| {
            if len == 0 { 0 } else if forward { (value + 1) % len } else { (value + len - 1) % len }
        };
        match (self.screen.clone(), key) {
            (Screen::Home, Key::DownShort | Key::UpShort) => self.screen = Screen::Menu(0),
            (Screen::Home, Key::DownLong) => {
                self.screen = Screen::InboxCanals(0);
                return Action::LoadInbox;
            }
            (Screen::Home, Key::UpLong) => self.screen = Screen::Network(false),
            (Screen::Menu(index), Key::DownShort) => self.screen = Screen::Menu(wrap(index, MENU.len(), true)),
            (Screen::Menu(index), Key::UpShort) => self.screen = Screen::Menu(wrap(index, MENU.len(), false)),
            (Screen::Menu(_), Key::UpLong) => self.screen = Screen::Home,
            (Screen::Menu(index), Key::DownLong) => {
                self.screen = match MENU[index] {
                    Entry::Inbox => { self.screen = Screen::InboxCanals(0); return Action::LoadInbox; }
                    Entry::Peers => { self.screen = Screen::Peers(0); return Action::LoadPeers; }
                    Entry::Canals => {
                        self.canal_name.clear();
                        self.canal_hex.clear();
                        Screen::Canals(0)
                    }
                    Entry::Quick => Screen::Quick(0),
                    Entry::Network => Screen::Network(false),
                    Entry::Gps => Screen::Gps,
                    Entry::Mode => Screen::Mode(Mode::ALL.iter().position(|mode| *mode == status.mode).unwrap_or(0)),
                    Entry::Light => Screen::Light(Light::ALL.iter().position(|light| *light == status.light).unwrap_or(1)),
                    Entry::Radio => Screen::Radio,
                    Entry::Battery => Screen::Battery,
                    Entry::Stats => Screen::Stats(false),
                    Entry::Bluetooth => Screen::BtMenu(0),
                    Entry::Sound => Screen::Sound,
                    Entry::System => Screen::System,
                    Entry::Credits => Screen::Credits,
                };
            }
            (Screen::Inbox(index), Key::DownShort) => self.screen = Screen::Inbox(wrap(index, self.inbox.len(), true)),
            (Screen::Inbox(index), Key::UpShort) => self.screen = Screen::Inbox(wrap(index, self.inbox.len(), false)),
            (Screen::Inbox(_), Key::UpLong) => {
                // Torna al nivell de canals amb la fila d'on veníem.
                self.sync_read_flags();
                let rows = self.inbox_groups().len();
                self.screen = Screen::InboxCanals(self.canal_row.min(rows.saturating_sub(1)));
            }
            (Screen::InboxCanals(index), Key::DownShort) => {
                let rows = self.inbox_groups().len();
                self.screen = Screen::InboxCanals(wrap(index, rows, true));
            }
            (Screen::InboxCanals(index), Key::UpShort) => {
                let rows = self.inbox_groups().len();
                self.screen = Screen::InboxCanals(wrap(index, rows, false));
            }
            (Screen::InboxCanals(_), Key::UpLong) => self.screen = Screen::Menu(menu_index(Entry::Inbox)),
            (Screen::InboxCanals(index), Key::DownLong) => {
                let groups = self.inbox_groups();
                match groups.get(index).copied() {
                    Some(channel) => {
                        self.canal_row = index;
                        // Filtra la vista al canal triat (0xff = directes).
                        let view: Vec<Message> = self.inbox_all.iter()
                            .filter(|message| message.channel == channel).cloned().collect();
                        self.sync_read_flags();
                        self.inbox = view;
                        self.screen = Screen::Inbox(0);
                    }
                    // Cap missatge: obre la llista buida amb el seu avís.
                    None => self.screen = Screen::Inbox(0),
                }
            }
            (Screen::Canals(index), Key::DownShort) => {
                let slots = canal_slots(status.network);
                self.screen = Screen::Canals(wrap(index, slots, true));
            }
            (Screen::Canals(index), Key::UpShort) => {
                let slots = canal_slots(status.network);
                self.screen = Screen::Canals(wrap(index, slots, false));
            }
            (Screen::Canals(index), Key::DownLong) => {
                if status.network == Network::Meshtastic && index == 0 {
                    // La ranura primària la governa el perfil de xarxa.
                    self.notice = Some(("La governa el perfil de xarxa".to_string(), u64::MAX));
                } else {
                    self.canal_name.clear();
                    self.canal_hex.clear();
                    self.canal_network = status.network;
                    self.screen = Screen::CanalNom(index);
                }
            }
            (Screen::CanalClau(index), Key::DownShort) => self.screen = Screen::CanalClau(wrap(index, 2, true)),
            (Screen::CanalClau(index), Key::UpShort) => self.screen = Screen::CanalClau(wrap(index, 2, false)),
            (Screen::CanalClau(index), Key::UpLong) => {
                self.canal_hex.clear();
                self.screen = Screen::CanalNom(index);
            }
            (Screen::CanalClau(index), Key::DownLong) if index == 0 => {
                // Clau aleatòria de 16 bytes: la genera el firmware en desar.
                let name = std::mem::take(&mut self.canal_name);
                self.screen = Screen::Canals(index);
                return Action::SaveChannel { network: status.network, index: index as u8, name, hex: None };
            }
            (Screen::CanalClau(index), Key::DownLong) => self.screen = Screen::CanalHex(index),
            (Screen::Inbox(index), Key::DownLong) => {
                if let Some(message) = self.inbox.get(index) {
                    self.screen = Screen::Read(index, 0);
                    if message.direction == Direction::Received && message.flags & crate::mailbox::FLAG_READ == 0 {
                        let key = message.key();
                        if let Some(message) = self.inbox.get_mut(index) { message.flags |= crate::mailbox::FLAG_READ; }
                        return Action::MarkRead(key);
                    }
                }
            }
            (Screen::Read(index, page), Key::DownShort) => {
                let pages = self.inbox.get(index).map_or(1, read_pages);
                self.screen = Screen::Read(index, (page + 1).min(pages - 1));
            }
            (Screen::Read(index, page), Key::UpShort) => self.screen = Screen::Read(index, page.saturating_sub(1)),
            // Cardputer: Intro respon (al mateix canal o en directe); Esc torna a la bústia.
            (Screen::Read(index, _), Key::DownLong) if CAN_TYPE => {
                if let Some(message) = self.inbox.get(index) {
                    self.custom.clear();
                    self.screen = Screen::Compose(if message.channel == 0xff {
                        ComposeFor::ReplyDirect(message.peer)
                    } else {
                        ComposeFor::ReplyChannel(message.channel)
                    });
                }
            }
            (Screen::Read(index, _), Key::UpLong | Key::DownLong) => self.screen = Screen::Inbox(index),
            (Screen::ReplyConfirm(peer), Key::UpLong) => self.screen = Screen::Compose(ComposeFor::ReplyDirect(peer)),
            (Screen::ReplyConfirm(_), Key::DownLong) if !status.mode.transmits() => {
                self.screen = Screen::Home;
                self.notice = Some(("Mode només recepció".into(), u64::MAX));
            }
            (Screen::ReplyConfirm(peer), Key::DownLong) => {
                self.screen = Screen::Home;
                let text = std::mem::take(&mut self.custom).trim().to_string();
                return Action::SendDirect { network: status.network, peer, text };
            }
            (Screen::Quick(index), Key::DownShort) => self.screen = Screen::Quick(wrap(index, Self::quick_count(), true)),
            (Screen::Quick(index), Key::UpShort) => self.screen = Screen::Quick(wrap(index, Self::quick_count(), false)),
            (Screen::Quick(_), Key::UpLong) => self.screen = Screen::Menu(menu_index(Entry::Quick)),
            (Screen::Quick(FREE), Key::DownLong) => self.screen = Screen::Compose(ComposeFor::Channel),
            (Screen::Quick(index), Key::DownLong) => self.screen = Screen::QuickTarget(index, 0),
            (Screen::QuickTarget(quick, target), Key::DownShort) =>
                self.screen = Screen::QuickTarget(quick, wrap(target, status.channels.len(), true)),
            (Screen::QuickTarget(quick, target), Key::UpShort) =>
                self.screen = Screen::QuickTarget(quick, wrap(target, status.channels.len(), false)),
            (Screen::QuickTarget(FREE, _), Key::UpLong) => self.screen = Screen::Compose(ComposeFor::Channel),
            (Screen::QuickTarget(quick, _), Key::UpLong) => self.screen = Screen::Quick(quick),
            (Screen::QuickTarget(quick, target), Key::DownLong) => {
                if let Some((channel, _)) = status.channels.get(target) {
                    self.screen = Screen::QuickConfirm(quick, *channel);
                }
            }
            (Screen::QuickConfirm(..), Key::DownLong) if !status.mode.transmits() => {
                self.screen = Screen::Home;
                self.notice = Some(("Mode només recepció".into(), u64::MAX));
            }
            (Screen::QuickConfirm(quick, channel), Key::DownLong) => {
                self.screen = Screen::Home;
                let text = self.quick_text(quick);
                if quick == FREE { self.custom.clear(); }
                return Action::SendQuick { network: status.network, channel, text };
            }
            (Screen::QuickConfirm(quick, _), Key::UpLong) => self.screen = Screen::QuickTarget(quick, 0),
            (Screen::Network(false), Key::DownLong) => self.screen = Screen::Network(true),
            (Screen::Network(true), Key::DownLong) => {
                self.screen = Screen::Home;
                return Action::SwitchNetwork(other(status.network));
            }
            (Screen::Network(true), Key::UpLong) => self.screen = Screen::Network(false),
            (Screen::Network(false), Key::UpLong) => self.screen = Screen::Home,
            (Screen::Radio, Key::DownLong) => self.screen = Screen::RadioProfiles(0),
            (Screen::RadioProfiles(index), Key::DownShort) => self.screen = Screen::RadioProfiles(wrap(index, RADIO_PROFILES.len(), true)),
            (Screen::RadioProfiles(index), Key::UpShort) => self.screen = Screen::RadioProfiles(wrap(index, RADIO_PROFILES.len(), false)),
            (Screen::RadioProfiles(4), Key::DownLong) if status.network == Network::MeshCore => return Action::Advert,
            (Screen::RadioProfiles(index @ 5..=7), Key::DownLong) if status.network == Network::Meshtastic =>
                return Action::AddCommunityChannel(index - 5),
            (Screen::RadioProfiles(index @ 0..=3), Key::DownLong) => return Action::SetRadioProfile(index),
            (Screen::RadioProfiles(_), Key::UpLong) => self.screen = Screen::Radio,
            (Screen::Gps, Key::DownLong) => return Action::SetGps(!status.gps.enabled),
            (Screen::BtMenu(index), Key::DownShort | Key::UpShort) => self.screen = Screen::BtMenu(1 - index.min(1)),
            (Screen::BtMenu(0), Key::DownLong) => return Action::SetBluetooth(status.ble == Ble::Off),
            (Screen::BtMenu(_), Key::DownLong) => self.screen = Screen::Bluetooth(true),
            (Screen::BtMenu(_), Key::UpLong) => self.screen = Screen::Menu(menu_index(Entry::Bluetooth)),
            (Screen::Bluetooth(false), Key::DownLong) => self.screen = Screen::Bluetooth(true),
            (Screen::Bluetooth(true), Key::DownLong) => {
                self.screen = Screen::BtMenu(1);
                return Action::ForgetBonds;
            }
            (Screen::Bluetooth(true), Key::UpLong) => self.screen = Screen::BtMenu(1),
            (Screen::Stats(false), Key::DownLong) => self.screen = Screen::Stats(true),
            (Screen::Stats(true), Key::DownLong) => {
                self.screen = Screen::Stats(false);
                return Action::ClearInbox(status.network);
            }
            (Screen::Stats(true), Key::UpLong) => self.screen = Screen::Stats(false),
            (Screen::Sound, Key::DownLong) => return Action::SetBuzzer(!status.buzzer),
            (Screen::System, Key::DownLong) if CAN_TYPE => {
                // Es proposa l'hora actual (si n'hi ha) per corregir-la; si no, en blanc.
                self.custom = status.time.map_or(String::new(), |(epoch, _)| {
                    let (year, month, day, hour, minute, _) = crate::clock::madrid(epoch);
                    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
                });
                self.screen = Screen::SetClock;
            }
            (Screen::Peers(index), Key::DownShort) => self.screen = Screen::Peers(wrap(index, self.peers.len(), true)),
            (Screen::Peers(index), Key::UpShort) => self.screen = Screen::Peers(wrap(index, self.peers.len(), false)),
            (Screen::Peers(_), Key::UpLong) => self.screen = Screen::Menu(menu_index(Entry::Peers)),
            (Screen::Peers(index), Key::DownLong) if index < self.peers.len() => self.screen = Screen::Peer(index),
            (Screen::Peer(index), Key::UpLong) => self.screen = Screen::Peers(index),
            (Screen::Peer(index), Key::DownLong) => {
                if self.peers.get(index).is_some_and(|peer| peer.can_direct) {
                    self.screen = Screen::DirectQuick(index, 0);
                } else {
                    self.notice = Some(("Sense clau: no es pot".into(), u64::MAX));
                }
            }
            (Screen::DirectQuick(peer, quick), Key::DownShort) => self.screen = Screen::DirectQuick(peer, wrap(quick, Self::quick_count(), true)),
            (Screen::DirectQuick(peer, quick), Key::UpShort) => self.screen = Screen::DirectQuick(peer, wrap(quick, Self::quick_count(), false)),
            (Screen::DirectQuick(peer, _), Key::UpLong) => self.screen = Screen::Peer(peer),
            (Screen::DirectQuick(peer, FREE), Key::DownLong) => self.screen = Screen::Compose(ComposeFor::Direct(peer)),
            (Screen::DirectQuick(peer, quick), Key::DownLong) => self.screen = Screen::DirectConfirm(peer, quick),
            (Screen::DirectConfirm(peer, FREE), Key::UpLong) => self.screen = Screen::Compose(ComposeFor::Direct(peer)),
            (Screen::DirectConfirm(peer, quick), Key::UpLong) => self.screen = Screen::DirectQuick(peer, quick),
            (Screen::DirectConfirm(..), Key::DownLong) if !status.mode.transmits() => {
                self.screen = Screen::Home;
                self.notice = Some(("Mode només recepció".into(), u64::MAX));
            }
            (Screen::DirectConfirm(peer, quick), Key::DownLong) => {
                self.screen = Screen::Home;
                if let Some(target) = self.peers.get(peer) {
                    let (id, text) = (target.id, self.quick_text(quick));
                    if quick == FREE { self.custom.clear(); }
                    return Action::SendDirect { network: status.network, peer: id, text };
                }
            }
            (Screen::Mode(index), Key::DownShort) => self.screen = Screen::Mode(wrap(index, Mode::ALL.len(), true)),
            (Screen::Mode(index), Key::UpShort) => self.screen = Screen::Mode(wrap(index, Mode::ALL.len(), false)),
            (Screen::Mode(index), Key::DownLong) => return Action::SetMode(Mode::ALL[index]),
            (Screen::Mode(_), Key::UpLong) => self.screen = Screen::Menu(menu_index(Entry::Mode)),
            (Screen::Light(index), Key::DownShort) => self.screen = Screen::Light(wrap(index, Light::ALL.len(), true)),
            (Screen::Light(index), Key::UpShort) => self.screen = Screen::Light(wrap(index, Light::ALL.len(), false)),
            (Screen::Light(index), Key::DownLong) => return Action::SetLight(Light::ALL[index]),
            (Screen::Light(_), Key::UpLong) => self.screen = Screen::Menu(menu_index(Entry::Light)),
            (screen, Key::UpLong) if matches!(screen, Screen::Gps | Screen::Radio | Screen::Battery | Screen::Stats(false)
                | Screen::Bluetooth(false) | Screen::Sound | Screen::System | Screen::Credits | Screen::Canals(_)) => {
                let entry = match screen {
                    Screen::Gps => Entry::Gps, Screen::Radio => Entry::Radio, Screen::Battery => Entry::Battery,
                    Screen::Stats(_) => Entry::Stats, Screen::Bluetooth(_) => Entry::Bluetooth, Screen::Sound => Entry::Sound,
                    Screen::System => Entry::System, Screen::Canals(_) => Entry::Canals, _ => Entry::Credits,
                };
                self.screen = Screen::Menu(menu_index(entry));
            }
            _ => {}
        }
        Action::None
    }

    /// Torna a l'inici (per exemple, per inactivitat).
    pub fn home(&mut self) {
        self.screen = Screen::Home;
    }

    pub fn is_home(&self) -> bool {
        self.screen == Screen::Home
    }

    /// Dibuixa la pantalla actual. `now_ms` és el temps monotònic (avisos temporals).
    pub fn draw(&self, frame: &mut [u8], status: &Status, now_ms: u64) {
        frame.fill(0xff);
        if status.pin != 0 {
            draw_pin(frame, status);
            return;
        }
        match &self.screen {
            Screen::Home => draw_home(frame, status, self.locked),
            Screen::Menu(index) => {
                let labels: Vec<&str> = MENU.iter().map(|entry| entry_label(*entry, status.network)).collect();
                draw_list(frame, status, "Menú", &labels, *index, "obre", None);
            }
            Screen::Peers(index) => draw_peers(frame, status, &self.peers, *index),
            Screen::Peer(index) => match self.peers.get(*index) {
                Some(peer) => draw_peer(frame, status, peer),
                None => draw_peers(frame, status, &self.peers, 0),
            },
            Screen::DirectQuick(peer, quick) => {
                let name = self.peers.get(*peer).map_or("", |peer| peer.name.as_str());
                draw_list(frame, status, "Directe ràpid", &Self::quick_items(), *quick, "tria", Some(name));
            }
            Screen::DirectConfirm(peer, quick) => {
                let target = self.peers.get(*peer).cloned().unwrap_or_default();
                draw_confirm(frame, status, "Enviar directe?", &[
                    &format!("«{}»", self.quick_text(*quick)),
                    &format!("A: {}", target.name),
                    &format!("!{:08x}", target.id),
                    &format!("Xarxa: {}", network_name(status.network)),
                    match status.network {
                        Network::Meshtastic => "Xifrat amb PKI (extrem a extrem)",
                        Network::MeshCore => "Xifrat extrem a extrem (ECDH)",
                    },
                    "Amb confirmació de ràdio (ACK).",
                ], "envia");
            }
            Screen::Mode(index) => {
                let labels: Vec<String> = Mode::ALL.iter()
                    .map(|mode| format!("{} {}", if *mode == status.mode { "*" } else { " " }, mode.label())).collect();
                let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
                draw_list(frame, status, "Mode", &labels, *index, "aplica", None);
                let help = match Mode::ALL[*index] {
                    Mode::Normal => "App i ús autònom, amb avisos sonors.",
                    Mode::Silent => "Igual que el normal, però sense cap so.",
                    Mode::ReceiveOnly => "Sense emissions LoRa: ni ACK, ni anuncis, ni posició.",
                };
                for (offset, text) in wrap(help, COLUMNS).iter().enumerate() {
                    line(frame, 4 + offset, text);
                }
            }
            Screen::Light(index) => {
                let labels: Vec<String> = Light::ALL.iter()
                    .map(|light| format!("{} {}", if *light == status.light { "*" } else { " " }, light.label())).collect();
                let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
                draw_list(frame, status, "Llum de pantalla", &labels, *index, "aplica", None);
                for (offset, text) in wrap("La intensitat es regula amb la roda superior dreta del M5.", COLUMNS).iter().enumerate() {
                    line(frame, 4 + offset, text);
                }
            }
            Screen::InboxCanals(index) => {
                let groups = self.inbox_groups();
                let labels: Vec<String> = groups.iter().map(|channel| {
                    let count = self.inbox_all.iter().filter(|message| message.channel == *channel).count();
                    let name = if *channel == 0xff {
                        "Directes".to_string()
                    } else {
                        status.channels.iter().find(|(slot, _)| slot == channel)
                            .map_or_else(|| format!("Canal {channel}"), |(_, name)| name.clone())
                    };
                    format!("{name} · {count}")
                }).collect();
                let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
                draw_list(frame, status, "Bústia", &labels, *index, "obre", None);
            }
            Screen::Canals(index) => {
                let slots = canal_slots(status.network);
                let labels: Vec<String> = (0..slots).map(|slot| {
                    status.channels.iter().find(|(candidate, _)| usize::from(*candidate) == slot)
                        .map_or_else(|| format!("{slot}: lliure"), |(candidate, name)| {
                            if status.network == Network::Meshtastic && *candidate == 0 {
                                format!("{slot}: {name} (perfil)")
                            } else {
                                format!("{slot}: {name}")
                            }
                        })
                }).collect();
                let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
                draw_list(frame, status, "Canals", &labels, *index, "edita", None);
            }
            Screen::CanalNom(index) => {
                header(frame, status, &format!("Canal {index}"));
                line(frame, 0, "Nom del canal:");
                if let Some((_, name)) = status.channels.iter().find(|(slot, _)| usize::from(*slot) == *index) {
                    line(frame, 1, &format!("Actual: {name}"));
                }
                // El final sempre és visible: el cursor hi va darrere.
                let tail = |text: &str| text.chars().rev().take(COLUMNS - 3).collect::<String>().chars().rev().collect::<String>();
                line(frame, 3, &format!("> {}_", tail(&self.canal_name)));
                line(frame, 5, "Buit = conserva l'actual.");
                footer(frame, Some("continua"), true);
            }
            Screen::CanalClau(index) => {
                draw_list(frame, status, &format!("Clau del canal {index}"), &["Aleatòria (16 bytes)", "Manual (hex)"],
                          *index, "tria", None);
            }
            Screen::CanalHex(index) => {
                header(frame, status, &format!("Clau manual · canal {index}"));
                line(frame, 0, match self.canal_network {
                    Network::MeshCore => "MeshCore: 32 nibles (16 B).",
                    Network::Meshtastic => "Meshtastic: 2, 32 o 64 nibles.",
                });
                let tail = |text: &str| text.chars().rev().take(COLUMNS - 3).collect::<String>().chars().rev().collect::<String>();
                line(frame, 2, &format!("> {}_", tail(&self.canal_hex)));
                footer(frame, Some("desa"), true);
            }
            Screen::Inbox(index) => draw_inbox(frame, status, &self.inbox, *index),
            Screen::Read(index, page) => match self.inbox.get(*index) {
                Some(message) => draw_message(frame, status, message, *page),
                None => draw_inbox(frame, status, &self.inbox, 0),
            },
            Screen::Quick(index) => draw_list(frame, status, "Missatges ràpids", &Self::quick_items(), *index, "tria", None),
            Screen::QuickTarget(quick, target) => {
                let names: Vec<String> = status.channels.iter().map(|(index, name)| format!("Canal {index}: {name}")).collect();
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                let text = self.quick_text(*quick);
                draw_list(frame, status, "Destinació", &names, *target, "tria", Some(&text));
            }
            Screen::QuickConfirm(quick, channel) => {
                let name = status.channels.iter().find(|(index, _)| index == channel).map_or("", |(_, name)| name.as_str());
                draw_confirm(frame, status, "Enviar?", &[
                    &format!("«{}»", self.quick_text(*quick)),
                    &format!("Xarxa: {}", network_name(status.network)),
                    &format!("Canal {channel}: {name}"),
                        "Difusió: tothom qui tingui la clau del canal el llegirà.",
                ], "envia");
            }
            Screen::Network(confirm) => draw_network(frame, status, *confirm),
            Screen::Gps => draw_gps(frame, status),
            Screen::Radio => draw_radio(frame, status),
            Screen::RadioProfiles(index) => draw_info(frame, status, "Perfil de xarxa",
                &[RADIO_PROFILES[*index], "", "Prem per triar un perfil", "Mantén premut per aplicar"], None),
            Screen::Battery => draw_battery(frame, status),
            Screen::Stats(confirm) => draw_stats(frame, status, *confirm),
            Screen::Bluetooth(confirm) => draw_bluetooth(frame, status, *confirm),
            Screen::BtMenu(index) => {
                let toggle = if status.ble == Ble::Off { "Activa el Bluetooth (app)" } else { "Apaga el Bluetooth (autònom)" };
                draw_list(frame, status, "Bluetooth", &[toggle, "Oblida els vincles"], *index, "tria", None);
                let state = match status.ble {
                    Ble::Off => "Ara: apagat. Funciona sol.",
                    Ble::Waiting => "Ara: visible. L'app és opcional.",
                    Ble::Connected => "Ara: app connectada.",
                };
                line(frame, 3, state);
                line(frame, 4, "Canviar-lo reinicia l'aparell.");
            }
            Screen::Sound => draw_info(frame, status, "So", &[
                &format!("Brunzidor: {}", if status.buzzer { "actiu" } else { "silenciat" }),
                "",
                "Avisa quan arriba un text nou (un cop per missatge).",
            ], Some(if status.buzzer { "silencia" } else { "activa" })),
            Screen::System => draw_system(frame, status),
            Screen::SetClock => {
                header(frame, status, "Posa l'hora");
                line(frame, 0, "Hora local (Catalunya):");
                line(frame, 1, "AAAA-MM-DD HH:MM");
                line(frame, 3, &format!("> {}_", self.custom));
                line(frame, 5, "El GPS o l'app la corregiran.");
                footer(frame, Some("desa"), true);
            }
            Screen::Compose(target) => {
                let to = match target {
                    ComposeFor::Channel => "Canal: el triaràs després".to_string(),
                    ComposeFor::Direct(peer) => format!("A: {}", self.peers.get(*peer).map_or("?", |peer| peer.name.as_str())),
                    ComposeFor::ReplyChannel(channel) => {
                        let name = status.channels.iter().find(|(index, _)| index == channel).map_or("", |(_, name)| name.as_str());
                        format!("Resposta al canal {channel}: {name}")
                    }
                    ComposeFor::ReplyDirect(peer) => match self.peers.iter().find(|candidate| candidate.id == *peer) {
                        Some(found) => format!("Resposta a {}", found.name),
                        None => format!("Resposta a !{peer:08x}"),
                    },
                };
                draw_compose(frame, status, &to, &self.custom);
            }
            Screen::Passphrase(set) => draw_passphrase(frame, status, *set, self.secret.chars().count()),
            Screen::ReplyConfirm(peer) => {
                let name = self.peers.iter().find(|candidate| candidate.id == *peer)
                    .map_or_else(|| format!("!{peer:08x}"), |found| found.name.clone());
                draw_confirm(frame, status, "Enviar resposta?", &[
                    &format!("«{}»", self.custom.trim()),
                    &format!("A: {name}"),
                    &format!("Xarxa: {}", network_name(status.network)),
                    match status.network {
                        Network::Meshtastic => "Xifrat amb PKI (cal la clau del node).",
                        Network::MeshCore => "Xifrat extrem a extrem (ECDH).",
                    },
                ], "envia");
            }
            Screen::Credits => draw_info(frame, status, "Crèdits", &[
                "GuaitaMesh 2.1",
                "Autora:",
                "Júlia Rosell Saldaña",
                "",
                "Firmware lliure (MIT), basat en LunarCore.",
                "No afiliat a Meshtastic, MeshCore ni Elecrow.",
                "Lletra X11 (domini públic).",
            ], None),
        }
        if let Some((text, until)) = &self.notice {
            if now_ms < *until {
                let top = HEIGHT / 2 - 20;
                rectangle(frame, 8, top, WIDTH - 16, 34, true);
                rectangle(frame, 10, top + 2, WIDTH - 20, 30, false);
                let width = text_width(text, &MEDIUM);
                draw_text(frame, (WIDTH / 2).saturating_sub(width / 2), top + 12, text, &MEDIUM, true);
            }
        }
        if self.locked {
            rectangle(frame, 0, FOOTER_TOP, WIDTH, HEIGHT - FOOTER_TOP, false);
            rectangle(frame, 0, FOOTER_TOP, WIDTH, 1, true);
            draw_text(frame, 4, FOOTER_TOP + 3, "Botons bloquejats.", &SMALL, true);
            if !CAN_TYPE {
                draw_text(frame, 4, FOOTER_TOP + 13, "Mantén dalt+baix 2 s: obre", &SMALL, true);
            }
        }
    }
}

fn other(network: Network) -> Network {
    match network {
        Network::MeshCore => Network::Meshtastic,
        Network::Meshtastic => Network::MeshCore,
    }
}

/// Ranures de canals que admet cada xarxa (la gestió en mostra totes).
/// Valors mirall de `companion::CHANNELS` i `phone_sync::CHANNEL_SLOTS`:
/// l'emulador de captures no té aquests mòduls, i són constants de protocol.
fn canal_slots(network: Network) -> usize {
    match network {
        Network::MeshCore => 4,
        Network::Meshtastic => 8,
    }
}

pub fn network_name(network: Network) -> &'static str {
    match network {
        Network::MeshCore => "MeshCore",
        Network::Meshtastic => "Meshtastic",
    }
}

fn header(frame: &mut [u8], status: &Status, title: &str) {
    rectangle(frame, 0, 0, WIDTH, 18, true);
    draw_text(frame, 4, 3, title, &LARGE, false);
    let (percent, external) = match status.battery {
        Battery::Discharging { percent, .. } => (Some(percent), false),
        Battery::External { .. } => (None, true),
        Battery::Unknown => (None, false),
    };
    battery_icon(frame, WIDTH - 20, 5, percent, external, false);
    if CAN_TYPE {
        // Al Cardputer el percentatge també es veu en xifres a la capçalera.
        if let Some(percent) = percent {
            let text = format!("{percent}%");
            draw_text(frame, WIDTH - 24 - text_width(&text, &SMALL), 4, &text, &SMALL, false);
        }
    }
    if status.ble == Ble::Connected {
        // «B» de Bluetooth connectat.
        draw_text(frame, if CAN_TYPE { WIDTH - 56 } else { WIDTH - 30 }, 4, "B", &SMALL, false);
    }
}

/// Cardputer ADV: una línia amb les tecles (Intro accepta, Esc torna).
#[cfg(feature = "cardputer-adv")]
fn footer(frame: &mut [u8], accept: Option<&str>, back: bool) {
    rectangle(frame, 0, FOOTER_TOP, WIDTH, 1, true);
    let mut text = String::from(";. mou");
    if let Some(accept) = accept { text.push_str(&format!("  Intro: {accept}")); }
    if back { text.push_str("  Esc: torna"); }
    draw_text(frame, 3, FOOTER_TOP + 2, &text, &SMALL, true);
}

#[cfg(not(feature = "cardputer-adv"))]
fn footer(frame: &mut [u8], accept: Option<&str>, back: bool) {
    rectangle(frame, 0, FOOTER_TOP, WIDTH, 1, true);
    triangle(frame, 3, FOOTER_TOP + 4, 5, true, true);
    triangle(frame, 13, FOOTER_TOP + 4, 5, false, true);
    draw_text(frame, 25, FOOTER_TOP + 3, "curt: mou", &SMALL, true);
    // «Torna» va a la primera línia perquè l'acció de la segona hi càpiga
    // sencera amb la lletra gran.
    if back {
        triangle(frame, 97, FOOTER_TOP + 5, 5, true, true);
        draw_text(frame, 107, FOOTER_TOP + 3, "llarg: torna", &SMALL, true);
    }
    if let Some(accept) = accept {
        triangle(frame, 3, FOOTER_TOP + 15, 5, false, true);
        draw_text(frame, 14, FOOTER_TOP + 13, &format!("llarg: {accept}"), &SMALL, true);
    }
}

fn line(frame: &mut [u8], row: usize, text: &str) {
    if BODY_TOP + row * ROW + ROW > FOOTER_TOP + 2 {
        return; // No hi cap: millor no dibuixar-lo que tapar el peu.
    }
    draw_text(frame, 4, BODY_TOP + row * ROW, &crate::mailbox::truncate(text, 96).chars().take(COLUMNS).collect::<String>(), &MEDIUM, true);
}

pub fn time_label(status: &Status) -> String {
    match status.time {
        Some((epoch, source)) => format!("{} ({})", crate::clock::hhmm(epoch), match source {
            TimeSource::Gps => "GPS",
            TimeSource::App => "app",
            TimeSource::Sender => "remitent",
            // Al Cardputer, sense rellotge de bateria, «Rtc» vol dir l'hora posada a mà.
            TimeSource::Rtc => if CAN_TYPE { "manual" } else { "RTC" },
            TimeSource::None => "?",
        }),
        None => "sense sincronitzar".into(),
    }
}

fn battery_label(battery: Battery) -> String {
    match battery {
        Battery::Unknown => "sense lectura".into(),
        Battery::External { mv } if mv > 0 => format!("USB ({},{:02} V)", mv / 1000, mv % 1000 / 10),
        Battery::External { .. } => "USB".into(),
        Battery::Discharging { mv, percent } => format!("~{percent} % ({},{:02} V)", mv / 1000, mv % 1000 / 10),
    }
}

fn draw_home(frame: &mut [u8], status: &Status, locked: bool) {
    header(frame, status, "GuaitaMesh 2.1");
    draw_text(frame, 4, BODY_TOP, network_name(status.network), &LARGE, true);
    // Funciona sol; l'app (companion) és opcional.
    let role = match status.ble { Ble::Connected => "amb app", _ => "autònom" };
    draw_text(frame, WIDTH - 4 - text_width(role, &SMALL), BODY_TOP + 2, role, &SMALL, true);
    let ble = match status.ble {
        Ble::Off => "apagat",
        Ble::Waiting => "esperant l'app",
        Ble::Connected => "app connectada",
    };
    let gps = match (&status.gps.view, status.gps.position) {
        (Some(GpsView::Fix), Some((_, _, _, sats))) => format!("posició, {sats} satèl·lits"),
        (Some(GpsView::Searching), _) => "cercant senyal".into(),
        _ if status.gps.enabled => "inicialitzant".into(),
        _ => "apagat".into(),
    };
    let available = status.duty_budget_ms.saturating_sub(status.duty_used_ms);
    let peers = match status.network { Network::Meshtastic => "Nodes", Network::MeshCore => "Contactes" };
    let extra = match (status.usb, status.mode) {
        (Some(client), _) => format!("USB: client {client}"),
        (None, Mode::Normal) => String::new(),
        (None, mode) => format!("Mode: {}", mode.label()),
    };
    // Al Cardputer hi caben 6 línies: primer el més útil sense mòbil.
    let rows = if CAN_TYPE {
        vec![
            format!("Missatges: {} nous / {}", status.unread, status.messages),
            format!("{peers}: {}", status.peers),
            format!("Bateria: {}", battery_label(status.battery)),
            format!("Hora: {}", time_label(status)),
            format!("Ràdio: {}", status.radio.split(" · ").take(2).collect::<Vec<_>>().join(" ")),
            if extra.is_empty() { format!("GPS: {gps}") } else { extra },
        ]
    } else {
        vec![
            format!("Bluetooth: {ble}"),
            format!("GPS: {gps}"),
            format!("Hora: {}", time_label(status)),
            format!("Missatges: {} nous / {}", status.unread, status.messages),
            format!("{peers}: {}", status.peers),
            format!("Ràdio: {}", status.radio.split(" · ").take(2).collect::<Vec<_>>().join(" ")),
            format!("Emissió: {} s lliures/h", available / 1000),
            format!("Bateria: {}", battery_label(status.battery)),
            extra,
        ]
    };
    for (index, text) in rows.iter().enumerate() {
        line(frame, index + 1, text);
    }
    if status.unread > 0 {
        let row = if CAN_TYPE { 1 } else { 4 };
        rectangle(frame, 0, BODY_TOP + row * ROW - 1, 2, ROW, true);
    }
    if !locked && CAN_TYPE {
        rectangle(frame, 0, FOOTER_TOP, WIDTH, 1, true);
        draw_text(frame, 3, FOOTER_TOP + 2, ";. menú  Intro: bústia  Esc: xarxa", &SMALL, true);
    } else if !locked {
        rectangle(frame, 0, FOOTER_TOP, WIDTH, 1, true);
        triangle(frame, 3, FOOTER_TOP + 4, 5, true, true);
        triangle(frame, 13, FOOTER_TOP + 4, 5, false, true);
        draw_text(frame, 25, FOOTER_TOP + 3, "curt: menú", &SMALL, true);
        triangle(frame, 3, FOOTER_TOP + 15, 5, false, true);
        let width = draw_text(frame, 14, FOOTER_TOP + 13, "llarg: bústia", &SMALL, true);
        triangle(frame, 20 + width, FOOTER_TOP + 15, 5, true, true);
        draw_text(frame, 31 + width, FOOTER_TOP + 13, "xarxa", &SMALL, true);
    }
}

fn draw_list(frame: &mut [u8], status: &Status, title: &str, items: &[&str], selected: usize, accept: &str,
             subtitle: Option<&str>) {
    header(frame, status, title);
    let mut top = BODY_TOP;
    if let Some(subtitle) = subtitle {
        draw_text(frame, 4, top, &format!("«{subtitle}»").chars().take(COLUMNS).collect::<String>(), &MEDIUM, true);
        top += ROW + 2;
    }
    let rows = (FOOTER_TOP - top) / ROW;
    let first = selected.saturating_sub(rows.saturating_sub(1));
    for (offset, item) in items.iter().enumerate().skip(first).take(rows) {
        let y = top + (offset - first) * ROW;
        if offset == selected {
            rectangle(frame, 0, y - 1, WIDTH, ROW, true);
        }
        draw_text(frame, 4, y, &item.chars().take(COLUMNS).collect::<String>(), &MEDIUM, offset != selected);
    }
    if items.is_empty() {
        draw_text(frame, 4, top, "(cap opció disponible)", &MEDIUM, true);
    }
    footer(frame, Some(accept), true);
}

fn status_mark(message: &Message) -> &'static str {
    match (message.direction, message.delivery) {
        (Direction::Received, _) if message.flags & crate::mailbox::FLAG_READ == 0 => "*",
        (Direction::Received, _) => " ",
        (_, Delivery::Pending) => ".",
        (_, Delivery::Transmitted) => ">",
        (_, Delivery::Acknowledged) => "=",
        (_, Delivery::Relayed) => "~",
        (_, Delivery::Cancelled) => "x",
        (_, Delivery::Expired) => "?",
        (_, Delivery::Failed | Delivery::DutyLimited) => "!",
        _ => " ",
    }
}

fn draw_inbox(frame: &mut [u8], status: &Status, inbox: &[Message], selected: usize) {
    header(frame, status, "Bústia");
    if inbox.is_empty() {
        line(frame, 0, &format!("Cap missatge de {}.", network_name(status.network)));
        line(frame, 2, "Els textos rebuts i enviats");
        line(frame, 3, "es desen aquí i es conserven");
        line(frame, 4, "en reiniciar.");
        footer(frame, None, true);
        return;
    }
    let rows = LIST_ROWS.min((FOOTER_TOP - BODY_TOP) / ROW);
    let first = selected.saturating_sub(rows - 1);
    for (offset, message) in inbox.iter().enumerate().skip(first).take(rows) {
        let y = BODY_TOP + (offset - first) * ROW;
        let when = if message.timestamp != 0 { crate::clock::hhmm(message.timestamp) } else { "--:--".into() };
        let text = format!("{}{} {}", status_mark(message), when, message.text.replace('\n', " "));
        if offset == selected { rectangle(frame, 0, y - 1, WIDTH, ROW, true); }
        draw_text(frame, 2, y, &text.chars().take(COLUMNS + 1).collect::<String>(), &MEDIUM, offset != selected);
    }
    footer(frame, Some("llegeix"), true);
}

/// Divideix un text en línies de `width` caràcters, per paraules.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut current = String::new();
        for word in paragraph.split(' ') {
            let mut word = word.to_string();
            while word.chars().count() > width {
                if !current.is_empty() { lines.push(std::mem::take(&mut current)); }
                let head: String = word.chars().take(width).collect();
                word = word.chars().skip(width).collect();
                lines.push(head);
            }
            let needed = current.chars().count() + usize::from(!current.is_empty()) + word.chars().count();
            if needed > width && !current.is_empty() {
                lines.push(std::mem::take(&mut current));
            }
            if !current.is_empty() { current.push(' '); }
            current.push_str(&word);
        }
        lines.push(current);
    }
    lines
}

#[cfg(not(feature = "cardputer-adv"))]
const READ_TEXT_ROWS: usize = 5;
#[cfg(feature = "cardputer-adv")]
const READ_TEXT_ROWS: usize = 2;

fn read_pages(message: &Message) -> usize {
    wrap(&message.text, COLUMNS).len().div_ceil(READ_TEXT_ROWS).max(1)
}

pub fn protection_label(protection: Protection) -> &'static str {
    match protection {
        Protection::EndToEnd => "xifrat extrem a extrem",
        Protection::ChannelKey => "clau de canal privada",
        Protection::PublicKey => "clau pública (no privat)",
        Protection::Plain => "SENSE xifrar",
        Protection::Unknown => "protecció desconeguda",
    }
}

fn delivery_label(message: &Message) -> &'static str {
    match message.delivery {
        Delivery::Pending => "pendent",
        Delivery::Transmitted => "emès (sense confirmar)",
        Delivery::Acknowledged => "confirmat per ràdio",
        Delivery::Failed => "ha fallat",
        Delivery::DutyLimited => "retingut (cicle de treball)",
        Delivery::Relayed => "retransmès per un veí",
        Delivery::Cancelled => "cancel·lat",
        Delivery::Expired => "caducat (reinici abans de confirmar)",
        Delivery::None => "",
    }
}

fn draw_message(frame: &mut [u8], status: &Status, message: &Message, page: usize) {
    let title = if message.direction == Direction::Received { "Missatge rebut" } else { "Missatge enviat" };
    header(frame, status, title);
    let peer = if message.peer == u32::MAX {
        format!("Canal {}", message.channel)
    } else {
        format!("{} !{:08x}", if message.direction == Direction::Received { "De" } else { "A" }, message.peer)
    };
    line(frame, 0, &peer);
    let when = match (message.timestamp, message.time_source) {
        (0, _) | (_, TimeSource::None) => "Hora: desconeguda".into(),
        (epoch, TimeSource::Sender) => format!("{} (hora del remitent)", crate::clock::short_date_time(epoch)),
        (epoch, _) => crate::clock::short_date_time(epoch),
    };
    line(frame, 1, &when);
    let lines = wrap(&message.text, COLUMNS);
    let pages = lines.len().div_ceil(READ_TEXT_ROWS).max(1);
    let page = page.min(pages - 1);
    rectangle(frame, 0, BODY_TOP + 2 * ROW + 1, WIDTH, 1, true);
    for (offset, text) in lines.iter().skip(page * READ_TEXT_ROWS).take(READ_TEXT_ROWS).enumerate() {
        draw_text(frame, 4, BODY_TOP + 2 * ROW + 5 + offset * ROW, text, &MEDIUM, true);
    }
    let meta_top = BODY_TOP + 2 * ROW + 5 + READ_TEXT_ROWS * ROW + 2;
    rectangle(frame, 0, meta_top - 2, WIDTH, 1, true);
    draw_text(frame, 4, meta_top, protection_label(message.protection), &MEDIUM, true);
    let radio = if message.direction == Direction::Sent {
        delivery_label(message).to_string()
    } else {
        let mut parts = Vec::new();
        if let Some(rssi) = message.rssi { parts.push(format!("{rssi} dBm")); }
        if let Some(snr) = message.snr { parts.push(format!("SNR {snr}")); }
        if let Some(hops) = message.hops { parts.push(format!("{hops} salts")); }
        parts.join(" · ")
    };
    draw_text(frame, 4, meta_top + ROW, &radio.chars().take(COLUMNS).collect::<String>(), &MEDIUM, true);
    if pages > 1 {
        draw_text(frame, WIDTH - 40, BODY_TOP, &format!("{}/{}", page + 1, pages), &MEDIUM, true);
    }
    footer(frame, Some(if CAN_TYPE { "respon" } else { "tanca" }), true);
}

fn ago(status: &Status, epoch: Option<u32>) -> String {
    match (epoch, status.time) {
        (Some(then), Some((now, _))) if now >= then => {
            let seconds = now - then;
            match seconds {
                0..=119 => "fa un moment".into(),
                120..=7199 => format!("fa {} min", seconds / 60),
                7200..=172_799 => format!("fa {} h", seconds / 3600),
                _ => format!("fa {} dies", seconds / 86_400),
            }
        }
        (Some(then), _) => crate::clock::short_date_time(then),
        (None, _) => "desconeguda".into(),
    }
}

fn draw_peers(frame: &mut [u8], status: &Status, peers: &[Peer], selected: usize) {
    let title = match status.network { Network::Meshtastic => "Nodes", Network::MeshCore => "Contactes" };
    header(frame, status, title);
    if peers.is_empty() {
        line(frame, 0, "Encara no n'hi ha cap.");
        line(frame, 2, "Apareixen quan s'escolta el");
        line(frame, 3, "seu anunci per ràdio.");
        footer(frame, None, true);
        return;
    }
    let rows = (FOOTER_TOP - BODY_TOP) / ROW;
    let first = selected.saturating_sub(rows - 1);
    for (offset, peer) in peers.iter().enumerate().skip(first).take(rows) {
        let y = BODY_TOP + (offset - first) * ROW;
        let mark = if peer.favourite { "*" } else if peer.can_direct { "+" } else { " " };
        let text = format!("{mark}{}", peer.name);
        if offset == selected { rectangle(frame, 0, y - 1, WIDTH, ROW, true); }
        draw_text(frame, 2, y, &text.chars().take(COLUMNS + 1).collect::<String>(), &MEDIUM, offset != selected);
    }
    footer(frame, Some("detall"), true);
}

fn draw_peer(frame: &mut [u8], status: &Status, peer: &Peer) {
    header(frame, status, &peer.short.chars().take(14).collect::<String>());
    let mut rows = vec![
        peer.name.clone(),
        format!("Id: !{:08x}", peer.id),
        format!("Tipus: {}", peer.kind),
        format!("Activitat: {}", ago(status, peer.last_heard)),
    ];
    rows.push(match (peer.hops, peer.snr) {
        (Some(hops), Some(snr)) => format!("{hops} salts · SNR {snr} dB"),
        (Some(hops), None) => format!("{hops} salts"),
        (None, Some(snr)) => format!("SNR {snr} dB"),
        (None, None) => "Salts i senyal: desconeguts".into(),
    });
    rows.push(format!("Seguretat: {}", peer.security));
    if peer.favourite { rows.push("Preferit".into()); }
    let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
    for (index, text) in rows_of(&refs).iter().enumerate() {
        line(frame, index, text);
    }
    footer(frame, peer.can_direct.then_some("directe"), true);
}

/// Parteix les línies que no hi caben, per paraules.
fn rows_of(lines: &[&str]) -> Vec<String> {
    lines.iter().flat_map(|text| if text.is_empty() { vec![String::new()] } else { wrap(text, COLUMNS) }).collect()
}

fn draw_confirm(frame: &mut [u8], status: &Status, title: &str, lines: &[&str], accept: &str) {
    header(frame, status, title);
    for (index, text) in rows_of(lines).iter().enumerate() {
        line(frame, index, text);
    }
    footer(frame, Some(accept), true);
}

fn draw_info(frame: &mut [u8], status: &Status, title: &str, lines: &[&str], accept: Option<&str>) {
    header(frame, status, title);
    for (index, text) in rows_of(lines).iter().enumerate() {
        line(frame, index, text);
    }
    footer(frame, accept, true);
}

fn draw_network(frame: &mut [u8], status: &Status, confirm: bool) {
    let next = network_name(other(status.network));
    if confirm {
        draw_confirm(frame, status, "Canviar de xarxa", &[
            &format!("De {} a {next}.", network_name(status.network)),
            "Es cancel·len les emissions pendents.",
            "Es conserven identitats, canals, contactes i missatges.",
            &format!("Torna a connectar l'app de {next}."),
        ], "canvia");
    } else {
        draw_info(frame, status, "Xarxa", &[
            &format!("Activa: {}", network_name(status.network)),
            &format!("Disponible: {next}"),
            "",
            "Un sol transceptor SX1262: només s'escolta una xarxa cada vegada.",
        ], Some(&format!("a {next}")));
    }
}

fn degrees(value_e7: i32) -> String {
    let sign = if value_e7 < 0 { "-" } else { "" };
    let absolute = value_e7.unsigned_abs();
    format!("{sign}{}.{:05}", absolute / 10_000_000, absolute % 10_000_000 / 100)
}

fn draw_gps(frame: &mut [u8], status: &Status) {
    let state = match (&status.gps.view, status.gps.enabled) {
        (Some(GpsView::Fix), _) => "GPS FIX",
        (Some(GpsView::Searching), _) => "GPS CERCANT",
        (_, true) => "GPS INICIALITZANT",
        _ => "GPS APAGAT",
    };
    let mut rows = vec![state.to_string()];
    match status.gps.position {
        Some((lat, lon, altitude, sats)) if status.gps.view == Some(GpsView::Fix) => {
            rows.push(format!("Lat: {}", degrees(lat)));
            rows.push(format!("Lon: {}", degrees(lon)));
            rows.push(format!("Altitud: {altitude} m"));
            rows.push(format!("Satèl·lits: {sats}"));
        }
        _ => rows.push("Sense posició actual.".into()),
    }
    rows.push(format!("Hora: {}", time_label(status)));
    rows.push(match status.gps.update_secs {
        0 => "Lectura: contínua".to_string(),
        secs if secs >= 300 => format!("Lectura: cada {} min (s'apaga entre lectures)", secs / 60),
        secs => format!("Lectura: cada {secs} s"),
    });
    if status.network == Network::Meshtastic {
        rows.push(match status.gps.smart_m {
            Some(metres) => format!("Posició intel·ligent: en moure's {metres} m"),
            None => "Posició intel·ligent: no".to_string(),
        });
    }
    let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
    draw_info(frame, status, "GPS", &refs, Some(if status.gps.enabled { "apaga" } else { "encén" }));
}

const RADIO_PROFILES: [&str; 8] = [
    "MeshCore Catalunya", "Meshtastic SFNarrow", "Meshtastic LongFast",
    "Personalitzat (app)", "Envia un anunci MeshCore",
    "Afegeix Barcelona", "Afegeix Test", "Afegeix Bots",
];

fn draw_radio(frame: &mut [u8], status: &Status) {
    let available = status.duty_budget_ms.saturating_sub(status.duty_used_ms);
    draw_info(frame, status, "Ràdio", &[
        &format!("Xarxa: {}", network_name(status.network)),
        &status.radio,
        &format!("Potència conduïda: {} dBm", status.tx_dbm),
        "(sense el guany de l'antena)",
        "Cicle de treball (10 %/h):",
        &format!("usat {} s · lliure {} s", status.duty_used_ms / 1000, available / 1000),
        "Subbanda 869,4-869,65 MHz (UE 2025/105).",
    ], Some("perfil"));
}

fn draw_battery(frame: &mut [u8], status: &Status) {
    let mut rows = vec![format!("Estat: {}", battery_label(status.battery))];
    match status.battery {
        Battery::Discharging { percent, .. } if percent <= crate::battery::CRITICAL_PERCENT => rows.push("BATERIA CRÍTICA".into()),
        Battery::Discharging { percent, .. } if percent <= crate::battery::LOW_PERCENT => rows.push("Bateria baixa".into()),
        _ => {}
    }
    rows.extend([
        "El % és una estimació per la tensió (corba oficial del M5).".into(),
        "Amb USB no es dona cap %: la tensió de càrrega no és la càrrega real.".into(),
    ]);
    let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
    draw_info(frame, status, "Bateria", &refs, None);
}

fn draw_stats(frame: &mut [u8], status: &Status, confirm: bool) {
    if confirm {
        let network = match status.network { Network::Meshtastic => "Meshtastic", Network::MeshCore => "MeshCore" };
        draw_confirm(frame, status, "Esborrar bústia?", &[
            &format!("S'esborraran els missatges de {network}, també els no llegits."),
            "Els preferits i l'altra xarxa es conserven. No es pot desfer.",
        ], "esborra");
        return;
    }
    draw_info(frame, status, "Estadístiques", &[
        &format!("Trames rebudes: {}", status.rx_frames),
        &format!("Missatges desats: {}", status.messages),
        &format!("No llegits: {}", status.unread),
        &format!("Temps a l'aire (1 h): {} s", status.duty_used_ms / 1000),
        &format!("Temps en marxa: {} h {} min", status.uptime_s / 3600, status.uptime_s % 3600 / 60),
        &format!("Arrencades: {}", status.boots),
        "Comptadors des de l'arrencada, excepte els missatges.",
    ], Some("esborra bústia"));
}

fn draw_bluetooth(frame: &mut [u8], status: &Status, confirm: bool) {
    let name = match status.network { Network::Meshtastic => "GuaitaMesh-CP", Network::MeshCore => "MeshCore-GuaitaCP" };
    if confirm {
        draw_confirm(frame, status, "Oblidar vincles?", &[
            "S'esborraran TOTS els mòbils aparellats. Caldrà tornar a aparellar-los amb el PIN.",
            "Identitats, canals i missatges NO s'esborren.",
        ], "oblida");
        return;
    }
    let state = match status.ble {
        Ble::Off => "apagat",
        Ble::Waiting => "visible, esperant l'app",
        Ble::Connected => "app connectada",
    };
    draw_info(frame, status, "Bluetooth", &[
        &format!("Nom: {name}"),
        &format!("Estat: {state}"),
        "El PIN surt a la pantalla només mentre s'aparella.",
    ], Some("oblida vincles"));
}

fn draw_system(frame: &mut [u8], status: &Status) {
    let fingerprint = status.fingerprint.map_or("--".to_string(), |print| {
        format!("{:02x}{:02x}{:02x}{:02x}", print[0], print[1], print[2], print[3])
    });
    draw_info(frame, status, "Sistema", &[
        &format!("Versió: {}", status.version),
        if CAN_TYPE { "Cardputer ADV · ESP32-S3" } else { "ThinkNode M5 · ESP32-S3" },
        &format!("RAM interna lliure: {} KB", status.heap_internal / 1024),
        &format!("Bústia: {} / {} KB", status.storage_kb.0, status.storage_kb.1),
        &format!("Empremta PKI: {fingerprint}"),
        &format!("Arrencades: {}", status.boots),
        &format!("USB: {}", status.usb.map_or("consola de diagnòstic".to_string(), |client| format!("API {client}"))),
    ], CAN_TYPE.then_some("posa l'hora"));
}

fn draw_pin(frame: &mut [u8], status: &Status) {
    header(frame, status, "Aparellament");
    draw_text(frame, 4, 34, "PIN Bluetooth:", &MEDIUM, true);
    let pin = format!("{:06}", status.pin);
    crate::thinknode_m5_graphics::text(frame, 28, 60, &pin, 4, true);
    if CAN_TYPE {
        draw_text(frame, 4, 96, "Introdueix-lo al mòbil.", &MEDIUM, true);
        draw_text(frame, 4, 112, "Desapareix en acabar.", &MEDIUM, true);
    } else {
        draw_text(frame, 4, 110, "Introdueix-lo al mòbil.", &MEDIUM, true);
        draw_text(frame, 4, 128, "Desapareix en acabar", &MEDIUM, true);
        draw_text(frame, 4, 143, "l'aparellament.", &MEDIUM, true);
    }
}

fn draw_compose(frame: &mut [u8], status: &Status, to: &str, text: &str) {
    header(frame, status, "Escriu");
    line(frame, 0, to);
    rectangle(frame, 0, BODY_TOP + ROW - 1, WIDTH, 1, true);
    let shown = format!("{text}_");
    let lines = wrap(&shown, COLUMNS);
    let room = LIST_ROWS.saturating_sub(2).max(1);
    // Es mostra el final: el cursor sempre és visible.
    for (offset, text) in lines.iter().skip(lines.len().saturating_sub(room)).enumerate() {
        line(frame, 1 + offset, text);
    }
    // El comptador va a la línia del destinatari, no a la capçalera (hi ha la bateria).
    let count = format!("{}/{MAX_FREE}", text.len());
    let x = WIDTH - 4 - text_width(&count, &SMALL);
    rectangle(frame, x - 4, BODY_TOP, WIDTH - x + 4, ROW - 2, false);
    draw_text(frame, x, BODY_TOP + 2, &count, &SMALL, true);
    footer(frame, Some("revisa"), true);
}

fn draw_passphrase(frame: &mut [u8], status: &Status, set: bool, length: usize) {
    header(frame, status, "Contrasenya");
    let lines: [&str; 3] = if set {
        ["Nova contrasenya per xifrar", "la còpia de la microSD.", "Mínim 6 caràcters."]
    } else {
        ["Còpia xifrada a la microSD.", "Escriu la contrasenya per", "recuperar identitats i dades."]
    };
    for (index, text) in lines.iter().enumerate() {
        line(frame, index, text);
    }
    line(frame, 4, &format!("> {}_", "*".repeat(length.min(30))));
    footer(frame, Some("accepta"), true);
}

/// Totes les pantalles amb unes dades d'exemple (captures de l'emulador).
#[allow(dead_code)]
pub fn catalog(status: &Status, inbox: Vec<Message>, peers: Vec<Peer>) -> Vec<(&'static str, Vec<u8>)> {
    // Cardputer ADV: pantalla de 240 × 135.
    let blank = || vec![0xff; WIDTH * HEIGHT / 8];
    let mut ui = Ui::new();
    ui.set_inbox(inbox);
    ui.set_peers(peers);
    let mut out = Vec::new();
    let mut shot = |ui: &mut Ui, name: &'static str, screen: Screen, state: &Status, custom: &str| {
        ui.screen = screen;
        ui.custom = custom.to_string();
        let mut frame = blank();
        ui.draw(&mut frame, state, 0);
        out.push((name, frame));
    };
    let reply = "Rebut! Arribo en 10 minuts, guardeu-me lloc.";
    shot(&mut ui, "01-inici", Screen::Home, status, "");
    shot(&mut ui, "02-menu", Screen::Menu(0), status, "");
    shot(&mut ui, "03-bustia", Screen::Inbox(0), status, "");
    shot(&mut ui, "04-lectura", Screen::Read(0, 0), status, "");
    shot(&mut ui, "05-respon", Screen::Compose(ComposeFor::ReplyDirect(0xa1b2_c3d4)), status, reply);
    shot(&mut ui, "06-respon-confirmacio", Screen::ReplyConfirm(0xa1b2_c3d4), status, reply);
    shot(&mut ui, "07-missatges-rapids", Screen::Quick(FREE), status, "");
    shot(&mut ui, "08-escriu", Screen::Compose(ComposeFor::Channel), status, "Bon dia! Algú m'escolta des de Collserola?");
    shot(&mut ui, "09-desti", Screen::QuickTarget(FREE, 1), status, "Bon dia! Algú m'escolta des de Collserola?");
    shot(&mut ui, "10-confirmacio-envia", Screen::QuickConfirm(FREE, 0), status, "Bon dia! Algú m'escolta des de Collserola?");
    shot(&mut ui, "11-nodes", Screen::Peers(0), status, "");
    shot(&mut ui, "12-node", Screen::Peer(0), status, "");
    shot(&mut ui, "13-xarxa", Screen::Network(false), status, "");
    shot(&mut ui, "14-xarxa-confirmacio", Screen::Network(true), status, "");
    shot(&mut ui, "15-gps", Screen::Gps, status, "");
    shot(&mut ui, "16-radio", Screen::Radio, status, "");
    shot(&mut ui, "17-bluetooth", Screen::BtMenu(0), status, "");
    shot(&mut ui, "18-sistema", Screen::System, status, "");
    shot(&mut ui, "19-posa-hora", Screen::SetClock, status, "2026-12-16 08:30");
    shot(&mut ui, "20-mode", Screen::Mode(0), status, "");
    shot(&mut ui, "21-estadistiques", Screen::Stats(false), status, "");
    shot(&mut ui, "22-credits", Screen::Credits, status, "");
    ui.secret = "secret".into();
    shot(&mut ui, "23-contrasenya", Screen::Passphrase(true), status, "");
    ui.secret.clear();
    let mut meshcore = status.clone();
    meshcore.network = Network::MeshCore;
    meshcore.radio = "869,618 MHz · SF7 · 62.5 kHz · CR4/6".into();
    meshcore.channels = vec![(0, "Public".into()), (1, "Catalunya".into())];
    meshcore.ble = Ble::Off;
    shot(&mut ui, "24-inici-meshcore-autonom", Screen::Home, &meshcore, "");
    shot(&mut ui, "25-radio-meshcore", Screen::Radio, &meshcore, "");
    let mut pin = status.clone();
    pin.pin = 482_913;
    shot(&mut ui, "26-pin-bluetooth", Screen::Home, &pin, "");
    // Gestió de canals i bústia amb submenú (dev.10).
    shot(&mut ui, "27-canals", Screen::Canals(1), &meshcore, "");
    ui.canal_name = "Pirineus".into();
    shot(&mut ui, "28-canals-nom", Screen::CanalNom(2), &meshcore, "");
    shot(&mut ui, "29-canals-clau", Screen::CanalClau(0), &meshcore, "");
    ui.canal_hex = "8b3387e9c5cdea6ac9e5edbaa115cd72".into();
    shot(&mut ui, "30-canals-hex", Screen::CanalHex(2), &meshcore, "");
    ui.canal_hex.clear();
    ui.canal_name.clear();
    shot(&mut ui, "31-bustia-canals", Screen::InboxCanals(0), status, "");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn sample_status() -> Status {
        Status {
            network: Network::Meshtastic, ble: Ble::Connected, pin: 0,
            battery: Battery::Discharging { mv: 3900, percent: 63 },
            gps: GpsInfo { enabled: true, view: Some(GpsView::Fix), position: Some((414_149_383, 21_702_417, 12, 7)),
                           update_secs: 600, smart_m: Some(100) },
            time: Some((1_797_197_400, TimeSource::Gps)), unread: 2, messages: 5, peers: 4,
            radio: "869,525 MHz · SF11 · 250 kHz".into(), tx_dbm: 0, duty_used_ms: 4_200, duty_budget_ms: 360_000,
            channels: vec![(0, "LongFast".into()), (1, "Família".into())], version: "2.0.0-dev.1", uptime_s: 3_725,
            boots: 9, heap_internal: 190_000, psram: 8_300_000, storage_kb: (8, 1984), rx_frames: 31,
            fingerprint: Some([0x6c, 0xe0, 0x6f, 0xab]), buzzer: true, mode: Mode::Normal, usb: None,
            light: Light::Temporary,
        }
    }

    fn peer(can_direct: bool) -> Peer {
        Peer { id: 0xa1b2_c3d4, name: "Refugi Renclusa".into(), short: "RENC".into(), last_heard: Some(1_797_197_000),
               hops: Some(2), snr: Some(-7), favourite: false, kind: "Client".into(), can_direct,
               security: "clau PKI coneguda".into() }
    }

    #[test]
    fn direct_message_needs_key_confirmation_and_transmit_mode() {
        let mut status = sample_status();
        let mut ui = Ui::new();
        ui.handle(Key::DownShort, &status);
        ui.handle(Key::DownShort, &status);
        ui.handle(Key::DownShort, &status); // Nodes.
        assert_eq!(ui.handle(Key::DownLong, &status), Action::LoadPeers);
        ui.set_peers(vec![peer(false), peer(true)]);
        ui.handle(Key::DownLong, &status); // Detall del primer (sense clau).
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None, "sense clau no hi ha directe");
        ui.handle(Key::UpLong, &status);
        ui.handle(Key::DownShort, &status);
        ui.handle(Key::DownLong, &status); // Detall del segon.
        ui.handle(Key::DownLong, &status); // Directe ràpid.
        ui.handle(Key::DownLong, &status); // Confirmació.
        status.mode = Mode::ReceiveOnly;
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None, "en mode només recepció no s'emet");
        status.mode = Mode::Normal;
        ui.handle(Key::DownShort, &status);
        ui.handle(Key::DownShort, &status);
        ui.handle(Key::DownShort, &status); // Nodes.
        ui.handle(Key::DownLong, &status);
        ui.handle(Key::DownShort, &status);
        ui.handle(Key::DownLong, &status);
        ui.handle(Key::DownLong, &status);
        ui.handle(Key::DownLong, &status);
        assert_eq!(ui.handle(Key::DownLong, &status),
                   Action::SendDirect { network: Network::Meshtastic, peer: 0xa1b2_c3d4, text: "Estic bé.".into() });
    }

    #[test]
    fn mode_screen_applies_selection() {
        let status = sample_status();
        let mut ui = Ui::new();
        for _ in 0..6 { ui.handle(Key::DownShort, &status); } // Menú → Mode (6a entrada).
        ui.handle(Key::DownLong, &status);
        ui.handle(Key::DownShort, &status);
        ui.handle(Key::DownShort, &status);
        assert_eq!(ui.handle(Key::DownLong, &status), Action::SetMode(Mode::ReceiveOnly));
        assert!(!Mode::ReceiveOnly.transmits() && !Mode::Silent.sounds() && Mode::Normal.sounds());
    }

    fn message(text: &str) -> Message {
        Message {
            network: Network::Meshtastic, direction: Direction::Received, flags: 0, protection: Protection::EndToEnd,
            delivery: Delivery::None, id: 1, peer: 0xa1b2_c3d4, channel: 0xff, hops: Some(1), rssi: Some(-97),
            snr: Some(-3), time_source: TimeSource::Sender, timestamp: 1_797_197_400, text: text.into(),
        }
    }

    #[test]
    fn quick_message_needs_confirmation() {
        let status = sample_status();
        let mut ui = Ui::new();
        assert_eq!(ui.handle(Key::DownShort, &status), Action::None); // Menú.
        ui.handle(Key::DownShort, &status); // Missatges ràpids.
        ui.handle(Key::DownLong, &status);
        ui.handle(Key::DownShort, &status); // «He arribat.»
        ui.handle(Key::DownLong, &status); // Destinació.
        ui.handle(Key::DownShort, &status); // Canal 1.
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None, "primer cal confirmar");
        assert_eq!(ui.handle(Key::DownLong, &status),
                   Action::SendQuick { network: Network::Meshtastic, channel: 1, text: "He arribat.".into() });
        assert!(ui.is_home());
    }

    #[test]
    fn network_switch_and_back_navigation() {
        let status = sample_status();
        let mut ui = Ui::new();
        ui.handle(Key::UpLong, &status);
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None);
        assert_eq!(ui.handle(Key::UpLong, &status), Action::None, "enrere des de la confirmació");
        ui.handle(Key::DownLong, &status);
        assert_eq!(ui.handle(Key::DownLong, &status), Action::SwitchNetwork(Network::MeshCore));
        assert!(ui.is_home());
    }

    #[test]
    fn reading_marks_as_read_and_lock_blocks_input() {
        let status = sample_status();
        let mut ui = Ui::new();
        assert_eq!(ui.handle(Key::DownLong, &status), Action::LoadInbox);
        ui.set_inbox(vec![message("Hola! Què tal la l·lúdica excursió a Montjuïc? Ça va."), message("Segon")]);
        let action = ui.handle(Key::DownLong, &status);
        assert!(matches!(action, Action::MarkRead(_)));
        // Tornar a obrir el mateix no torna a marcar-lo.
        ui.handle(Key::UpLong, &status);
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None);
        ui.toggle_lock();
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None);
        assert!(ui.is_home());
    }

    #[test]
    fn wrapping_keeps_words_and_catalan_characters() {
        let lines = wrap("La col·lecció d'àlbums és ençà i enllà del passadís", 20);
        assert!(lines.iter().all(|line| line.chars().count() <= 20));
        assert_eq!(lines.join(" "), "La col·lecció d'àlbums és ençà i enllà del passadís");
        assert_eq!(wrap("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
    }

    #[test]
    fn every_screen_draws_without_panicking() {
        let mut status = sample_status();
        let mut frame = vec![0xff; 200 * 200 / 8];
        let mut ui = Ui::new();
        ui.set_inbox(vec![message(&"text llarg ".repeat(30))]);
        ui.set_peers(vec![peer(true)]);
        for screen in [Screen::Peers(0), Screen::Peer(0), Screen::DirectQuick(0, 3), Screen::DirectConfirm(0, 1),
                       Screen::Mode(1), Screen::Home, Screen::Menu(12), Screen::Inbox(0), Screen::Read(0, 3), Screen::Quick(12),
                       Screen::QuickTarget(0, 1), Screen::QuickConfirm(0, 0), Screen::Network(false), Screen::Network(true),
                       Screen::Gps, Screen::Radio, Screen::Battery, Screen::Stats(false), Screen::Stats(true), Screen::Bluetooth(false),
                       Screen::Bluetooth(true), Screen::Sound, Screen::System, Screen::Credits] {
            ui.screen = screen;
            ui.draw(&mut frame, &status, 0);
            assert!(frame.iter().any(|byte| *byte != 0xff));
        }
        status.pin = 123_456;
        status.battery = Battery::Unknown;
        status.time = None;
        ui.draw(&mut frame, &status, 0);
    }
}

/// «2026-12-16 08:30» (hora local de Madrid) → UTC. `None` si no és vàlida.
fn parse_local_time(text: &str) -> Option<u32> {
    let digits: Vec<u32> = text.split(|c: char| !c.is_ascii_digit()).filter(|part| !part.is_empty())
        .map(|part| part.parse().ok()).collect::<Option<_>>()?;
    let [year, month, day, hour, minute] = digits[..] else { return None };
    if !(2024..=2099).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    let local = crate::clock::days_from_civil(i64::from(year), month, day) * 86_400 + i64::from(hour * 3600 + minute * 60);
    // L'hora local menys el desplaçament (calculat dues vegades pel canvi d'hora).
    let guess = (local - 3600) as u32;
    let utc = local - crate::clock::madrid_offset(guess);
    let utc = local - crate::clock::madrid_offset(utc as u32);
    u32::try_from(utc).ok()
}
