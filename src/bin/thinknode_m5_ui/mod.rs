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

pub const WIDTH: usize = 200;
/// Lletra del cos: 7×13 (abans 6×10, massa petita a l'E-Ink). 27 caràcters per línia.
const COLUMNS: usize = WIDTH / 7 - 1;
const BODY_TOP: usize = 22;
const ROW: usize = 15;
const FOOTER_TOP: usize = 176;
const LIST_ROWS: usize = 12;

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
    /// Crea o edita un canal de la xarxa activa. `hex`: clau manual en nibles
    /// hex; `None`: el firmware en genera una d'aleatòria de 16 bytes.
    SaveChannel { network: Network, index: u8, name: String, hex: Option<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry { Inbox, Quick, Peers, Channels, Network, Gps, Mode, Light, Radio, Battery, Stats, Bluetooth, Sound, System, Credits }

const MENU: [Entry; 15] = [
    Entry::Inbox, Entry::Quick, Entry::Peers, Entry::Channels, Entry::Network, Entry::Gps, Entry::Mode, Entry::Light, Entry::Radio,
    Entry::Battery, Entry::Stats, Entry::Bluetooth, Entry::Sound, Entry::System, Entry::Credits,
];

fn entry_label(entry: Entry, network: Network) -> &'static str {
    match entry {
        Entry::Inbox => "Bústia",
        Entry::Quick => "Missatges ràpids",
        Entry::Peers => match network { Network::Meshtastic => "Nodes", Network::MeshCore => "Contactes" },
        Entry::Channels => "Canals",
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
    /// Submenú de la bústia: canals amb missatges (índex de la llista).
    BustiaCanals(usize),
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
    /// Llista de ranures de canal de la xarxa activa.
    Channels(usize),
    ChannelName(u8),
    ChannelKey(u8),
    ChannelHex(u8),
    ChannelKeyShow(u8),
}

/// Jocs de caràcters per escriure amb dues tecles. L'últim és la marca ✓
/// d'acabat: després de cada acceptació el cursor torna al principi, i d'allí
/// la ✓ queda a un UpShort de distància.
const NAME_CHARS: usize = 64; // A–Z, a–z, 0–9, espai i ✓
fn name_char(i: usize) -> char {
    match i {
        0..=25 => (b'A' + i as u8) as char,
        26..=51 => (b'a' + (i - 26) as u8) as char,
        52..=61 => (b'0' + (i - 52) as u8) as char,
        62 => ' ',
        _ => '✓',
    }
}

const HEX_CHARS: usize = 17; // 0–9, a–f i ✓
fn hex_char(i: usize) -> char {
    if i == 16 { '✓' } else { b"0123456789abcdef"[i] as char }
}

/// Ranures de canal per xarxa (`companion::CHANNELS` i `CHANNEL_SLOTS`).
fn channel_slots(network: Network) -> usize {
    match network { Network::MeshCore => 4, Network::Meshtastic => 8 }
}

/// Longituds vàlides de clau manual (nibles hex) per xarxa.
fn key_hex_ok(network: Network, nibbles: usize) -> bool {
    match network {
        Network::MeshCore => nibbles == 32,                   // clau de 16 bytes
        // 16 o 32 bytes, i també 1 (2 nibles): la clau curta dels canals
        // comunitaris.
        Network::Meshtastic => matches!(nibbles, 2 | 32 | 64),
    }
}

const KEY_OPTIONS: [&str; 2] = ["Clau aleatòria", "Clau manual (hex)"];

/// Estat de l'editor de canals: nom i clau manual.
#[derive(Clone, Default)]
struct ChannelEditor {
    index: u8,
    typed: String,
    current: usize,
    key_option: usize,
    hex: String,
    hex_current: usize,
}

pub struct Ui {
    screen: Screen,
    pub locked: bool,
    /// Tots els missatges de la xarxa activa (per al submenú de canals).
    inbox_all: Vec<Message>,
    /// Canal filtrat a la llista `inbox` (`Some(0xff)` = directes).
    filter: Option<u8>,
    inbox: Vec<Message>,
    peers: Vec<Peer>,
    /// Missatge temporal (confirmacions) i fins quan es mostra.
    notice: Option<(String, u64)>,
    editor: ChannelEditor,
    key_shown: String,
}

impl Default for Ui {
    fn default() -> Self {
        Self::new()
    }
}

impl Ui {
    pub fn new() -> Self {
        Self { screen: Screen::Home, locked: false, inbox_all: Vec::new(), filter: None, inbox: Vec::new(),
               peers: Vec::new(), notice: None,
               editor: ChannelEditor::default(), key_shown: String::new() }
    }

    pub fn set_inbox(&mut self, messages: Vec<Message>) {
        self.inbox_all = messages;
        self.apply_filter();
        if let Screen::Inbox(selected) | Screen::Read(selected, _) = &mut self.screen {
            *selected = (*selected).min(self.inbox.len().saturating_sub(1));
        }
    }

    /// Reaplica el filtre del canal a la llista visible.
    fn apply_filter(&mut self) {
        self.inbox = match self.filter {
            None => self.inbox_all.clone(),
            Some(channel) => self.inbox_all.iter().filter(|message| message.channel == channel).cloned().collect(),
        };
    }

    /// La posició del canal filtrat a la llista del submenú.
    fn filter_index(&self, status: &Status) -> usize {
        let channels = bustia_channels(status, &self.inbox_all);
        self.filter.and_then(|channel| channels.iter().position(|(c, _)| *c == channel)).unwrap_or(0)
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
        matches!(self.screen, Screen::BustiaCanals(_) | Screen::Inbox(_) | Screen::Read(..))
    }

    pub fn notify(&mut self, text: &str, until_ms: u64) {
        self.notice = Some((text.to_string(), until_ms));
    }

    /// Mostra la clau d'un canal desat o generada (ho crida el firmware).
    pub fn show_channel_key(&mut self, index: u8, hex: &str) {
        self.key_shown = hex.to_string();
        self.editor.index = index;
        self.screen = Screen::ChannelKeyShow(index);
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
        let wrap = |value: usize, len: usize, forward: bool| {
            if len == 0 { 0 } else if forward { (value + 1) % len } else { (value + len - 1) % len }
        };
        match (self.screen.clone(), key) {
            (Screen::Home, Key::DownShort | Key::UpShort) => self.screen = Screen::Menu(0),
            (Screen::Home, Key::DownLong) => {
                self.screen = Screen::BustiaCanals(0);
                return Action::LoadInbox;
            }
            (Screen::Home, Key::UpLong) => self.screen = Screen::Network(false),
            (Screen::Menu(index), Key::DownShort) => self.screen = Screen::Menu(wrap(index, MENU.len(), true)),
            (Screen::Menu(index), Key::UpShort) => self.screen = Screen::Menu(wrap(index, MENU.len(), false)),
            (Screen::Menu(_), Key::UpLong) => self.screen = Screen::Home,
            (Screen::Menu(index), Key::DownLong) => {
                self.screen = match MENU[index] {
                    Entry::Inbox => { self.screen = Screen::BustiaCanals(0); return Action::LoadInbox; }
                    Entry::Peers => { self.screen = Screen::Peers(0); return Action::LoadPeers; }
                    Entry::Channels => Screen::Channels(0),
                    Entry::Quick => Screen::Quick(0),
                    Entry::Network => Screen::Network(false),
                    Entry::Gps => Screen::Gps,
                    Entry::Mode => Screen::Mode(Mode::ALL.iter().position(|mode| *mode == status.mode).unwrap_or(0)),
                    Entry::Light => Screen::Light(Light::ALL.iter().position(|light| *light == status.light).unwrap_or(1)),
                    Entry::Radio => Screen::Radio,
                    Entry::Battery => Screen::Battery,
                    Entry::Stats => Screen::Stats(false),
                    Entry::Bluetooth => Screen::Bluetooth(false),
                    Entry::Sound => Screen::Sound,
                    Entry::System => Screen::System,
                    Entry::Credits => Screen::Credits,
                };
            }
            // Submenú de la bústia: tria el canal i obre'n els missatges.
            (Screen::BustiaCanals(index), Key::DownShort | Key::UpShort) => {
                let forward = matches!(key, Key::DownShort);
                let len = bustia_channels(status, &self.inbox_all).len();
                self.screen = Screen::BustiaCanals(wrap(index, len, forward));
            }
            (Screen::BustiaCanals(_), Key::UpLong) => self.screen = Screen::Menu(menu_index(Entry::Inbox)),
            (Screen::BustiaCanals(index), Key::DownLong) => {
                let channels = bustia_channels(status, &self.inbox_all);
                if let Some(&(channel, _)) = channels.get(index) {
                    self.filter = Some(channel);
                    self.apply_filter();
                    self.screen = Screen::Inbox(0);
                }
            }
            (Screen::Inbox(index), Key::DownShort | Key::UpShort) => {
                let forward = matches!(key, Key::DownShort);
                self.screen = Screen::Inbox(wrap(index, self.inbox.len(), forward));
            }
            (Screen::Inbox(_), Key::UpLong) => {
                let index = self.filter_index(status);
                self.screen = Screen::BustiaCanals(index);
            }
            (Screen::Inbox(index), Key::DownLong) => {
                if let Some(message) = self.inbox.get(index) {
                    self.screen = Screen::Read(index, 0);
                    if message.direction == Direction::Received && message.flags & crate::mailbox::FLAG_READ == 0 {
                        let key = message.key();
                        if let Some(message) = self.inbox.get_mut(index) { message.flags |= crate::mailbox::FLAG_READ; }
                        // La marca també va a la llista completa: el filtre la
                        // reconstrueix d'allí en tornar a obrir el canal.
                        if let Some(message) = self.inbox_all.iter_mut().find(|candidate| candidate.key() == key) {
                            message.flags |= crate::mailbox::FLAG_READ;
                        }
                        return Action::MarkRead(key);
                    }
                }
            }
            (Screen::Read(index, page), Key::DownShort) => {
                let pages = self.inbox.get(index).map_or(1, read_pages);
                self.screen = Screen::Read(index, (page + 1).min(pages - 1));
            }
            (Screen::Read(index, page), Key::UpShort) => self.screen = Screen::Read(index, page.saturating_sub(1)),
            (Screen::Read(index, _), Key::UpLong | Key::DownLong) => self.screen = Screen::Inbox(index),
            (Screen::Quick(index), Key::DownShort) => self.screen = Screen::Quick(wrap(index, QUICK.len(), true)),
            (Screen::Quick(index), Key::UpShort) => self.screen = Screen::Quick(wrap(index, QUICK.len(), false)),
            (Screen::Quick(_), Key::UpLong) => self.screen = Screen::Menu(menu_index(Entry::Quick)),
            (Screen::Quick(index), Key::DownLong) => self.screen = Screen::QuickTarget(index, 0),
            (Screen::QuickTarget(quick, target), Key::DownShort) =>
                self.screen = Screen::QuickTarget(quick, wrap(target, status.channels.len(), true)),
            (Screen::QuickTarget(quick, target), Key::UpShort) =>
                self.screen = Screen::QuickTarget(quick, wrap(target, status.channels.len(), false)),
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
                return Action::SendQuick { network: status.network, channel, text: QUICK[quick].to_string() };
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
            // Canals de la xarxa activa.
            (Screen::Channels(index), Key::DownShort) => {
                let slots = channel_slots(status.network);
                self.screen = Screen::Channels(wrap(index, slots, true));
            }
            (Screen::Channels(index), Key::UpShort) => {
                let slots = channel_slots(status.network);
                self.screen = Screen::Channels(wrap(index, slots, false));
            }
            (Screen::Channels(_), Key::UpLong) => self.screen = Screen::Menu(menu_index(Entry::Channels)),
            (Screen::Channels(index), Key::DownLong) => {
                // El canal 0 de Meshtastic és el primari: el governa el perfil.
                let editable = status.network != Network::Meshtastic || index > 0;
                if editable {
                    self.editor.index = index as u8;
                    // Sense preomplir: si el nom acaba buit, es conserva l'actual
                    // (preomplir + cancel·lar buida atrapava el nom per sempre).
                    self.editor.typed.clear();
                    self.editor.current = 0;
                    self.editor.key_option = 0;
                    self.screen = Screen::ChannelName(index as u8);
                }
            }
            // Nom del canal: curta gira el caràcter, baix llarg l'accepta i
            // avança; la ✓ acaba (sense nom nou, es conserva l'actual).
            (Screen::ChannelName(_), Key::DownShort | Key::UpShort) => {
                let forward = matches!(key, Key::DownShort);
                self.editor.current = if forward {
                    (self.editor.current + 1) % NAME_CHARS
                } else {
                    (self.editor.current + NAME_CHARS - 1) % NAME_CHARS
                };
            }
            (Screen::ChannelName(index), Key::DownLong) => {
                if name_char(self.editor.current) == '✓' {
                    // Acabat: sense nom nou, es conserva l'actual si n'hi ha.
                    if self.editor.typed.is_empty() {
                        if let Some((_, name)) = status.channels.iter().find(|(slot, _)| *slot as usize == usize::from(index)) {
                            for c in name.chars().take(11) {
                                self.editor.typed.push(c);
                            }
                        }
                    }
                    self.screen = if self.editor.typed.is_empty() {
                        Screen::Channels(usize::from(index))
                    } else {
                        Screen::ChannelKey(index)
                    };
                } else if self.editor.typed.len() < 11 {
                    self.editor.typed.push(name_char(self.editor.current));
                    self.editor.current = 0;
                }
            }
            (Screen::ChannelName(index), Key::UpLong) => {
                self.editor.typed.pop();
                if self.editor.typed.is_empty() {
                    self.screen = Screen::Channels(usize::from(index));
                }
            }
            // Tria de clau.
            (Screen::ChannelKey(_), Key::DownShort | Key::UpShort) => {
                let forward = matches!(key, Key::DownShort);
                self.editor.key_option = if forward {
                    (self.editor.key_option + 1) % KEY_OPTIONS.len()
                } else {
                    (self.editor.key_option + KEY_OPTIONS.len() - 1) % KEY_OPTIONS.len()
                };
            }
            (Screen::ChannelKey(index), Key::DownLong) => {
                if self.editor.key_option == 0 {
                    return Action::SaveChannel { network: status.network, index: index, name: self.editor.typed.clone(), hex: None };
                }
                self.editor.hex.clear();
                self.editor.hex_current = 0;
                self.screen = Screen::ChannelHex(index);
            }
            (Screen::ChannelKey(_), Key::UpLong) => self.screen = Screen::ChannelName(self.editor.index),
            // Clau manual en nibles hex; la ✓ valida i desa.
            (Screen::ChannelHex(_), Key::DownShort | Key::UpShort) => {
                let forward = matches!(key, Key::DownShort);
                self.editor.hex_current = if forward {
                    (self.editor.hex_current + 1) % HEX_CHARS
                } else {
                    (self.editor.hex_current + HEX_CHARS - 1) % HEX_CHARS
                };
            }
            (Screen::ChannelHex(index), Key::DownLong) => {
                if hex_char(self.editor.hex_current) == '✓' {
                    if key_hex_ok(status.network, self.editor.hex.len()) {
                        return Action::SaveChannel { network: status.network, index: index,
                            name: self.editor.typed.clone(), hex: Some(self.editor.hex.clone()) };
                    }
                } else if self.editor.hex.len() < 64 {
                    self.editor.hex.push(hex_char(self.editor.hex_current));
                    self.editor.hex_current = 0;
                }
            }
            (Screen::ChannelHex(_), Key::UpLong) => {
                self.editor.hex.pop();
                if self.editor.hex.is_empty() {
                    self.screen = Screen::ChannelKey(self.editor.index);
                }
            }
            // Clau desada o generada: qualsevol tecla torna a la llista.
            (Screen::ChannelKeyShow(index), _) => self.screen = Screen::Channels(usize::from(index)),
            (Screen::Gps, Key::DownLong) => return Action::SetGps(!status.gps.enabled),
            (Screen::Bluetooth(false), Key::DownLong) => self.screen = Screen::Bluetooth(true),
            (Screen::Bluetooth(true), Key::DownLong) => {
                self.screen = Screen::Bluetooth(false);
                return Action::ForgetBonds;
            }
            (Screen::Bluetooth(true), Key::UpLong) => self.screen = Screen::Bluetooth(false),
            (Screen::Stats(false), Key::DownLong) => self.screen = Screen::Stats(true),
            (Screen::Stats(true), Key::DownLong) => {
                self.screen = Screen::Stats(false);
                return Action::ClearInbox(status.network);
            }
            (Screen::Stats(true), Key::UpLong) => self.screen = Screen::Stats(false),
            (Screen::Sound, Key::DownLong) => return Action::SetBuzzer(!status.buzzer),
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
            (Screen::DirectQuick(peer, quick), Key::DownShort) => self.screen = Screen::DirectQuick(peer, wrap(quick, QUICK.len(), true)),
            (Screen::DirectQuick(peer, quick), Key::UpShort) => self.screen = Screen::DirectQuick(peer, wrap(quick, QUICK.len(), false)),
            (Screen::DirectQuick(peer, _), Key::UpLong) => self.screen = Screen::Peer(peer),
            (Screen::DirectQuick(peer, quick), Key::DownLong) => self.screen = Screen::DirectConfirm(peer, quick),
            (Screen::DirectConfirm(peer, quick), Key::UpLong) => self.screen = Screen::DirectQuick(peer, quick),
            (Screen::DirectConfirm(..), Key::DownLong) if !status.mode.transmits() => {
                self.screen = Screen::Home;
                self.notice = Some(("Mode només recepció".into(), u64::MAX));
            }
            (Screen::DirectConfirm(peer, quick), Key::DownLong) => {
                self.screen = Screen::Home;
                if let Some(target) = self.peers.get(peer) {
                    return Action::SendDirect { network: status.network, peer: target.id, text: QUICK[quick].to_string() };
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
                | Screen::Bluetooth(false) | Screen::Sound | Screen::System | Screen::Credits) => {
                let entry = match screen {
                    Screen::Gps => Entry::Gps, Screen::Radio => Entry::Radio, Screen::Battery => Entry::Battery,
                    Screen::Stats(_) => Entry::Stats, Screen::Bluetooth(_) => Entry::Bluetooth, Screen::Sound => Entry::Sound,
                    Screen::System => Entry::System, _ => Entry::Credits,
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
                draw_list(frame, status, "Directe ràpid", &QUICK, *quick, "tria", Some(name));
            }
            Screen::DirectConfirm(peer, quick) => {
                let target = self.peers.get(*peer).cloned().unwrap_or_default();
                draw_confirm(frame, status, "Enviar directe?", &[
                    &format!("«{}»", QUICK[*quick]),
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
            Screen::BustiaCanals(index) => {
                let channels = bustia_channels(status, &self.inbox_all);
                if channels.is_empty() {
                    draw_info(frame, status, "Bústia", &[
                        &format!("Cap missatge de {}.", network_name(status.network)),
                        "",
                        "Els textos rebuts i enviats es desen aquí",
                        "i es conserven en reiniciar.",
                    ], None);
                } else {
                    let labels: Vec<String> = channels.iter()
                        .map(|(channel, count)| format!("{} · {}", bustia_label(status, *channel), count))
                        .collect();
                    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
                    draw_list(frame, status, "Bústia", &labels, *index, "obre", None);
                }
            }
            Screen::Inbox(index) => draw_inbox(frame, status, &self.inbox, *index, self.filter),
            Screen::Read(index, page) => match self.inbox.get(*index) {
                Some(message) => draw_message(frame, status, message, *page),
                None => draw_inbox(frame, status, &self.inbox, 0, self.filter),
            },
            Screen::Quick(index) => draw_list(frame, status, "Missatges ràpids", &QUICK, *index, "tria", None),
            Screen::QuickTarget(quick, target) => {
                let names: Vec<String> = status.channels.iter().map(|(index, name)| format!("Canal {index}: {name}")).collect();
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                draw_list(frame, status, "Destinació", &names, *target, "tria", Some(QUICK[*quick]));
            }
            Screen::QuickConfirm(quick, channel) => {
                let name = status.channels.iter().find(|(index, _)| index == channel).map_or("", |(_, name)| name.as_str());
                draw_confirm(frame, status, "Enviar?", &[
                    &format!("«{}»", QUICK[*quick]),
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
            Screen::Channels(index) => {
                let slots = channel_slots(status.network);
                let labels: Vec<String> = (0..slots).map(|slot| {
                    status.channels.iter().find(|(c, _)| *c as usize == slot)
                        .map_or_else(|| format!("{slot}: lliure"), |(_, name)| format!("{slot}: {name}"))
                }).collect();
                let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
                draw_list(frame, status, "Canals", &labels, *index, "detall", None);
            }
            Screen::ChannelName(index) => {
                let shown: String = self.editor.typed.chars()
                    .chain([name_char(self.editor.current)])
                    .take(COLUMNS - 5).collect();
                let title = format!("Canal {} · nom", index);
                let name_line = format!("Nom: {shown}");
                // Amb l'editor buit, recorda el nom actual (es conserva si
                // s'acaba sense escriure'n cap).
                let actual = if self.editor.typed.is_empty() {
                    status.channels.iter().find(|(slot, _)| *slot as usize == usize::from(*index))
                        .map_or_else(String::new, |(_, name)| format!("Actual: {name}"))
                } else {
                    String::new()
                };
                draw_info(frame, status, &title, &[
                    name_line.as_str(), actual.as_str(),
                    "Curt: caràcter · Baix llarg: accepta",
                    "La ✓ acaba (dalt a l'inici)",
                    "Dalt llarg: esborra / torna",
                ], None);
            }
            Screen::ChannelKey(index) => {
                let title = format!("Canal {} · clau", index);
                draw_list(frame, status, &title, &KEY_OPTIONS, self.editor.key_option, "tria",
                          Some(self.editor.typed.as_str()));
            }
            Screen::ChannelHex(index) => {
                let tail: String = self.editor.hex.chars().rev().take(COLUMNS - 7).collect::<String>().chars().rev().collect();
                let shown = format!("{tail}{}", hex_char(self.editor.hex_current));
                let note = match status.network {
                    Network::MeshCore => "32 nibles (16 bytes)",
                    Network::Meshtastic => "2, 32 o 64 nibles",
                };
                let valid = key_hex_ok(status.network, self.editor.hex.len());
                let title = format!("Canal {} · clau", index);
                let key_line = format!("Clau: {shown}");
                let count = format!("{} nibles escrits", self.editor.hex.len());
                let warn = format!("! cal {note}");
                draw_info(frame, status, &title, &[
                    key_line.as_str(), "",
                    if valid { count.as_str() } else { warn.as_str() },
                    note,
                    "Curt: nibble · Baix llarg: accepta",
                    "La ✓ desa (dalt a l'inici)",
                    "Dalt llarg: esborra / torna",
                ], None);
            }
            Screen::ChannelKeyShow(index) => {
                let lines: Vec<String> = wrap(&self.key_shown, COLUMNS);
                let title = format!("Clau del canal {}", index);
                let mut all: Vec<&str> = lines.iter().map(String::as_str).collect();
                all.push("");
                all.push("La clau completa va al registre sèrie.");
                draw_info(frame, status, &title, &all, None);
            }
            Screen::Battery => draw_battery(frame, status),
            Screen::Stats(confirm) => draw_stats(frame, status, *confirm),
            Screen::Bluetooth(confirm) => draw_bluetooth(frame, status, *confirm),
            Screen::Sound => draw_info(frame, status, "So", &[
                &format!("Brunzidor: {}", if status.buzzer { "actiu" } else { "silenciat" }),
                "",
                "Avisa quan arriba un text nou (un cop per missatge).",
            ], Some(if status.buzzer { "silencia" } else { "activa" })),
            Screen::System => draw_system(frame, status),
            Screen::Credits => draw_info(frame, status, "Crèdits", &[
                "GuaitaMesh 2.1",
                "Autora:",
                "Júlia Rosell Saldaña",
                "",
                "Firmware lliure (AGPLv3), basat en LunarCore.",,
                "No afiliat a Meshtastic, MeshCore ni Elecrow.",
                "Lletra X11 (domini públic).",
            ], None),
        }
        if let Some((text, until)) = &self.notice {
            if now_ms < *until {
                rectangle(frame, 8, 80, 184, 34, true);
                rectangle(frame, 10, 82, 180, 30, false);
                let width = text_width(text, &MEDIUM);
                draw_text(frame, 100usize.saturating_sub(width / 2), 92, text, &MEDIUM, true);
            }
        }
        if self.locked {
            rectangle(frame, 0, FOOTER_TOP, WIDTH, 24, false);
            rectangle(frame, 0, FOOTER_TOP, WIDTH, 1, true);
            draw_text(frame, 4, FOOTER_TOP + 3, "Botons bloquejats.", &SMALL, true);
            draw_text(frame, 4, FOOTER_TOP + 13, "Mantén dalt+baix 2 s: obre", &SMALL, true);
        }
    }
}

fn other(network: Network) -> Network {
    match network {
        Network::MeshCore => Network::Meshtastic,
        Network::Meshtastic => Network::MeshCore,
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
    battery_icon(frame, 180, 5, percent, external, false);
    if status.ble == Ble::Connected {
        // «B» de Bluetooth connectat.
        draw_text(frame, 170, 4, "B", &SMALL, false);
    }
}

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
            TimeSource::Rtc => "RTC",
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
    draw_text(frame, 196 - text_width("Companion", &SMALL), BODY_TOP + 2, "Companion", &SMALL, true);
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
    let rows = [
        format!("Bluetooth: {ble}"),
        format!("GPS: {gps}"),
        format!("Hora: {}", time_label(status)),
        format!("Missatges: {} nous / {}", status.unread, status.messages),
        format!("{peers}: {}", status.peers),
        format!("Ràdio: {}", status.radio.split(" · ").take(2).collect::<Vec<_>>().join(" ")),
        format!("Emissió: {} s lliures/h", available / 1000),
        format!("Bateria: {}", battery_label(status.battery)),
        match (status.usb, status.mode) {
            (Some(client), _) => format!("USB: client {client}"),
            (None, Mode::Normal) => String::new(),
            (None, mode) => format!("Mode: {}", mode.label()),
        },
    ];
    for (index, text) in rows.iter().enumerate() {
        line(frame, index + 1, text);
    }
    if status.unread > 0 {
        rectangle(frame, 0, BODY_TOP + 4 * ROW - 1, 2, ROW, true);
    }
    if !locked {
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

/// Canals amb missatges a la bústia (índex, quantitat); els directes al final.
fn bustia_channels(status: &Status, inbox: &[Message]) -> Vec<(u8, usize)> {
    let mut channels: Vec<u8> = Vec::new();
    for message in inbox {
        if !channels.contains(&message.channel) {
            channels.push(message.channel);
        }
    }
    // 0xff (directes) al final; la resta, en ordre índex.
    channels.sort_by_key(|channel| (*channel == 0xff, *channel));
    channels.into_iter().map(|channel| {
        let count = inbox.iter().filter(|message| message.channel == channel).count();
        (channel, count)
    }).collect()
}

/// Etiqueta d'un canal al submenú de la bústia.
fn bustia_label(status: &Status, channel: u8) -> String {
    if channel == 0xff {
        return "Directes".to_string();
    }
    let name = status.channels.iter().find(|(slot, _)| *slot == channel)
        .map_or_else(|| format!("C{channel}"), |(_, name)| name.clone());
    format!("Canal {channel}: {name}")
}

fn draw_inbox(frame: &mut [u8], status: &Status, inbox: &[Message], selected: usize, filter: Option<u8>) {
    let title = match filter {
        Some(channel) => format!("Bústia · {}", bustia_label(status, channel)),
        None => "Bústia".to_string(),
    };
    header(frame, status, &title);
    if inbox.is_empty() {
        line(frame, 0, "Cap missatge d'aquest canal.");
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

const READ_TEXT_ROWS: usize = 5;

fn read_pages(message: &Message) -> usize {
    wrap(&message.text, COLUMNS).len().div_ceil(READ_TEXT_ROWS).max(1)
}

/// Etiqueta del canal d'un missatge de grup. Els directes porten 0xff i no
/// tenen canal; sense nom conegut, el número ("C3").
fn channel_tag(status: &Status, message: &Message) -> Option<String> {
    if message.channel == 0xff {
        return None;
    }
    Some(status.channels.iter()
        .find(|(index, _)| *index == message.channel)
        .map_or_else(|| format!("C{}", message.channel), |(_, name)| name.clone()))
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
    // El canal surt sempre: al primer plany si no hi ha remitent conegut
    // (difusió), o a la línia de l'hora si el missatge ve d'un node.
    let tag = channel_tag(status, message);
    let peer = if message.peer == u32::MAX {
        match &tag {
            Some(tag) => format!("Canal {}: {tag}", message.channel),
            None => "Difusió".into(),
        }
    } else {
        format!("{} !{:08x}", if message.direction == Direction::Received { "De" } else { "A" }, message.peer)
    };
    line(frame, 0, &peer);
    let when = match (message.timestamp, message.time_source) {
        (0, _) | (_, TimeSource::None) => "Hora: desconeguda".into(),
        (epoch, TimeSource::Sender) => format!("{} (hora del remitent)", crate::clock::short_date_time(epoch)),
        (epoch, _) => crate::clock::short_date_time(epoch),
    };
    let when = match (&tag, message.peer != u32::MAX) {
        (Some(tag), true) => format!("{when} · {tag}"),
        _ => when,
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
        draw_text(frame, 160, BODY_TOP, &format!("{}/{}", page + 1, pages), &MEDIUM, true);
    }
    footer(frame, Some("tanca"), true);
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
    let name = match status.network { Network::Meshtastic => "GuaitaMesh-MT", Network::MeshCore => "MeshCore-Guaita" };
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
        "ThinkNode M5 · ESP32-S3",
        &format!("RAM interna lliure: {} KB", status.heap_internal / 1024),
        &format!("PSRAM lliure: {} KB", status.psram / 1024),
        &format!("Bústia: {} / {} KB", status.storage_kb.0, status.storage_kb.1),
        &format!("Empremta PKI: {fingerprint}"),
        &format!("Arrencades: {}", status.boots),
        &format!("USB: {}", status.usb.map_or("consola de diagnòstic".to_string(), |client| format!("API {client}"))),
    ], None);
}

fn draw_pin(frame: &mut [u8], status: &Status) {
    header(frame, status, "Aparellament");
    draw_text(frame, 4, 34, "PIN Bluetooth:", &MEDIUM, true);
    let pin = format!("{:06}", status.pin);
    crate::thinknode_m5_graphics::text(frame, 28, 60, &pin, 4, true);
    draw_text(frame, 4, 110, "Introdueix-lo al mòbil.", &MEDIUM, true);
    draw_text(frame, 4, 128, "Desapareix en acabar", &MEDIUM, true);
    draw_text(frame, 4, 143, "l'aparellament.", &MEDIUM, true);
}

/// Totes les pantalles amb unes dades d'exemple (captures de l'emulador).
#[allow(dead_code)]
pub fn catalog(status: &Status, inbox: Vec<Message>, peers: Vec<Peer>) -> Vec<(&'static str, Vec<u8>)> {
    let screens = [
        ("01-inici", Screen::Home), ("02-menu", Screen::Menu(0)), ("03-bustia", Screen::Inbox(0)),
        ("04-lectura", Screen::Read(0, 0)), ("05-missatges-rapids", Screen::Quick(1)),
        ("06-desti", Screen::QuickTarget(1, 0)), ("07-confirmacio-envia", Screen::QuickConfirm(1, 0)),
        ("08-xarxa", Screen::Network(false)), ("09-xarxa-confirmacio", Screen::Network(true)), ("10-gps", Screen::Gps),
        ("11-radio", Screen::Radio), ("12-bateria", Screen::Battery), ("13-estadistiques", Screen::Stats(false)),
        ("14-bluetooth", Screen::Bluetooth(false)), ("15-oblidar-vincles", Screen::Bluetooth(true)),
        ("16-so", Screen::Sound), ("17-sistema", Screen::System), ("18-credits", Screen::Credits),
        ("21-nodes", Screen::Peers(0)), ("22-node", Screen::Peer(0)), ("23-directe-rapid", Screen::DirectQuick(0, 0)),
        ("24-directe-confirmacio", Screen::DirectConfirm(0, 0)), ("25-mode", Screen::Mode(2)),
        ("26-llum", Screen::Light(1)), ("27-esborrar-bustia", Screen::Stats(true)),
    ];
    let mut ui = Ui::new();
    ui.set_inbox(inbox);
    ui.set_peers(peers);
    let mut out = Vec::new();
    for (name, screen) in screens {
        ui.screen = screen;
        let mut frame = vec![0xff; WIDTH * WIDTH / 8];
        ui.draw(&mut frame, status, 0);
        out.push((name, frame));
    }
    let mut pin = status.clone();
    pin.pin = 482_913;
    let mut frame = vec![0xff; WIDTH * WIDTH / 8];
    ui.screen = Screen::Home;
    ui.draw(&mut frame, &pin, 0);
    out.push(("19-pin-bluetooth", frame));
    ui.locked = true;
    let mut frame = vec![0xff; WIDTH * WIDTH / 8];
    ui.draw(&mut frame, status, 0);
    out.push(("20-bloquejat", frame));
    ui.locked = false;
    // Variants que depenen de l'estat: perfils, MeshCore i GPS continu o apagat.
    let mut meshcore = status.clone();
    meshcore.network = Network::MeshCore;
    meshcore.radio = "869,618 MHz · SF7 · 62.5 kHz · CR4/6".into();
    meshcore.channels = vec![(0, "Public".into()), (1, "Catalunya".into())];
    let mut continuous = status.clone();
    continuous.gps.update_secs = 0;
    continuous.gps.smart_m = None;
    let mut gps_off = status.clone();
    gps_off.gps.enabled = false;
    gps_off.gps.view = None;
    gps_off.gps.position = None;
    let variants: [(&'static str, Screen, &Status); 8] = [
        ("35-submenú-bústia", Screen::BustiaCanals(0), status),
        ("28-perfils-radio", Screen::RadioProfiles(0), status),
        ("29-perfils-afegeix-canal", Screen::RadioProfiles(5), status),
        ("30-inici-meshcore", Screen::Home, &meshcore),
        ("31-radio-meshcore", Screen::Radio, &meshcore),
        ("32-perfils-meshcore-anunci", Screen::RadioProfiles(4), &meshcore),
        ("33-gps-continu", Screen::Gps, &continuous),
        ("34-gps-apagat", Screen::Gps, &gps_off),
    ];
    for (name, screen, state) in variants {
        ui.screen = screen;
        let mut frame = vec![0xff; WIDTH * WIDTH / 8];
        ui.draw(&mut frame, state, 0);
        out.push((name, frame));
    }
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
        for _ in 0..7 { ui.handle(Key::DownShort, &status); } // Menú → Mode (7a entrada, amb Canals al mig).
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

    /// Gira el caràcter actual fins a `target` i l'accepta (editor de nom).
    fn type_name(ui: &mut Ui, status: &Status, target: char) {
        let goal = (0..NAME_CHARS).find(|&i| name_char(i) == target).expect("caràcter al joc");
        let forward = (goal + NAME_CHARS - ui.editor.current) % NAME_CHARS;
        let backward = (ui.editor.current + NAME_CHARS - goal) % NAME_CHARS;
        if forward <= backward {
            for _ in 0..forward { ui.handle(Key::DownShort, status); }
        } else {
            for _ in 0..backward { ui.handle(Key::UpShort, status); }
        }
        assert_eq!(ui.handle(Key::DownLong, status), Action::None);
    }

    /// Escriu nibles hex a l'editor de clau manual.
    fn type_hex(ui: &mut Ui, status: &Status, nibbles: &str) {
        for target in nibbles.chars() {
            let goal = (0..HEX_CHARS).find(|&i| hex_char(i) == target).expect("nibble vàlid");
            let forward = (goal + HEX_CHARS - ui.editor.hex_current) % HEX_CHARS;
            let backward = (ui.editor.hex_current + HEX_CHARS - goal) % HEX_CHARS;
            if forward <= backward {
                for _ in 0..forward { ui.handle(Key::DownShort, status); }
            } else {
                for _ in 0..backward { ui.handle(Key::UpShort, status); }
            }
            assert_eq!(ui.handle(Key::DownLong, status), Action::None);
        }
    }

    /// Acaba el camp actual: després d'acceptar un caràcter el cursor queda
    /// al principi, i un UpShort porta a la ✓.
    fn finish_field(ui: &mut Ui, status: &Status) {
        ui.handle(Key::UpShort, status);
        ui.handle(Key::DownLong, status);
    }

    /// Del Home fins a la llista de canals (Menú → Canals).
    fn open_channels(ui: &mut Ui, status: &Status) {
        ui.handle(Key::DownShort, status); // Home → Menú
        for _ in 0..3 { ui.handle(Key::DownShort, status); } // Canals (4a entrada)
        assert_eq!(ui.handle(Key::DownLong, status), Action::None);
    }

    #[test]
    fn channel_create_meshtastic_random_key() {
        let mut status = sample_status();
        status.channels = vec![(0, "LongFast".into()), (1, "Família".into())];
        let mut ui = Ui::new();
        open_channels(&mut ui, &status);
        // El canal 0 és el primari: no s'edita.
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None);
        for _ in 0..2 { ui.handle(Key::DownShort, &status); } // ranura 2 (lliure)
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None);
        for c in "Test".chars() { type_name(&mut ui, &status, c); }
        // La ✓ (dalt a l'inici) acaba el nom.
        finish_field(&mut ui, &status);
        // Clau aleatòria (opció 0 per defecte).
        assert_eq!(ui.handle(Key::DownLong, &status),
                   Action::SaveChannel { network: Network::Meshtastic, index: 2, name: "Test".into(), hex: None });
    }

    #[test]
    fn channel_name_adopted_when_left_empty() {
        let mut status = sample_status(); // ranura 1 = "Família"
        let mut ui = Ui::new();
        open_channels(&mut ui, &status);
        ui.handle(Key::DownShort, &status); // ranura 1
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None);
        // Acaba de seguida sense escriure res: es conserva el nom actual.
        finish_field(&mut ui, &status);
        assert_eq!(ui.editor.typed.as_str(), "Família");
        assert_eq!(ui.handle(Key::DownLong, &status),
                   Action::SaveChannel { network: Network::Meshtastic, index: 1, name: "Família".into(), hex: None });
    }

    #[test]
    fn channel_edit_meshcore_manual_key() {
        let mut status = sample_status();
        status.network = Network::MeshCore;
        status.channels = vec![(0, "Public".into()), (1, "Catalunya".into())];
        let mut ui = Ui::new();
        open_channels(&mut ui, &status);
        // MeshCore: 4 ranures; dalt envolta cap a la 3.
        assert_eq!(ui.handle(Key::UpShort, &status), Action::None);
        for _ in 0..2 { ui.handle(Key::DownShort, &status); } // 3 → 0 → 1
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None); // ranura 1 ("Catalunya")
        for c in "Pirineus".chars() { type_name(&mut ui, &status, c); }
        finish_field(&mut ui, &status); // acaba el nom
        // Clau manual (opció 1).
        ui.handle(Key::DownShort, &status);
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None);
        let key = "00112233445566778899aabbccddeeff";
        type_hex(&mut ui, &status, key);
        // La ✓ desa.
        ui.handle(Key::UpShort, &status);
        assert_eq!(ui.handle(Key::DownLong, &status),
                   Action::SaveChannel { network: Network::MeshCore, index: 1, name: "Pirineus".into(), hex: Some(key.into()) });
    }

    #[test]
    fn channel_hex_length_is_validated() {
        let mut status = sample_status();
        status.network = Network::MeshCore;
        let mut ui = Ui::new();
        open_channels(&mut ui, &status);
        ui.handle(Key::DownLong, &status); // ranura 0 (MeshCore: editable)
        type_name(&mut ui, &status, 'T');
        finish_field(&mut ui, &status);
        ui.handle(Key::DownShort, &status); // clau manual
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None);
        type_hex(&mut ui, &status, "abcd");
        // 4 nibles: MeshCore en vol 32 → la ✓ no desa.
        finish_field(&mut ui, &status);
        assert!(matches!(ui.screen, Screen::ChannelHex(0)));
        // Torna enrere fins a buidar i cancel·la.
        for _ in 0..4 { ui.handle(Key::UpLong, &status); }
        assert!(matches!(ui.screen, Screen::ChannelKey(0)));
    }

    #[test]
    fn channel_editor_backspace_and_cancel() {
        let mut status = sample_status();
        let mut ui = Ui::new();
        open_channels(&mut ui, &status);
        for _ in 0..2 { ui.handle(Key::DownShort, &status); } // ranura 2 (lliure)
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None);
        type_name(&mut ui, &status, 'T');
        type_name(&mut ui, &status, 'e');
        assert_eq!(ui.editor.typed.as_str(), "Te");
        ui.handle(Key::UpLong, &status); // esborra
        assert_eq!(ui.editor.typed.as_str(), "T");
        ui.handle(Key::UpLong, &status); // buida → torna a la llista
        assert!(matches!(ui.screen, Screen::Channels(2)));
    }

    #[test]
    fn bustia_opens_a_channel_submenu() {
        let status = sample_status(); // Canals: LongFast (0) i Família (1).
        let mut first = message("canal 1");
        first.channel = 1;
        let mut direct = message("directe");
        direct.channel = 0xff;
        let mut zero = message("canal 0");
        zero.channel = 0;
        let mut second_zero = message("canal 0, el dos");
        second_zero.channel = 0;
        let inbox = vec![first, direct, zero, second_zero];

        // La llista: canals en ordre d'índex, directes al final, amb recompte.
        assert_eq!(bustia_channels(&status, &inbox), [(0, 2), (1, 1), (0xff, 1)]);

        let mut ui = Ui::new();
        ui.set_inbox(inbox);
        // Inici → llarg: al submenú.
        assert_eq!(ui.handle(Key::DownLong, &status), Action::LoadInbox);
        assert!(matches!(ui.screen, Screen::BustiaCanals(0)));

        // Obre el canal 1 (segon de la llista): només els seus missatges.
        ui.handle(Key::DownShort, &status);
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None);
        assert!(matches!(ui.screen, Screen::Inbox(0)));
        assert_eq!(ui.inbox.len(), 1);
        assert_eq!(ui.inbox[0].text, "canal 1");

        // Dalt llarg: torna al submenú, a la posició correcta.
        ui.handle(Key::UpLong, &status);
        assert!(matches!(ui.screen, Screen::BustiaCanals(1)));

        // I els directes (l'últim de la llista).
        ui.handle(Key::DownShort, &status);
        ui.handle(Key::DownLong, &status);
        assert_eq!(ui.inbox.len(), 1);
        assert_eq!(ui.inbox[0].text, "directe");

        // Es dibuixa sense pànic.
        let mut frame = vec![0xff; WIDTH * WIDTH / 8];
        ui.draw(&mut frame, &status, 0);
    }

    #[test]
    fn channels_appear_in_the_mailbox() {
        let status = sample_status(); // Canals: LongFast (0) i Família (1).
        // L'etiqueta pura: grup → nom; canal desconegut → número; directe → cap.
        let mut group = message("He arribat.");
        assert_eq!(channel_tag(&status, &group), None, "un directe (0xff) no té canal");
        group.channel = 1;
        assert_eq!(channel_tag(&status, &group).as_deref(), Some("Família"));
        group.channel = 5;
        assert_eq!(channel_tag(&status, &group).as_deref(), Some("C5"), "canal sense nom conegut");

        // Dibuix: la llista barreja grup i directe, i el detall cobreix els tres
        // casos (grup amb remitent, difusió de canal i directe).
        group.channel = 1;
        let direct = message("Estic bé.");
        let mut broadcast = message("Tot el món.");
        broadcast.peer = u32::MAX;
        broadcast.channel = 0;
        let inbox = vec![group.clone(), direct.clone()];
        let mut frame = vec![0xff; WIDTH * WIDTH / 8];
        draw_inbox(&mut frame, &status, &inbox, 1, None);
        for (message, page) in [(&group, 0), (&broadcast, 0), (&direct, 0)] {
            let mut frame = vec![0xff; WIDTH * WIDTH / 8];
            draw_message(&mut frame, &status, message, page);
            assert!(frame.iter().any(|&byte| byte != 0xff));
        }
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
        // El submenú s'obre primer: un llarg tria el canal (aquí, directes).
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None);
        let action = ui.handle(Key::DownLong, &status);
        assert!(matches!(action, Action::MarkRead(_)));
        // Tornar a obrir el mateix no torna a marcar-lo.
        ui.handle(Key::UpLong, &status);
        assert_eq!(ui.handle(Key::DownLong, &status), Action::None);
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
