# GuaitaMesh Cardputer

Firmware en Rust per al **M5Stack Cardputer ADV** amb el **Cap LoRa-1262**
(antena de 868 MHz).
- **Dues xarxes:** el mateix aparell fa de node **Meshtastic** o de node
  **MeshCore**, i es canvia de l'una a l'altra des del menú.
- **Autònom:** funciona sol, amb el teclat i la pantalla. Les apps oficials
  per Bluetooth són opcionals.
- **Tot en català.**

Versió **0.1.0-dev.9**, en desenvolupament.

| Inici | Bústia | Respondre | Escriure |
|---|---|---|---|
| ![Inici](cardputer-adv/captures/01-inici.png) | ![Bústia](cardputer-adv/captures/03-bustia.png) | ![Respondre](cardputer-adv/captures/05-respon.png) | ![Escriure](cardputer-adv/captures/08-escriu.png) |
| **MeshCore autònom** | **Bluetooth opcional** | **Posar l'hora** | **Contrasenya** |
| ![MeshCore](cardputer-adv/captures/24-inici-meshcore-autonom.png) | ![Bluetooth](cardputer-adv/captures/17-bluetooth.png) | ![Hora](cardputer-adv/captures/19-posa-hora.png) | ![Contrasenya](cardputer-adv/captures/23-contrasenya.png) |

> **Les captures no són fotografies.**
> - Les genera un emulador al PC amb el mateix codi de pantalla del firmware
>   i **dades de demostració**.
> - Hi ha les 26 pantalles a [`cardputer-adv/captures`](cardputer-adv/captures).

## Estat de les proves

Provat en un Cardputer ADV real amb el Cap LoRa-1262, en enviar i rebre
missatges amb un ThinkNode M5 amb GuaitaMesh 2.1:

| Funció | Resultat |
|---|---|
| Arrencada, pantalla i teclat | ✅ |
| Meshtastic: enviar, rebre i respondre | ✅ |
| MeshCore: enviar, rebre i respondre | ✅ |
| Canvi de xarxa | ✅ |
| So en arribar un missatge | ✅ |
| Bústia a la microSD, que es conserva en reiniciar | ✅ |
| Còpia xifrada de la configuració a la microSD (desar) | ✅ |
| Recuperar la còpia després de gravar el firmware | ⏳ sense provar |
| Posició i hora pel GPS a l'exterior | ⏳ sense provar (rep NMEA, sense posició a l'interior) |
| Apps oficials de Meshtastic i MeshCore per Bluetooth | ✅ |
| Amb altres nodes que no siguin GuaitaMesh | ⏳ sense provar al Cardputer |

**«Failed to deliver to mesh» en una difusió entre dos GuaitaMesh és
normal:**
- Meshtastic marca una difusió com a entregada quan sent que un altre node la
  retransmet.
- El GuaitaMesh no retransmet mai (rol CLIENT_MUTE).
- Els directes sí que esperen la confirmació del destinatari.

## Instal·lar

Els binaris són a [`firmware/`](firmware/). Comprova primer les sumes:

```bash
cd firmware && sha256sum -c SHA256SUMS.txt
```

| Fitxer | Ús |
|---|---|
| `GuaitaMesh_CardputerAdv_app.bin` | L'aplicació. És el que es grava amb el **M5Launcher** |
| `GuaitaMesh_CardputerAdv_full.bin` | Carregador, taula de particions i aplicació, a `0x0`. **Substitueix el Launcher** |
| `GuaitaMesh_CardputerAdv_bootloader.bin`, `…_particions.bin` | Peces separades de la imatge completa |

**Amb el M5Launcher (recomanat):**
1. Copia `GuaitaMesh_CardputerAdv_app.bin` a la microSD.
2. Instal·la'l des del Launcher.

El GuaitaMesh no necessita que el Launcher li creï particions: registra la
seva configuració als últims 64 KB lliures de la flash.

**Per USB, sense Launcher (esborra tot el que hi hagi):**

Fes abans una còpia de seguretat de tota la flash:

```bash
esptool --chip esp32s3 -p /dev/ttyACM0 read-flash 0 0x800000 copia-cardputer.bin
```

```bash
esptool --chip esp32s3 -p /dev/ttyACM0 --baud 921600 write-flash 0x0 firmware/GuaitaMesh_CardputerAdv_full.bin
```

## Teclat

| Tecla | Funció |
|---|---|
| `;` o `,` | Amunt |
| `.` o `/` | Avall |
| Intro | Obre o accepta |
| `` ` `` (Esc) o Esborra | Torna enrere |
| A l'inici: Intro | Bústia |
| A l'inici: Esc | Canvi de xarxa |

- **Escriure:** Menú ▸ Missatges ràpids ▸ **«Escriu un text…»**, o bé
  Nodes ▸ node ▸ **«Escriu un text…»** per a un directe.
  - Intro revisa el text i Intro l'envia.
  - El màxim és de 140 bytes.
  - Mentre escrius, Fn + `;` / `.` són les fletxes.
- **Respondre:** obre un missatge a la bústia i prem Intro. Va al mateix canal
  o, si era un directe, en directe a qui te l'ha enviat.
- **Lletres catalanes:**
  - Alt + a/e/o → à è ò
  - Opt + e/i/o/u → é í ó ú
  - Opt + Maj + i/u → ï ü
  - Alt + c → ç
  - Alt + . → ·
- **Hora:** Menú ▸ Sistema ▸ Intro.
  - S'escriu en hora local, amb el format `2026-12-16 08:30`.
  - Surt marcada com a «manual», i el GPS o l'app la corregeixen.
- **Bluetooth:** Menú ▸ Bluetooth. Si l'apagues, el Cardputer funciona sol.
- **Noms al Bluetooth:** `GuaitaMesh-CP` (Meshtastic) i `MeshCore-GuaitaCP`
  (MeshCore).
- **Nom del node per defecte:** «GuaitaMesh Cardputer», amb el nom curt GMCP.

## Dades i privadesa

- **Bústies:** a la microSD, al fitxer `GUAITAMS/BUSTIA.BIN`. Els textos es
  desen **sense xifrar**.
- **Configuració:**
  - Inclou les identitats, les claus privades, els canals i els contactes.
  - La viva és a la flash interna.
  - Cada minut que hi ha canvis, se'n desa una **còpia xifrada** a
    `GUAITAMS/CONFIG.GMX`, amb AES-256-CCM i una clau derivada de la teva
    contrasenya (PBKDF2-HMAC-SHA256, 20.000 iteracions).
  - Sense la contrasenya no es pot llegir, i qualsevol canvi al fitxer es
    detecta.
- **Després de gravar el firmware:** si la memòria interna és buida, et demana
  la contrasenya i ho recupera tot.
- **La contrasenya no es desa enlloc.** Només es guarda la clau derivada a la
  flash interna, que ja conté les claus en clar.

## Compilar

Cal la cadena d'eines `esp` de Rust (`espup install`) i `esptool`.

```bash
bash cardputer-adv/build.sh
```

Les imatges queden a `cardputer-adv/firmware/`.

## Estructura

| Ruta | Contingut |
|---|---|
| `cardputer-adv/` | Firmware del Cardputer: pantalla, teclat, ràdio, so, GPS, USB, microSD i còpia xifrada |
| `cardputer-adv/ble/` | Bluetooth (NimBLE, C) |
| `cardputer-adv/tools/preview/` | Emulador de pantalla per a les captures |
| `src/` | Mòduls de protocol compartits amb GuaitaMesh per al ThinkNode M5: Meshtastic, bústia, cicle de treball, gràfics |
| `crates/meshtastic-pki/` | PKI i signatures XEdDSA de Meshtastic |
| `crates/meshcore-wire/` | Trames, canals i ECDH de MeshCore |
| `firmware/` | Binaris de la 0.1.0-dev.9 |

## Maquinari

Fonts: la documentació de M5Stack i la variant `m5stack_cardputer_adv` de
Meshtastic 2.8.4. D'aquesta variant només se n'han pres dades del maquinari,
no codi.

| Bloc | Detall |
|---|---|
| Ràdio SX1262 | SCK G40, MOSI G14, MISO G39, NSS G5, RST G3, BUSY G6, DIO1 G4. TCXO d'1,8 V a DIO3 |
| Antena del Cap | Expansor PI4IOE5V6408 a 0x43, P0 en alt |
| Pantalla | ST7789V2 de 240 × 135 |
| Teclat | TCA8418 a 0x34. I²C a SDA G8 / SCL G9 |
| So | Còdec ES8311 a 0x18. I²S BCK G41, WS G43, DOUT G42 |
| microSD | Comparteix el bus SPI amb la ràdio. CS G12 |
| GNSS | ATGM336H a 115.200 baud |
| Bateria | G10, divisor 2:1. No detecta si hi ha USB connectat |

## Limitacions

- Escolta **una xarxa cada vegada**: té un sol transceptor.
- No retransmet paquets d'altres nodes.
- No té rellotge amb pila: si l'apagues, perd l'hora fins que el GPS, l'app o
  tu la torneu a posar.
- El GPS no es pot apagar físicament.
- Si el Launcher fa servir l'espai del final de la flash, la configuració
  interna es perd. La còpia xifrada de la microSD la recupera.
- No té cap certificació de conformitat radioelèctrica.

## Crèdits i llicència

GuaitaMesh és obra de **Júlia Rosell Saldaña**. Han col·laborat les IA Gepi i Nex en la realització d'aquest projecte.

GuaitaMesh és també fruit d'una voluntat de cooperació entre intel·ligència humana i artificial, basada en el coneixement compartit, el rigor i la sobirania tecnològica.
Codi amb llicència MIT
([`LICENSE`](LICENSE)). Els binaris inclouen ESP-IDF, amb llicència Apache 2.0
([`firmware/LICENSE-ESP-IDF.txt`](firmware/LICENSE-ESP-IDF.txt)). La lletra
de la pantalla ve de les fonts X11 misc-fixed, de domini públic.

No està afiliat a Meshtastic, MeshCore, M5Stack ni Elecrow.
