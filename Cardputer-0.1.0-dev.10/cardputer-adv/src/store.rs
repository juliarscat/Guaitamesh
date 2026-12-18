//! Bústia persistent del Cardputer ADV (vegeu `src/mailbox.rs`).
//!
//! Amb microSD, la bústia és el fitxer `GUAITAMS/BUSTIA.BIN` de la targeta:
//! sobreviu a cada gravació des del Launcher. Sense targeta, va a la partició
//! interna `dades`. El format és el mateix (anell de sectors de 4 KB).
//!
//! Les xarxes hi deixen els missatges des de qualsevol tasca (també des del fil
//! de NimBLE) amb `record` i `delivery`, que només encuen l'operació a la RAM.
//! Les escriptures les fa `flush`, al bucle principal: la microSD comparteix
//! el bus SPI amb la ràdio, i així mai no s'hi accedeix alhora.
//!
//! Els textos es desen sense xifrar, com al ThinkNode M5.

pub use crate::mailbox::{Counts, Delivery, Direction, Message, Network, Protection, TimeSource};
use crate::mailbox::{Mailbox, DEFAULT_LIMIT};
use crate::record_store::{Error, Flash, SECTOR};
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::Mutex;

const LABEL: &[u8] = b"dades\0";
const PENDING: usize = 24;
/// Mida del fitxer de la bústia a la microSD: 2 MB (512 sectors).
pub const FILE_SIZE: usize = 2 * 1024 * 1024;

pub enum Storage {
    Partition(*const esp_idf_sys::esp_partition_t),
    File(std::fs::File),
}

// SAFETY: la taula de particions d'ESP-IDF és estàtica i immutable durant
// tota l'execució; el punter només s'usa amb les funcions esp_partition_*,
// que són segures entre fils. L'accés queda serialitzat pel Mutex `MAILBOX`.
unsafe impl Send for Storage {}

impl Storage {
    fn partition() -> Option<Self> {
        // SAFETY: LABEL acaba en NUL; la funció retorna NULL o una entrada estàtica.
        let partition = unsafe {
            esp_idf_sys::esp_partition_find_first(
                esp_idf_sys::esp_partition_type_t_ESP_PARTITION_TYPE_DATA,
                esp_idf_sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_ANY,
                LABEL.as_ptr().cast(),
            )
        };
        (!partition.is_null()).then_some(Self::Partition(partition))
    }

    /// Obre (o crea, ple de 0xFF) el fitxer de la bústia a la microSD.
    fn file(path: &str) -> std::io::Result<Self> {
        let mut file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        let length = file.metadata()?.len() as usize;
        if length < FILE_SIZE {
            file.seek(SeekFrom::Start(length as u64))?;
            let blank = vec![0xffu8; SECTOR];
            let mut written = length;
            while written < FILE_SIZE {
                let chunk = SECTOR.min(FILE_SIZE - written);
                file.write_all(&blank[..chunk])?;
                written += chunk;
            }
            file.sync_all()?;
        }
        Ok(Self::File(file))
    }
}

impl Flash for Storage {
    fn size(&self) -> usize {
        match self {
            // SAFETY: punter no nul obtingut de `esp_partition_find_first`.
            Self::Partition(partition) => unsafe { (**partition).size as usize },
            Self::File(_) => FILE_SIZE,
        }
    }

    fn read(&mut self, offset: usize, buffer: &mut [u8]) -> Result<(), Error> {
        match self {
            Self::Partition(partition) => {
                // SAFETY: el buffer és vàlid per a `len` bytes; ESP-IDF comprova els límits de la partició.
                let status = unsafe { esp_idf_sys::esp_partition_read(*partition, offset, buffer.as_mut_ptr().cast(), buffer.len()) };
                (status == 0).then_some(()).ok_or(Error::Flash)
            }
            Self::File(file) => file.seek(SeekFrom::Start(offset as u64)).and_then(|_| file.read_exact(buffer)).map_err(|_| Error::Flash),
        }
    }

    fn write(&mut self, offset: usize, data: &[u8]) -> Result<(), Error> {
        match self {
            Self::Partition(partition) => {
                // SAFETY: com a `read`.
                let status = unsafe { esp_idf_sys::esp_partition_write(*partition, offset, data.as_ptr().cast(), data.len()) };
                (status == 0).then_some(()).ok_or(Error::Flash)
            }
            // `sync_data` força l'escriptura a la targeta (f_sync de FAT): sense ell,
            // l'últim sector queda a la memòria i es perd si l'aparell es reinicia.
            Self::File(file) => file.seek(SeekFrom::Start(offset as u64))
                .and_then(|_| file.write_all(data)).and_then(|_| file.sync_data()).map_err(|_| Error::Flash),
        }
    }

    fn erase_sector(&mut self, offset: usize) -> Result<(), Error> {
        match self {
            Self::Partition(partition) => {
                // SAFETY: `offset` és múltiple de SECTOR dins de la partició.
                let status = unsafe { esp_idf_sys::esp_partition_erase_range(*partition, offset, SECTOR) };
                (status == 0).then_some(()).ok_or(Error::Flash)
            }
            Self::File(_) => self.write(offset, &[0xff; SECTOR]),
        }
    }
}

enum Operation {
    Record(Message),
    Delivery((Network, Direction, u32, u32), Delivery),
    Read(Network),
    MarkRead((Network, Direction, u32, u32)),
}

static MAILBOX: Mutex<Option<Mailbox<Storage>>> = Mutex::new(None);
static ON_CARD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static QUEUE: Mutex<heapless::Deque<Operation, PENDING>> = Mutex::new(heapless::Deque::new());

/// La bústia és a la microSD?
pub fn on_card() -> bool {
    ON_CARD.load(std::sync::atomic::Ordering::Relaxed)
}

/// Obre la bústia: el fitxer de la microSD si es dona, si no la partició `dades`.
pub fn init(card_file: Option<&str>) {
    let storage = match card_file.map(Storage::file) {
        Some(Ok(storage)) => {
            ON_CARD.store(true, std::sync::atomic::Ordering::Relaxed);
            storage
        }
        other => {
            if let Some(Err(error)) = other {
                log!("GuaitaMesh Cardputer | bústia: no s'ha pogut obrir el fitxer de la microSD ({error}); es fa servir la interna");
            }
            match Storage::partition() {
                Some(storage) => storage,
                None => {
                    log!("GuaitaMesh Cardputer | bústia: sense microSD ni partició «dades»: no es desarà l'historial");
                    return;
                }
            }
        }
    };
    let size = storage.size();
    match Mailbox::open(storage, DEFAULT_LIMIT) {
        Ok(mut mailbox) => {
            // Les cues d'emissió són a la RAM: el que esperava sortir o ser
            // confirmat abans del reinici ja no ho farà.
            match mailbox.expire_unfinished() {
                Ok(0) => {}
                Ok(count) => log!("GuaitaMesh Cardputer | bústia: {count} enviats sense confirmar abans del reinici → caducats"),
                Err(error) => log!("GuaitaMesh Cardputer | bústia: no s'han pogut marcar els caducats ({error:?})"),
            }
            let (mt, mc) = (mailbox.counts(Network::Meshtastic), mailbox.counts(Network::MeshCore));
            let (sectors, _) = mailbox.store_usage();
            log!("GuaitaMesh Cardputer | bústia oberta ({}) | {} KB, {sectors} sectors amb dades | Meshtastic {} ({} no llegits) | MeshCore {} ({} no llegits)",
                     if on_card() { "microSD" } else { "interna" }, size / 1024, mt.total, mt.unread, mc.total, mc.unread);
            if let Ok(mut slot) = MAILBOX.lock() { *slot = Some(mailbox); }
        }
        Err(error) => log!("GuaitaMesh Cardputer | bústia: error en obrir {error:?}"),
    }
}

fn enqueue(operation: Operation) {
    if let Ok(mut queue) = QUEUE.lock() {
        if queue.push_back(operation).is_err() {
            log!("GuaitaMesh Cardputer | bústia: cua plena, operació descartada");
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
            log!("GuaitaMesh Cardputer | bústia: historial de {network:?} esborrat ({count} missatges, preferits conservats: {keep_favourites})");
            Some(count)
        }
        Err(error) => {
            log!("GuaitaMesh Cardputer | bústia: error en esborrar l'historial {error:?}");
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
        let result = match operation {
            Operation::Record(message) => mailbox.record(&message).map(|_| ()),
            Operation::Delivery(key, state) => mailbox.set_delivery(key, state).map(|_| ()),
            Operation::MarkRead(key) => mailbox.set_flag(key, crate::mailbox::FLAG_READ, true).map(|_| ()),
            Operation::Read(network) => {
                let keys: Vec<_> = mailbox.list(network)
                    .filter(|entry| entry.key.1 == Direction::Received && entry.flags & crate::mailbox::FLAG_READ == 0)
                    .map(|entry| entry.key).collect();
                keys.into_iter().try_for_each(|key| mailbox.set_flag(key, crate::mailbox::FLAG_READ, true).map(|_| ()))
            }
        };
        if let Err(error) = result {
            log!("GuaitaMesh Cardputer | bústia: error {error:?}");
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
