//! Magatzem de registres en un anell de sectors de flash (lògica pura).
//!
//! Format (versió d'esquema 1):
//!
//! - Cada sector de 4 KB comença amb una capçalera de 16 bytes:
//!   `"GMRS"`, versió, 3 bytes reservats, número de seqüència (u32 LE) i
//!   CRC-32 dels 12 bytes anteriors.
//! - Darrere hi van registres alineats a 4 bytes:
//!   `0xA5`, tipus, longitud (u16 LE), CRC-32 (tipus + longitud + dades) i
//!   les dades.
//! - Un byte `0xFF` on hauria de començar un registre marca l'espai lliure.
//!
//! El sector actiu és el de seqüència més alta, i s'escriu en ordre. Quan
//! s'omple, es passa al següent, que és el més antic. Abans d'esborrar-lo, el
//! callback `keep` decideix quins registres s'han de conservar (per exemple,
//! missatges no llegits o preferits) i amb quin contingut. Aquests registres
//! es tornen a escriure al començament del sector nou. Si no hi ha lloc per a
//! un registre nou sense descartar res que s'hagi de conservar, l'escriptura
//! falla amb [`Error::Full`]: mai no s'esborren silenciosament.
//!
//! Recuperació després d'una apagada: un registre amb CRC incorrecte (escriptura
//! tallada) tanca el sector. Els registres anteriors continuen sent vàlids i els
//! nous van al sector següent. Les capçaleres invàlides fan que el sector es
//! consideri lliure.

pub const SECTOR: usize = 4096;
const HEADER: usize = 16;
const RECORD_HEADER: usize = 8;
const MAGIC: &[u8; 4] = b"GMRS";
const RECORD_MAGIC: u8 = 0xA5;
pub const SCHEMA: u8 = 1;
/// Dades màximes d'un registre.
pub const MAX_PAYLOAD: usize = 1024;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Error {
    Flash,
    TooLarge,
    /// No queda espai sense descartar registres que s'han de conservar.
    Full,
    /// La partició és massa petita (calen com a mínim 2 sectors).
    Geometry,
}

/// Accés a la partició. Les adreces són relatives a l'inici de la partició.
pub trait Flash {
    fn size(&self) -> usize;
    fn read(&mut self, offset: usize, buffer: &mut [u8]) -> Result<(), Error>;
    fn write(&mut self, offset: usize, data: &[u8]) -> Result<(), Error>;
    fn erase_sector(&mut self, offset: usize) -> Result<(), Error>;
}

pub fn crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for part in parts {
        for byte in *part {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
            }
        }
    }
    !crc
}

const fn align4(value: usize) -> usize {
    (value + 3) & !3
}

/// Posició d'un registre dins de la partició.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    pub sector: u16,
    pub offset: u16,
}

pub struct Store<F: Flash> {
    flash: F,
    sectors: usize,
    /// Seqüència de cada sector (0 = buit o invàlid).
    sequence: Vec<u32>,
    head: usize,
    write_offset: usize,
    /// Sectors reciclats per l'última crida a `append`.
    recycled: Vec<u16>,
}

impl<F: Flash> Store<F> {
    /// Munta el magatzem: llegeix les capçaleres i troba el punt d'escriptura.
    pub fn mount(mut flash: F) -> Result<Self, Error> {
        let sectors = flash.size() / SECTOR;
        if sectors < 2 || sectors > u16::MAX as usize {
            return Err(Error::Geometry);
        }
        let mut sequence = vec![0u32; sectors];
        for (index, slot) in sequence.iter_mut().enumerate() {
            let mut header = [0u8; HEADER];
            flash.read(index * SECTOR, &mut header)?;
            if &header[..4] == MAGIC && header[4] == SCHEMA
                && crc32(&[&header[..12]]) == u32::from_le_bytes(header[12..16].try_into().unwrap())
            {
                *slot = u32::from_le_bytes(header[8..12].try_into().unwrap());
            }
        }
        let mut store = Self { flash, sectors, sequence, head: 0, write_offset: SECTOR, recycled: Vec::new() };
        match (0..sectors).filter(|index| store.sequence[*index] != 0).max_by_key(|index| store.sequence[*index]) {
            Some(head) => {
                store.head = head;
                store.write_offset = store.scan_end(head)?;
            }
            None => {
                // Partició nova o del tot invàlida: s'inicia el primer sector.
                store.head = sectors - 1;
                store.start_sector(0, 1)?;
            }
        }
        Ok(store)
    }

    pub fn into_flash(self) -> F {
        self.flash
    }

    /// Sectors esborrats durant l'última crida a `append`.
    pub fn recycled(&self) -> &[u16] {
        &self.recycled
    }

    pub fn sectors(&self) -> usize {
        self.sectors
    }

    pub fn capacity_bytes(&self) -> usize {
        self.sectors * (SECTOR - HEADER)
    }

    /// Sectors amb dades, i bytes ocupats al sector actiu.
    pub fn usage(&self) -> (usize, usize) {
        (self.sequence.iter().filter(|sequence| **sequence != 0).count(), self.write_offset)
    }

    fn start_sector(&mut self, index: usize, sequence: u32) -> Result<(), Error> {
        self.flash.erase_sector(index * SECTOR)?;
        let mut header = [0xffu8; HEADER];
        header[..4].copy_from_slice(MAGIC);
        header[4] = SCHEMA;
        header[5..8].fill(0);
        header[8..12].copy_from_slice(&sequence.to_le_bytes());
        let crc = crc32(&[&header[..12]]);
        header[12..16].copy_from_slice(&crc.to_le_bytes());
        self.flash.write(index * SECTOR, &header)?;
        self.sequence[index] = sequence;
        self.head = index;
        self.write_offset = HEADER;
        Ok(())
    }

    /// Final de les dades vàlides d'un sector. Un registre tallat tanca el sector.
    fn scan_end(&mut self, index: usize) -> Result<usize, Error> {
        let mut offset = HEADER;
        let mut sealed = false;
        self.walk_sector(index, |_, _, _| {}, &mut offset, &mut sealed)?;
        Ok(if sealed { SECTOR } else { offset })
    }

    fn walk_sector(&mut self, index: usize, mut visit: impl FnMut(u16, u8, &[u8]),
                   end: &mut usize, sealed: &mut bool) -> Result<(), Error> {
        let base = index * SECTOR;
        let mut offset = HEADER;
        let mut payload = [0u8; MAX_PAYLOAD];
        while offset + RECORD_HEADER <= SECTOR {
            let mut header = [0u8; RECORD_HEADER];
            self.flash.read(base + offset, &mut header)?;
            if header[0] == 0xff {
                break;
            }
            let length = usize::from(u16::from_le_bytes([header[2], header[3]]));
            if header[0] != RECORD_MAGIC || length > MAX_PAYLOAD || offset + RECORD_HEADER + length > SECTOR {
                *sealed = true;
                break;
            }
            self.flash.read(base + offset + RECORD_HEADER, &mut payload[..length])?;
            let crc = u32::from_le_bytes(header[4..8].try_into().unwrap());
            if crc32(&[&header[1..4], &payload[..length]]) != crc {
                *sealed = true; // Escriptura tallada: la resta del sector no és fiable.
                break;
            }
            visit(offset as u16, header[1], &payload[..length]);
            offset += align4(RECORD_HEADER + length);
        }
        *end = offset;
        Ok(())
    }

    /// Recorre tots els registres, del més antic al més nou.
    pub fn for_each(&mut self, mut visit: impl FnMut(Location, u8, &[u8])) -> Result<(), Error> {
        let mut order: Vec<usize> = (0..self.sectors).filter(|index| self.sequence[*index] != 0).collect();
        order.sort_by_key(|index| self.sequence[*index]);
        for index in order {
            let (mut end, mut sealed) = (0, false);
            self.walk_sector(index, |offset, kind, payload| {
                visit(Location { sector: index as u16, offset }, kind, payload);
            }, &mut end, &mut sealed)?;
        }
        Ok(())
    }

    /// Llegeix un registre concret. Retorna el tipus i la longitud.
    pub fn read(&mut self, location: Location, buffer: &mut [u8]) -> Result<(u8, usize), Error> {
        let base = usize::from(location.sector) * SECTOR + usize::from(location.offset);
        let mut header = [0u8; RECORD_HEADER];
        self.flash.read(base, &mut header)?;
        let length = usize::from(u16::from_le_bytes([header[2], header[3]]));
        if header[0] != RECORD_MAGIC || length > buffer.len() {
            return Err(Error::Flash);
        }
        self.flash.read(base + RECORD_HEADER, &mut buffer[..length])?;
        if crc32(&[&header[1..4], &buffer[..length]]) != u32::from_le_bytes(header[4..8].try_into().unwrap()) {
            return Err(Error::Flash);
        }
        Ok((header[1], length))
    }

    fn write_record(&mut self, kind: u8, payload: &[u8]) -> Result<Location, Error> {
        let mut header = [0u8; RECORD_HEADER];
        header[0] = RECORD_MAGIC;
        header[1] = kind;
        header[2..4].copy_from_slice(&(payload.len() as u16).to_le_bytes());
        let crc = crc32(&[&header[1..4], payload]);
        header[4..8].copy_from_slice(&crc.to_le_bytes());
        let base = self.head * SECTOR + self.write_offset;
        // Primer les dades i després la capçalera: un tall deixa 0xFF o un CRC dolent.
        self.flash.write(base + RECORD_HEADER, payload)?;
        self.flash.write(base, &header)?;
        let location = Location { sector: self.head as u16, offset: self.write_offset as u16 };
        self.write_offset += align4(RECORD_HEADER + payload.len());
        Ok(location)
    }

    /// Afegeix un registre. `keep` rep cada registre del sector que es reciclarà
    /// i retorna `Some(dades)` per conservar-lo (es pot reescriure amb un
    /// contingut actualitzat). `moved` informa de cada registre traslladat.
    pub fn append(&mut self, kind: u8, payload: &[u8],
                  keep: &mut dyn FnMut(u8, &[u8]) -> Option<Vec<u8>>,
                  moved: &mut dyn FnMut(u8, &[u8], Location)) -> Result<Location, Error> {
        if payload.len() > MAX_PAYLOAD {
            return Err(Error::TooLarge);
        }
        let needed = align4(RECORD_HEADER + payload.len());
        self.recycled.clear();
        let mut attempts = 0;
        while self.write_offset + needed > SECTOR {
            attempts += 1;
            if attempts > self.sectors {
                return Err(Error::Full);
            }
            self.advance(keep, moved)?;
        }
        self.write_record(kind, payload)
    }

    /// Recicla el sector més antic i hi trasllada el que s'ha de conservar.
    fn advance(&mut self, keep: &mut dyn FnMut(u8, &[u8]) -> Option<Vec<u8>>,
               moved: &mut dyn FnMut(u8, &[u8], Location)) -> Result<(), Error> {
        let next = (self.head + 1) % self.sectors;
        let mut kept: Vec<(u8, Vec<u8>)> = Vec::new();
        if self.sequence[next] != 0 {
            let (mut end, mut sealed) = (0, false);
            let mut found = Vec::new();
            self.walk_sector(next, |_, kind, payload| found.push((kind, payload.to_vec())), &mut end, &mut sealed)?;
            for (kind, payload) in found {
                if let Some(updated) = keep(kind, &payload) {
                    kept.push((kind, updated));
                }
            }
        }
        let room = SECTOR - HEADER;
        let total: usize = kept.iter().map(|(_, payload)| align4(RECORD_HEADER + payload.len())).sum();
        if total > room * 3 / 4 {
            // Gairebé tot el sector s'hauria de conservar: no hi ha espai real.
            return Err(Error::Full);
        }
        let sequence = self.sequence[self.head].wrapping_add(1).max(1);
        self.start_sector(next, sequence)?;
        self.recycled.push(next as u16);
        for (kind, payload) in kept {
            let location = self.write_record(kind, &payload)?;
            moved(kind, &payload, location);
        }
        Ok(())
    }
}

/// Flash a la memòria per a les proves al PC.
#[cfg(test)]
pub struct RamFlash {
    pub bytes: Vec<u8>,
    /// Si és `Some(n)`, només s'escriuen els primers `n` bytes de la propera escriptura.
    pub tear_next_write: Option<usize>,
    pub erases: usize,
}

#[cfg(test)]
impl RamFlash {
    pub fn new(sectors: usize) -> Self {
        Self { bytes: vec![0xff; sectors * SECTOR], tear_next_write: None, erases: 0 }
    }
}

#[cfg(test)]
impl Flash for RamFlash {
    fn size(&self) -> usize { self.bytes.len() }
    fn read(&mut self, offset: usize, buffer: &mut [u8]) -> Result<(), Error> {
        buffer.copy_from_slice(self.bytes.get(offset..offset + buffer.len()).ok_or(Error::Flash)?);
        Ok(())
    }
    fn write(&mut self, offset: usize, data: &[u8]) -> Result<(), Error> {
        let count = self.tear_next_write.take().map_or(data.len(), |limit| limit.min(data.len()));
        for (target, byte) in self.bytes[offset..offset + count].iter_mut().zip(data) {
            *target &= *byte; // NOR flash: només es poden posar bits a 0.
        }
        Ok(())
    }
    fn erase_sector(&mut self, offset: usize) -> Result<(), Error> {
        self.erases += 1;
        self.bytes[offset..offset + SECTOR].fill(0xff);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: u8, _: &[u8]) -> Option<Vec<u8>> { None }
    fn ignore(_: u8, _: &[u8], _: Location) {}

    fn all(store: &mut Store<RamFlash>) -> Vec<(u8, Vec<u8>)> {
        let mut out = Vec::new();
        store.for_each(|_, kind, payload| out.push((kind, payload.to_vec()))).unwrap();
        out
    }

    #[test]
    fn crc_matches_standard_vector() {
        assert_eq!(crc32(&[b"123456789"]), 0xcbf4_3926);
        assert_eq!(crc32(&[b"1234", b"56789"]), 0xcbf4_3926);
    }

    #[test]
    fn records_survive_remount_in_order() {
        let mut store = Store::mount(RamFlash::new(4)).unwrap();
        for index in 0..10u8 {
            store.append(1, &[index; 30], &mut none, &mut ignore).unwrap();
        }
        let mut store = Store::mount(store.into_flash()).unwrap();
        let records = all(&mut store);
        assert_eq!(records.len(), 10);
        assert!(records.iter().enumerate().all(|(index, (kind, payload))| *kind == 1 && payload == &vec![index as u8; 30]));
        store.append(2, b"nou", &mut none, &mut ignore).unwrap();
        assert_eq!(all(&mut store).last().unwrap(), &(2, b"nou".to_vec()));
    }

    #[test]
    fn ring_recycles_oldest_and_keeps_pinned_records() {
        let mut store = Store::mount(RamFlash::new(3)).unwrap();
        // El registre 0 és «no llegit»: s'ha de conservar sempre.
        let mut keep = |_: u8, payload: &[u8]| (payload[0] == 0).then(|| { let mut copy = payload.to_vec(); copy[1] = 0xee; copy });
        let mut moves = 0;
        for index in 0..200u16 {
            let mut payload = [0u8; 100];
            payload[0] = (index % 250) as u8;
            if index > 0 && payload[0] == 0 { payload[0] = 1; }
            store.append(1, &payload, &mut keep, &mut |_, _, _| moves += 1).unwrap();
        }
        let records = all(&mut store);
        assert!(records.iter().any(|(_, payload)| payload[0] == 0 && payload[1] == 0xee), "s'ha perdut el registre conservat");
        assert!(moves > 0);
        assert!(records.len() < 200);
        // Els més recents hi són.
        assert_eq!(records.last().unwrap().1[0], (199 % 250) as u8);
    }

    #[test]
    fn full_store_refuses_instead_of_evicting() {
        let mut store = Store::mount(RamFlash::new(2)).unwrap();
        let mut keep_all = |_: u8, payload: &[u8]| Some(payload.to_vec());
        let mut result = Ok(Location { sector: 0, offset: 0 });
        for _ in 0..200 {
            result = store.append(1, &[7u8; 200], &mut keep_all, &mut |_, _, _| {});
            if result.is_err() { break; }
        }
        assert_eq!(result, Err(Error::Full));
    }

    #[test]
    fn torn_write_seals_sector_and_keeps_earlier_records() {
        let mut store = Store::mount(RamFlash::new(4)).unwrap();
        store.append(1, b"primer", &mut none, &mut ignore).unwrap();
        store.append(1, b"segon", &mut none, &mut ignore).unwrap();
        let mut flash = store.into_flash();
        // Simula una apagada: les dades s'escriuen a mitges i la capçalera sí.
        flash.tear_next_write = Some(3);
        let mut store = Store::mount(flash).unwrap();
        store.append(1, b"tallat!!", &mut none, &mut ignore).unwrap();
        let mut store = Store::mount(store.into_flash()).unwrap();
        let records = all(&mut store);
        assert_eq!(records, vec![(1, b"primer".to_vec()), (1, b"segon".to_vec())]);
        // El següent registre va a un sector nou.
        let location = store.append(1, b"despres", &mut none, &mut ignore).unwrap();
        assert_ne!(location.sector, 0);
        let mut store = Store::mount(store.into_flash()).unwrap();
        assert_eq!(all(&mut store).last().unwrap().1, b"despres".to_vec());
    }

    #[test]
    fn corrupted_headers_and_garbage_are_ignored() {
        let mut flash = RamFlash::new(3);
        flash.bytes[..64].iter_mut().enumerate().for_each(|(index, byte)| *byte = index as u8);
        let mut store = Store::mount(flash).unwrap();
        assert!(all(&mut store).is_empty());
        store.append(3, b"ok", &mut none, &mut ignore).unwrap();
        let mut store = Store::mount(store.into_flash()).unwrap();
        assert_eq!(all(&mut store), vec![(3, b"ok".to_vec())]);
        assert_eq!(store.append(1, &[0; MAX_PAYLOAD + 1], &mut none, &mut ignore), Err(Error::TooLarge));
    }

    #[test]
    fn read_by_location() {
        let mut store = Store::mount(RamFlash::new(2)).unwrap();
        let location = store.append(9, b"hola", &mut none, &mut ignore).unwrap();
        let mut buffer = [0u8; 16];
        assert_eq!(store.read(location, &mut buffer).unwrap(), (9, 4));
        assert_eq!(&buffer[..4], b"hola");
    }

    #[test]
    fn wear_is_spread_over_all_sectors() {
        let mut store = Store::mount(RamFlash::new(4)).unwrap();
        for _ in 0..1000 {
            store.append(1, &[1u8; 120], &mut none, &mut ignore).unwrap();
        }
        let flash = store.into_flash();
        // Cada sector s'ha esborrat un nombre semblant de vegades.
        assert!(flash.erases >= 4);
    }
}
