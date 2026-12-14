# GuaitaMesh

Firmware en Rust per a l'**Elecrow ThinkNode M5** (ESP32-S3, SX1262, E-Ink de
200 × 200, GPS, RTC). El mateix aparell funciona com a node **Meshtastic** o
com a node **MeshCore**. Es pot fer servir amb les apps oficials de cada xarxa,
per Bluetooth o per USB, o **sense mòbil**, amb la pantalla i els dos botons.


| Inici | Bústia | Lectura | Missatge ràpid | Nodes | Mode |
|---|---|---|---|---|---|
| ![Inici](captures/01-inici.png) | ![Bústia](captures/03-bustia.png) | ![Lectura](captures/04-lectura.png) | ![Confirmació](captures/07-confirmacio-envia.png) | ![Nodes](captures/21-nodes.png) | ![Mode](captures/25-mode.png) |

| Inici MeshCore | Ràdio MeshCore | GPS | Sistema | Esborrar bústia | Llum |
|---|---|---|---|---|---|
| ![Inici MeshCore](captures/30-inici-meshcore.png) | ![Ràdio MeshCore](captures/31-radio-meshcore.png) | ![GPS](captures/10-gps.png) | ![Sistema](captures/17-sistema.png) | ![Esborrar bústia](captures/27-esborrar-bustia.png) | ![Llum](captures/26-llum.png) |



**Documentació per a l'usuari:** [Manual d'usuari](MANUAL-USUARI.md).

## Què el fa diferent

- **Dues xarxes en un sol aparell.** Es canvia entre Meshtastic i MeshCore
  amb els botons. Cada xarxa conserva la seva identitat, els canals, els
  contactes i els missatges. No fa de passarel·la entre totes dues.
- **Ús autònom.** Sense mòbil pots:
  - llegir la bústia;
  - enviar missatges ràpids a un canal o directes a un node;
  - consultar nodes, GPS, ràdio, bateria i estadístiques;
  - canviar de xarxa i de mode, i oblidar els vincles Bluetooth.
- **Confirmació abans d'enviar.** Cada enviament des del M5 mostra primer una
  pantalla de confirmació, on es veu a qui va, per quina xarxa i amb quina
  protecció. L'acceptes tu amb el botó.
  - Això és diferent de la **confirmació de ràdio (ACK)**, que arriba després,
    si arriba, i diu que un node ha rebut el paquet.
  - La bústia mostra l'estat de cada enviat: pendent, retransmès per un veí,
    confirmat per ràdio, fallat o caducat.
  - Un ACK no vol dir que una persona l'hagi llegit.
- **Bústia persistent.** Els missatges sobreviuen a reinicis, apagades i
  canvis de xarxa. Cada missatge indica la seva **protecció real**:
  - extrem a extrem;
  - clau de canal;
  - clau pública;
  - sense xifrar.
- **Hora honesta.** Les hores venen del GPS, de l'app, del rellotge de bateria
  (RTC) o del remitent, i se n'indica la font. Si no n'hi ha cap, posa
  «desconeguda»: no se n'inventa cap.
- **Cicle de treball del 10 %**, compartit per totes dues xarxes. Sobreviu als
  reinicis i no es pot reiniciar canviant l'hora.
- **Tot en català,** amb accents, ç i l·l a la pantalla.
- **Binaris sense rutes personals.** Dues compilacions seguides del mateix
  codi, al mateix ordinador, han donat imatges amb SHA-256 idèntics. **Encara
  no s'ha comprovat** amb compilacions independents en altres ordinadors.

## Estat de les funcions

Llegenda:
- ✅ provat al ThinkNode M5;
- 🟡 provat al PC, pendent al maquinari;
- ⏳ pendent.

Els ✅ són de la **2.0 de camp**. La 2.1 parteix del mateix codi, però a la 2.1
només s'han repetit les proves d'arrencada i de canvi de xarxa.

| Funció | Meshtastic | MeshCore |
|---|---|---|
| App Android per Bluetooth (aparellament, sincronització, edició) | ✅ | ✅ |
| Clients oficials per USB (`meshtastic` CLI, `meshcore-cli`, biblioteca `meshcore`) | ✅ | ✅ |
| Enviament de text per ràdio | ✅ | ✅ |
| Recepció des d'altres nodes | 🟡 | 🟡 |
| Directes extrem a extrem | 🟡 PKI (vectors oficials ✅) | 🟡 ECDH |
| Signatures XEdDSA (nou a la 2.1) | 🟡 | — |
| Telemetria de bateria cap a l'app | ✅ CLI | ✅ biblioteca |
| Bústia, interfície E-Ink, missatges ràpids | ✅ arrencada; 🟡 ús complet | ✅ arrencada; 🟡 ús complet |
| GPS L76K (M5 v1.0) | ✅ | ✅ |
| GPS intermitent i posició intel·ligent (nou a la 2.1) | 🟡 | 🟡 |
| GPS AG3352 (M5 v2.0) | 🟡 | 🟡 |
| RTC PCF8563 | ✅ | ✅ |
| Apps iOS i clients web | ⏳ | ⏳ |

## Instal·lar

Necessites `esptool`, que s'instal·la amb `pip install esptool`. El port sol
ser `/dev/ttyUSB0` a Linux.

Comprova primer les sumes dels binaris:

```bash
cd firmware && sha256sum -c SHA256SUMS.txt
```

| Fitxer | Adreça | Contingut |
|---|---|---|
| `GuaitaMesh_ThinkNodeM5_V2_full.bin` | `0x0` | Imatge completa: carregador, taula de particions i aplicació |
| `GuaitaMesh_ThinkNodeM5_V2_bootloader.bin` | `0x0` | Carregador d'ESP-IDF 5.2.1 |
| `GuaitaMesh_ThinkNodeM5_V2_particions.bin` | `0x8000` | Taula de particions v2 ([`particions.csv`](firmware/particions.csv)) |
| `GuaitaMesh_ThinkNodeM5_V2_app.bin` | `0x10000` | Aplicació |

**Abans de res, fes una còpia de tota la flash.** Conté les teves identitats i
claus privades: guarda-la en un lloc segur i no la comparteixis mai.

```bash
esptool --chip esp32s3 -p /dev/ttyUSB0 read-flash 0 0x400000 copia-m5.bin
```

### Instal·lació des de zero

Per a un M5 nou o amb un altre firmware, com ara el Meshtastic oficial.
**S'esborra tot:** el GuaitaMesh crearà identitats noves. La imatge completa
inclou el carregador (bootloader), la taula de particions i l'aplicació.

```bash
esptool --chip esp32s3 -p /dev/ttyUSB0 erase-flash
```

```bash
esptool --chip esp32s3 -p /dev/ttyUSB0 --baud 460800 write-flash 0x0 GuaitaMesh_ThinkNodeM5_V2_full.bin
```

És equivalent a gravar les tres peces per separat:

```bash
esptool --chip esp32s3 -p /dev/ttyUSB0 --baud 460800 write-flash \
    0x0 GuaitaMesh_ThinkNodeM5_V2_bootloader.bin \
    0x8000 GuaitaMesh_ThinkNodeM5_V2_particions.bin \
    0x10000 GuaitaMesh_ThinkNodeM5_V2_app.bin
```


## Compilar

```bash
cargo install espup && espup install
. ~/export-esp.sh
bash boards/thinknode-m5/build.sh v2
bash boards/thinknode-m5/package.sh sortida v2
```

- La fita `v2` compila `src/bin/guaitamesh.rs` (binari `guaitamesh`).
- La compilació descarrega ESP-IDF 5.2.1, la versió fixada a `.cargo/config.toml`.
- Per comparar el teu binari amb el publicat, compila amb les mateixes versions
  de les eines i compara els SHA-256.

Proves al PC:

```bash
export RUSTUP_TOOLCHAIN=stable T=x86_64-unknown-linux-gnu
(cd crates/meshcore-wire && cargo test --target $T)
(cd crates/meshtastic-pki && cargo test --target $T)
(cd tools/host-tests && cargo test --target $T -- battery::tests airtime::tests record_store \
    mailbox meshtastic::phone_ meshtastic::rx gps_nmea clock::tests ui::tests serial_frames rtc_pcf8563)
```

## Estructura

| Ruta | Contingut |
|---|---|
| `src/bin/guaitamesh.rs` | Programa principal 2.1 |
| `src/bin/thinknode_m5_ui/` | Interfície E-Ink: pantalles, navegació, confirmacions |
| `src/bin/thinknode_m5_mt/`, `thinknode_m5_owner/` | Meshtastic: ràdio, PhoneAPI, PKI, nodes, configuració |
| `src/bin/thinknode_m5_meshcore/` | MeshCore companion: ordres, contactes, directes |
| `src/bin/thinknode_m5_store/`, `src/mailbox.rs`, `src/record_store.rs` | Bústia persistent a la partició `dades` |
| `src/bin/thinknode_m5_serial/`, `src/serial_frames.rs`, `src/logging.rs` | API USB, ordres `gm` i separació dels logs |
| `src/bin/thinknode_m5_gps/`, `src/gps_nmea.rs` | GPS |
| `src/bin/thinknode_m5_rtc/`, `src/rtc_pcf8563.rs`, `src/clock.rs` | RTC i hora local |
| `src/battery.rs`, `src/bin/thinknode_m5_power/` | Bateria i telemetria |
| `crates/meshtastic-pki/` | PKI i signatures XEdDSA de Meshtastic |
| `crates/meshcore-wire/` | Format de trames MeshCore, ECDH i canals |
| `boards/thinknode-m5/` | Compilació, empaquetat, NimBLE (C), verificació d'imatges |
| `tools/` | Emulador de pantalla, generador de lletra, proves al PC |
| `firmware/` | Binaris 2.1.0-dev.4 i, a `2.0-camp/`, els de la 2.0 de camp |
| `captures/` | Pantalles generades per l'emulador |

## Seguretat i criptografia

- **Biblioteques.** La criptografia de Meshtastic i MeshCore no fa servir cap
  primitiva pròpia. Usa aquestes biblioteques de codi obert, amb versió
  fixada:
  - `curve25519-dalek` 4.1.3 i `ed25519-dalek` 2.2.0, del projecte
    dalek-cryptography;
  - `sha2` 0.10.9, `aes` 0.8.4, `ccm` 0.5.0 i `hmac` 0.12.1, del projecte
    RustCrypto;
  - `subtle` 2.6.1 i `zeroize`.
- **Auditories.** GuaitaMesh **no ha encarregat ni fet cap auditoria** de
  seguretat, ni d'aquestes biblioteques ni del seu propi codi. Si l'estat
  d'auditoria d'una biblioteca t'importa, consulta el seu projecte.
- **Verificació.** La implementació PKI es contrasta amb els vectors de
  prova oficials de Meshtastic.
- **Primitives heretades.** Les primitives de LunarCore (`src/crypto/`)
  **no s'usen** al firmware GuaitaMesh.
- **Dades desades.** Els missatges i les claus es desen **sense xifrar** a la
  flash: el M5 no té activada la Flash Encryption de l'ESP32-S3. Qui tingui
  l'aparell i un cable USB els pot llegir.

## Limitacions conegudes

- Un sol SX1262: s'escolta **una xarxa cada vegada**.
- No retransmet paquets d'altres nodes (rol CLIENT_MUTE).
- Un sol client alhora: Bluetooth o USB.
- **Encara no implementat:**
  - mode avió, mode balisa i mode repetidor;
  - còpies de seguretat i OTA;
  - son lleuger (light sleep);
  - canals AEAD de Meshtastic;
  - sales i repetidors de MeshCore.
- L'escalat de freqüència (`gm energia estalvi`) està implementat. En la
  primera prova, però, la CPU es va quedar a 240 MHz, i encara no hi ha
  mesures de consum.
- Capacitat: 16 nodes (Meshtastic), 16 contactes (MeshCore) i 1.000 missatges
  per xarxa.
- No té cap certificació de conformitat radioelèctrica. La potència radiada
  i l'amplada de banda ocupada no s'han mesurat amb equip de laboratori.

## Crèdits i llicència

GuaitaMesh és obra de **Júlia Rosell Saldaña**.
Han col·laborat les IA Gepi i Nex en la realització d'aquest projecte.

GuaitaMesh és també fruit d'una voluntat de cooperació entre intel·ligència humana i artificial, basada en el coneixement compartit, el rigor i la sobirania tecnològica.

GuaitaMesh parteix de LunarCore, un firmware Rust multiprotocol per a ESP32-S3
amb llicència MIT. El codi d'aquest repositori també té llicència MIT
([`LICENSE`](LICENSE)). Els binaris inclouen ESP-IDF, amb llicència Apache 2.0
([`firmware/LICENSE-ESP-IDF.txt`](firmware/LICENSE-ESP-IDF.txt)). La lletra
de la pantalla ve de les fonts X11 misc-fixed, de domini públic.

La compatibilitat amb [Meshtastic](https://meshtastic.org) i
[MeshCore](https://github.com/meshcore-dev/MeshCore) s'ha implementat a partir
dels seus formats públics i s'ha contrastat amb el seu codi font. GuaitaMesh no
està afiliat a cap dels dos projectes ni a Elecrow.

## Perfils de Catalunya i Barcelona

En una instal·lació nova, GuaitaMesh arrenca en MeshCore Catalunya (Public) i
deixa Meshtastic SFNarrow preparat com a alternativa. Una actualització
conserva la xarxa activa i els perfils vàlids desats. A la pantalla
**Ràdio**, mantén premut el botó inferior per entrar a **Perfil de xarxa**.
Consulta el [manual en català](MANUAL-USUARI.md) per canviar de perfil o
activar els canals comunitaris.

Valors exactes que programa el firmware al SX1262. Tots fan servir un preàmbul
de 16 símbols i CRC.

| Perfil | Freqüència | BW | SF | CR | Paraula de sincronia | Potència conduïda per defecte |
|---|---:|---:|---:|---:|---:|---|
| MeshCore Catalunya | 869,618 MHz | 62,5 kHz | 7 | 4/6 | `0x12` | 22 dBm demanats, limitats a **14 dBm** |
| Meshtastic SFNarrow (EU_868, comunitari) | 869,618 MHz | 62,5 kHz | 7 | 4/5 | `0x2B` | 22 dBm demanats, limitats a **14 dBm** |
| Meshtastic LongFast (EU_868) | 869,525 MHz | 250 kHz | 11 | 4/5 | `0x2B` | 0 dBm, si l'app no en fixa una altra |
| Meshtastic MediumSlow, MediumFast, ShortSlow, ShortFast (des de l'app) | 869,525 MHz | 250 kHz | 10, 9, 8, 7 | 4/5 | `0x2B` | Com LongFast |
| MeshCore anterior (869,525 o 869,575 MHz, només des de l'app o en instal·lacions antigues) | 869,525 / 869,575 MHz | 62,5 kHz | 8 | 4/8 | `0x12` | 0 dBm, si l'app no en fixa una altra |

- Les potències són **conduïdes**, a la sortida del SX1262, sense el guany de
  l'antena. El màxim que accepta el firmware és de 22 dBm.
- El límit de 14 dBm a 869,618 MHz és un marge prudent mentre no es mesuri la
  potència radiada amb l'antena de l'aparell.
- **Normativa:** totes les freqüències són dins la subbanda de 869,400 a
  869,650 MHz (Decisió UE 2025/105 i CNAF UN-39). Aquesta subbanda admet fins a
  500 mW PRA i un cicle de treball del 10 %, i el firmware l'aplica a les dues
  xarxes alhora.
- **Fonts dels perfils comunitaris:**
  - [MeshCore Catalunya](https://docs.meshcore.cat/configuracio-radio/);
  - [Generador de Meshtastic Espanya](https://meshtastic.es/docs/generador-configuracion/).
