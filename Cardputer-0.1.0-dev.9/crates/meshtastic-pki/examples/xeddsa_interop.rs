//! Eina de proves d'interoperabilitat XEdDSA (signar i verificar en hex).
//! `xeddsa_interop sign PRIVADA_X25519 MISSATGE` · `xeddsa_interop verify PUBLICA_X25519 MISSATGE SIGNATURA`
extern crate std;
use std::{env, vec::Vec};

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len() / 2).map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap()).collect()
}

fn hex(bytes: &[u8]) -> std::string::String {
    bytes.iter().map(|b| std::format!("{b:02x}")).collect()
}

fn main() {
    let args: Vec<_> = env::args().collect();
    let key: [u8; 32] = unhex(&args[2]).try_into().unwrap();
    let message = unhex(&args[3]);
    match args[1].as_str() {
        "sign" => {
            let signature = guaitamesh_meshtastic_pki::xeddsa::sign(&key, &message, &[0x5a; 64]);
            std::println!("pub {}", hex(&guaitamesh_meshtastic_pki::public_key(&key)));
            std::println!("sig {}", hex(&signature));
        }
        _ => {
            let ok = guaitamesh_meshtastic_pki::xeddsa::verify(&key, &message, &unhex(&args[4]));
            std::println!("verify {}", if ok { "OK" } else { "FAIL" });
        }
    }
}
