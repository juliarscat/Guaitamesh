//! Entramat de les API sèrie oficials (lògica pura, provable al PC).
//!
//! - **Meshtastic** (`src/mesh/StreamAPI.cpp`, `1fb4262`): `0x94 0xC3`, longitud
//!   de 16 bits big-endian (màxim 512) i un `ToRadio`/`FromRadio`. Els clients
//!   envien abans 32 bytes `0xC3` per despertar el dispositiu, que s'ignoren.
//! - **MeshCore** (`src/helpers/ArduinoSerialInterface.cpp`, `b407b58`): el
//!   client envia `<`, longitud de 16 bits little-endian i l'ordre; el
//!   dispositiu respon amb `>`, longitud i la resposta. Màxim 172 bytes
//!   (`MAX_FRAME_SIZE`).
//!
//! Qualsevol altre byte fora d'una trama es descarta. Una longitud invàlida fa
//! tornar a buscar l'inici, de manera que una entrada malformada mai no bloqueja
//! el lector.

pub const MESHTASTIC_MAX: usize = 512;
pub const MESHCORE_MAX: usize = 172;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Meshtastic,
    MeshCore,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Frame {
    pub protocol: Protocol,
    pub payload: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    /// Rebut 0x94, s'espera 0xC3.
    MeshtasticStart,
    /// Capçalera de longitud: protocol, bytes llegits, valor parcial.
    Length(Protocol, u8, u16),
    Payload(Protocol, usize),
}

pub struct Parser {
    state: State,
    payload: Vec<u8>,
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

impl Parser {
    pub fn new() -> Self {
        Self { state: State::Idle, payload: Vec::new() }
    }

    /// Afegeix un byte. Retorna una trama quan n'acaba una de completa.
    pub fn push(&mut self, byte: u8) -> Option<Frame> {
        self.state = match self.state {
            State::Idle => match byte {
                0x94 => State::MeshtasticStart,
                b'<' => State::Length(Protocol::MeshCore, 0, 0),
                _ => State::Idle,
            },
            State::MeshtasticStart => match byte {
                0xC3 => State::Length(Protocol::Meshtastic, 0, 0),
                0x94 => State::MeshtasticStart,
                _ => State::Idle,
            },
            State::Length(protocol, 0, _) => State::Length(protocol, 1, u16::from(byte)),
            State::Length(protocol, _, first) => {
                let length = match protocol {
                    Protocol::Meshtastic => (first << 8) | u16::from(byte),
                    Protocol::MeshCore => first | (u16::from(byte) << 8),
                } as usize;
                let max = match protocol { Protocol::Meshtastic => MESHTASTIC_MAX, Protocol::MeshCore => MESHCORE_MAX };
                if length == 0 || length > max {
                    // Longitud impossible: no és una trama; es torna a sincronitzar.
                    if byte == 0x94 { State::MeshtasticStart } else { State::Idle }
                } else {
                    self.payload.clear();
                    State::Payload(protocol, length)
                }
            }
            State::Payload(protocol, length) => {
                self.payload.push(byte);
                if self.payload.len() == length {
                    self.state = State::Idle;
                    return Some(Frame { protocol, payload: std::mem::take(&mut self.payload) });
                }
                State::Payload(protocol, length)
            }
        };
        None
    }

    /// Hi ha una trama a mitges (per descartar-la si el client calla massa estona).
    pub fn busy(&self) -> bool {
        self.state != State::Idle
    }

    pub fn reset(&mut self) {
        self.state = State::Idle;
        self.payload.clear();
    }
}

/// Trama de sortida (`FromRadio` o resposta de MeshCore).
pub fn encode(protocol: Protocol, payload: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(payload.len() + 4);
    match protocol {
        Protocol::Meshtastic => {
            if payload.is_empty() || payload.len() > MESHTASTIC_MAX { return None; }
            out.extend_from_slice(&[0x94, 0xC3]);
            out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        Protocol::MeshCore => {
            if payload.is_empty() || payload.len() > MESHCORE_MAX { return None; }
            out.push(b'>');
            out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        }
    }
    out.extend_from_slice(payload);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(parser: &mut Parser, bytes: &[u8]) -> Vec<Frame> {
        bytes.iter().filter_map(|byte| parser.push(*byte)).collect()
    }

    #[test]
    fn meshtastic_frame_after_wake_bytes_and_noise() {
        let mut parser = Parser::new();
        let mut input = vec![0xC3; 32];
        input.extend_from_slice(b"text qualsevol\n");
        // ToRadio{want_config_id = 69420}
        input.extend_from_slice(&[0x94, 0xC3, 0x00, 0x04, 0x18, 0xac, 0x9e, 0x04]);
        let frames = feed(&mut parser, &input);
        assert_eq!(frames, vec![Frame { protocol: Protocol::Meshtastic, payload: vec![0x18, 0xac, 0x9e, 0x04] }]);
        assert!(!parser.busy());
    }

    #[test]
    fn meshcore_frames_back_to_back() {
        let mut parser = Parser::new();
        let input = [b'<', 2, 0, 22, 3, b'<', 1, 0, 5];
        let frames = feed(&mut parser, &input);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0], Frame { protocol: Protocol::MeshCore, payload: vec![22, 3] });
        assert_eq!(frames[1].payload, vec![5]);
    }

    #[test]
    fn invalid_lengths_resynchronise() {
        let mut parser = Parser::new();
        // Longitud 0 i longitud excessiva: no són trames.
        let mut input = vec![0x94, 0xC3, 0x00, 0x00, b'<', 0xff, 0xff];
        input.extend_from_slice(&[0x94, 0xC3, 0x02, 0x01]); // 513 > 512.
        input.extend_from_slice(&[b'<', 1, 0, 7]);
        let frames = feed(&mut parser, &input);
        assert_eq!(frames, vec![Frame { protocol: Protocol::MeshCore, payload: vec![7] }]);
    }

    #[test]
    fn fuzz_never_panics_and_roundtrips() {
        // Generador determinista: bytes a l'atzar no bloquegen ni fan petar el lector.
        let mut parser = Parser::new();
        let mut state = 0x1234_5678u32;
        for _ in 0..200_000 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let _ = parser.push(state as u8);
        }
        parser.reset();
        for protocol in [Protocol::Meshtastic, Protocol::MeshCore] {
            let payload: Vec<u8> = (0..100u8).collect();
            let encoded = encode(protocol, &payload).unwrap();
            // Les respostes MeshCore comencen per '>' (sortida); com a entrada el client fa servir '<'.
            let input: Vec<u8> = if protocol == Protocol::MeshCore {
                std::iter::once(b'<').chain(encoded[1..].iter().copied()).collect()
            } else { encoded };
            assert_eq!(feed(&mut parser, &input), vec![Frame { protocol, payload: payload.clone() }]);
        }
        assert!(encode(Protocol::MeshCore, &[0; 173]).is_none());
        assert!(encode(Protocol::Meshtastic, &[]).is_none());
    }
}
