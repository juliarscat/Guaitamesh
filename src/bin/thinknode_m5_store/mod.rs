//! Bústia persistent a la partició `dades` (vegeu `src/mailbox.rs`).
//!
//! Les xarxes hi deixen els missatges des de qualsevol tasca (també des del fil
//! de NimBLE) amb `record` i `delivery`, que només encuen l'operació a la RAM.
//! Les escriptures a la flash les fa `flush`, al bucle principal: així mai no
//! s'escriu la flash des d'un callback Bluetooth amb la pila justa.

pub use crate::mailbox::{Counts, Delivery, Direction, Message, Network, Protection, TimeSource};
use crate::mailbox::{Mailbox, DEFAULT_LIMIT, FLAG_APP};
use crate::record_store::{Error, Flash, SECTOR};
use std::sync::Mutex;

const LABEL: &[u8] = b"dades\0";
const PENDING: usize = 24;

pub struct Partition(*const esp_idf_sys::esp_partition_t);

// SAFETY: la taula de particions d'ESP-IDF és estàtica i immutable durant
// tota l'execució; el punter només s'usa amb les funcions esp_partition_*,
// que són segures entre fils. L'accés queda serialitzat pel Mutex `MAILBOX`.
unsafe impl Send for Partition {}

impl Partition {
    fn find() -> Option<Self> {
        // SAFETY: LABEL acaba en NUL; la funció retorna NULL o una entrada estàtica.
        let partition = unsafe {
            esp_idf_sys::esp_partition_find_first(
                esp_idf_sys::esp_partition_type_t_ESP_PARTITION_TYPE_DATA,
                esp_idf_sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_ANY,
                LABEL.as_ptr().cast(),
            )
        };
        (!partition.is_null()).then_some(Self(partition))
    }
}

impl Flash for Partition {
    fn size(&self) -> usize {
        // SAFETY: punter no nul obtingut de `esp_partition_find_first`.
        unsafe { (*self.0).size as usize }
    }

    fn read(&mut self, offset: usize, buffer: &mut [u8]) -> Result<(), Error> {
        // SAFETY: el buffer és vàlid per a `len` bytes; ESP-IDF comprova els límits de la partició.
        let status = unsafe { esp_idf_sys::esp_partition_read(self.0, offset, buffer.as_mut_ptr().cast(), buffer.len()) };
        (status == 0).then_some(()).ok_or(Error::Flash)
    }

    fn write(&mut self, offset: usize, data: &[u8]) -> Result<(), Error> {
        // SAFETY: com a `read`.
        let status = unsafe { esp_idf_sys::esp_partition_write(self.0, offset, data.as_ptr().cast(), data.len()) };
        (status == 0).then_some(()).ok_or(Error::Flash)
    }

    fn erase_sector(&mut self, offset: usize) -> Result<(), Error> {
        // SAFETY: `offset` és múltiple de SECTOR dins de la partició.
        let status = unsafe { esp_idf_sys::esp_partition_erase_range(self.0, offset, SECTOR) };
        (status == 0).then_some(()).ok_or(Error::Flash)
    }
}

enum Operation {
    Record(Message),
    Delivery((Network, Direction, u32, u32), Delivery),
    Read(Network),
    MarkRead((Network, Direction, u32, u32)),
    MarkApp((Network, Direction, u32, u32)),
}

type Key = (Network, Direction, u32, u32);

/// Reserva d'un missatge que l'app encara no ha confirmat a la bústia.
/// `Queued`: és a la cua de l'app. `Handed`: l'app ja l'ha llegit i la marca
/// encara no s'ha escrit. Així un mateix text no surt dues vegades.
#[derive(Clone, Copy)]
enum Hold {
    Queued,
    Handed,
}

struct Held {
    key: Key,
    state: Hold,
}

const HELD_CAP: usize = 32;
static HELD: Mutex<heapless::Vec<Held, HELD_CAP>> = Mutex::new(heapless::Vec::new());

fn held_state(key: Key) -> Option<Hold> {
    HELD.lock().ok().and_then(|held| held.iter().find(|item| item.key == key).map(|item| item.state))
}

static MAILBOX: Mutex<Option<Mailbox<Partition>>> = Mutex::new(None);
static QUEUE: Mutex<heapless::Deque<Operation, PENDING>> = Mutex::new(heapless::Deque::new());

/// Obre la bústia. Sense la partició `dades` (taula antiga) el dispositiu
/// funciona igual, però sense historial persistent.
pub fn init() {
    let Some(partition) = Partition::find() else {
        log!("GuaitaMesh 2.1 | bústia: no hi ha partició «dades» (cal la taula de particions v2)");
        return;
    };
    let size = partition.size();
    match Mailbox::open(partition, DEFAULT_LIMIT) {
        Ok(mut mailbox) => {
            // Les cues d'emissió són a la RAM: el que esperava sortir o ser
            // confirmat abans del reinici ja no ho farà.
            match mailbox.expire_unfinished() {
                Ok(0) => {}
                Ok(count) => log!("GuaitaMesh 2.1 | bústia: {count} enviats sense confirmar abans del reinici → caducats"),
                Err(error) => log!("GuaitaMesh 2.1 | bústia: no s'han pogut marcar els caducats ({error:?})"),
            }
            let (mt, mc) = (mailbox.counts(Network::Meshtastic), mailbox.counts(Network::MeshCore));
            let (sectors, _) = mailbox.store_usage();
            log!("GuaitaMesh 2.1 | bústia oberta | {} KB, {sectors} sectors amb dades | Meshtastic {} ({} no llegits) | MeshCore {} ({} no llegits)",
                     size / 1024, mt.total, mt.unread, mc.total, mc.unread);
            if let Ok(mut slot) = MAILBOX.lock() { *slot = Some(mailbox); }
        }
        Err(error) => log!("GuaitaMesh 2.1 | bústia: error en obrir {error:?}"),
    }
}

fn enqueue(operation: Operation) {
    if let Ok(mut queue) = QUEUE.lock() {
        if queue.push_back(operation).is_err() {
            log!("GuaitaMesh 2.1 | bústia: cua plena, operació descartada");
        }
    }
}

pub fn record(message: Message) {
    enqueue(Operation::Record(message));
}

pub fn delivery(key: (Network, Direction, u32, u32), state: Delivery) {
    enqueue(Operation::Delivery(key, state));
}

/// Marca com a llegits tots els missatges rebuts d'una xarxa.
#[allow(dead_code)]
pub fn mark_all_read(network: Network) {
    enqueue(Operation::Read(network));
}

/// Marca un missatge com a llegit.
pub fn mark_read(key: (Network, Direction, u32, u32)) {
    enqueue(Operation::MarkRead(key));
}

/// Reserva la clau mentre el missatge és a la cua de l'app.
/// `false` si ja n'hi ha 32 de reservades: qui crida ha d'esperar al següent cicle.
pub fn queue_for_app(key: Key) -> bool {
    let Ok(mut held) = HELD.lock() else { return false };
    if held.iter().any(|item| item.key == key) {
        return true;
    }
    held.push(Held { key, state: Hold::Queued }).is_ok()
}

/// L'app ja ha rebut el missatge. La marca es desa al cicle principal.
pub fn commit_app(key: Key) -> bool {
    let Ok(mut held) = HELD.lock() else { return false };
    if let Some(item) = held.iter_mut().find(|item| item.key == key) {
        item.state = Hold::Handed;
    } else if held.push(Held { key, state: Hold::Handed }).is_err() {
        return false;
    }
    drop(held);
    enqueue(Operation::MarkApp(key));
    true
}

/// Treu una reserva que l'app no ha arribat a llegir (cua plena o desconnexió).
pub fn release_queued(key: Key) {
    let Ok(mut held) = HELD.lock() else { return };
    if let Some(index) = held.iter().position(|item| item.key == key && matches!(item.state, Hold::Queued)) {
        held.remove(index);
    }
}

/// Allibera les reserves encara no lliurades d'una xarxa.
pub fn release_queued_network(network: Network) {
    let Ok(mut held) = HELD.lock() else { return };
    let mut index = 0;
    while index < held.len() {
        if held[index].key.0 == network && matches!(held[index].state, Hold::Queued) {
            held.remove(index);
        } else {
            index += 1;
        }
    }
}

/// Quan la marca ja és a la bústia, la reserva ja no cal.
pub fn prune_app_holds() {
    let handed: heapless::Vec<Key, HELD_CAP> = HELD.lock().ok().and_then(|held| {
        let mut keys = heapless::Vec::new();
        for item in held.iter().filter(|item| matches!(item.state, Hold::Handed)) {
            keys.push(item.key).ok()?;
        }
        Some(keys)
    }).unwrap_or_default();
    if handed.is_empty() {
        return;
    }
    let Ok(slot) = MAILBOX.lock() else { return };
    let Some(mailbox) = slot.as_ref() else { return };
    let mut done = heapless::Vec::<Key, HELD_CAP>::new();
    for key in handed {
        if mailbox.flags_of(key).is_some_and(|flags| flags & FLAG_APP != 0) {
            let _ = done.push(key);
        }
    }
    drop(slot);
    let Ok(mut held) = HELD.lock() else { return };
    let mut index = 0;
    while index < held.len() {
        if done.iter().any(|key| *key == held[index].key) {
            held.remove(index);
        } else {
            index += 1;
        }
    }
}

/// El missatge més antic que l'app encara no té, o `None`.
pub fn oldest_for_app(network: Network, direction: Option<Direction>) -> Option<Message> {
    let skip: heapless::Vec<Key, HELD_CAP> = HELD.lock().ok().and_then(|held| {
        let mut keys = heapless::Vec::new();
        for item in held.iter() {
            keys.push(item.key).ok()?;
        }
        Some(keys)
    }).unwrap_or_default();
    let mut slot = MAILBOX.lock().ok()?;
    let mailbox = slot.as_mut()?;
    let entry = *mailbox.next_for_app(network, direction, &skip)?;
    mailbox.load(&entry)
}

/// Els `limit` missatges més recents d'una xarxa (per a la pantalla). Abans
/// s'escriuen les operacions pendents perquè la llista sigui actual.
pub fn recent(network: Network, limit: usize) -> Vec<Message> {
    flush();
    let Ok(mut slot) = MAILBOX.lock() else { return Vec::new() };
    let Some(mailbox) = slot.as_mut() else { return Vec::new() };
    let entries: Vec<_> = mailbox.list(network).take(limit).copied().collect();
    entries.iter().filter_map(|entry| mailbox.load(entry)).collect()
}

/// Esborra l'historial d'una xarxa (bucle principal). Retorna quants
/// missatges s'han esborrat, o `None` si no hi ha bústia o ha fallat.
pub fn purge(network: Network, keep_favourites: bool) -> Option<usize> {
    flush();
    let mut slot = MAILBOX.lock().ok()?;
    match slot.as_mut()?.purge(network, keep_favourites) {
        Ok(count) => {
            log!("GuaitaMesh 2.1 | bústia: historial de {network:?} esborrat ({count} missatges, preferits conservats: {keep_favourites})");
            Some(count)
        }
        Err(error) => {
            log!("GuaitaMesh 2.1 | bústia: error en esborrar l'historial {error:?}");
            None
        }
    }
}

/// Escriu a la flash les operacions pendents (bucle principal).
pub fn flush() {
    loop {
        let Some(operation) = QUEUE.lock().ok().and_then(|mut queue| queue.pop_front()) else { return };
        let Ok(mut slot) = MAILBOX.lock() else { return };
        let Some(mailbox) = slot.as_mut() else { continue };
        let handed = match &operation {
            Operation::Record(message) => matches!(held_state(message.key()), Some(Hold::Handed)),
            _ => false,
        };
        let result = match operation {
            Operation::Record(mut message) => {
                // La marca pot haver-se encuat abans que el missatge (l'app l'ha
                // llegit al mateix cicle). Es desa ja lliurada.
                if handed { message.flags |= FLAG_APP; }
                mailbox.record(&message).map(|_| ())
            }
            Operation::Delivery(key, state) => mailbox.set_delivery(key, state).map(|_| ()),
            Operation::MarkRead(key) => mailbox.set_flag(key, crate::mailbox::FLAG_READ, true).map(|_| ()),
            Operation::MarkApp(key) => mailbox.set_flag(key, FLAG_APP, true).map(|_| ()),
            Operation::Read(network) => {
                let keys: Vec<_> = mailbox.list(network)
                    .filter(|entry| entry.key.1 == Direction::Received && entry.flags & crate::mailbox::FLAG_READ == 0)
                    .map(|entry| entry.key).collect();
                keys.into_iter().try_for_each(|key| mailbox.set_flag(key, crate::mailbox::FLAG_READ, true).map(|_| ()))
            }
        };
        if let Err(error) = result {
            log!("GuaitaMesh 2.1 | bústia: error {error:?}");
        }
    }
}

/// Espai de la bústia en KB: (ocupat, total).
pub fn storage_kb() -> (u32, u32) {
    MAILBOX.lock().ok().and_then(|slot| slot.as_ref().map(|mailbox| {
        let (sectors, _) = mailbox.store_usage();
        ((sectors * 4) as u32, mailbox.capacity_kb())
    })).unwrap_or((0, 0))
}

pub fn counts(network: Network) -> Counts {
    MAILBOX.lock().ok().and_then(|slot| slot.as_ref().map(|mailbox| mailbox.counts(network))).unwrap_or_default()
}

/// Hora per a un missatge nou: mai inventada.
pub fn now() -> (TimeSource, u32) {
    match crate::thinknode_m5_owner::epoch() {
        0 => (TimeSource::None, 0),
        epoch => (crate::thinknode_m5_owner::clock_source(), epoch),
    }
}
