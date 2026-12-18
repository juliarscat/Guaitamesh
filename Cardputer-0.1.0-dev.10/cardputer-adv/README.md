# GuaitaMesh per al Cardputer ADV

Firmware propi per al **M5Stack Cardputer ADV** amb el **Cap LoRa-1262**
(antena de 868 MHz). Les dues xarxes, **Meshtastic i MeshCore**, amb el teclat
per escriure missatges lliures.

És un projecte independent: **no modifica res del firmware del ThinkNode M5**.
- **Reutilitza sense canvis** els mòduls de protocol de `../src`:
  - Meshtastic: PhoneAPI, PKI i XEdDSA;
  - MeshCore;
  - la bústia;
  - el cicle de treball.
- **Té còpies pròpies** dels mòduls que depenen del maquinari: pantalla,
  teclat, ràdio, GPS, USB i emmagatzematge.

> **Estat: versió 0.1.0-dev.9, provada al Cardputer ADV amb el Cap LoRa-1262.**
> - Meshtastic i MeshCore: enviar, rebre i respondre amb un ThinkNode M5.
> - Canvi de xarxa, so, bústia a la microSD i còpia xifrada.
> - Apps oficials de Meshtastic i MeshCore per Bluetooth.
> - Sense provar: recuperar la còpia després de gravar i el GPS a l'exterior.

## Captures

| Inici | Bústia | Respondre | Escriure |
|---|---|---|---|
| ![Inici](captures/01-inici.png) | ![Bústia](captures/03-bustia.png) | ![Respondre](captures/05-respon.png) | ![Escriure](captures/08-escriu.png) |
| **MeshCore autònom** | **Bluetooth opcional** | **Posar l'hora** | **Contrasenya** |
| ![MeshCore](captures/24-inici-meshcore-autonom.png) | ![Bluetooth](captures/17-bluetooth.png) | ![Hora](captures/19-posa-hora.png) | ![Contrasenya](captures/23-contrasenya.png) |

Les captures **no són fotografies**: les genera un emulador al PC amb el
mateix codi de dibuix del firmware i **dades de demostració**. Hi ha les 26
pantalles a [`captures/`](captures/). Per regenerar-les:
`python3 cardputer-adv/tools/preview/render.py cardputer-adv/captures`.

## Maquinari

Fonts: documentació de M5Stack i variant `m5stack_cardputer_adv` de
Meshtastic 2.8.4. D'aquesta variant només se n'han pres dades del maquinari,
no codi.

| Bloc | Detall |
|---|---|
| Ràdio SX1262 | SCK G40, MOSI G14, MISO G39, NSS G5, RST G3, BUSY G6, DIO1 G4. TCXO d'1,8 V a DIO3. DIO2 fa de commutador RF |
| Antena del Cap | Expansor PI4IOE5V6408 a 0x43, amb P0 en alt |
| Noms | Bluetooth: `GuaitaMesh-CP` (Meshtastic) i `MeshCore-GuaitaCP` (MeshCore). Node: «GuaitaMesh Cardputer» / GMCP |
| Pantalla | ST7789V2 de 240 × 135. SCK G36, MOSI G35, CS G37, DC G34, RST G33. Llum a G38 |
| Teclat | TCA8418 a 0x34. I²C intern a SDA G8 / SCL G9 |
| microSD | Comparteix el bus SPI amb la ràdio. CS G12 |
| GNSS | ATGM336H a 115.200 baud. L'ESP rep per G15 i envia per G13 |
| Bateria | G10, amb divisor 2:1. No es detecta si hi ha USB connectat |
| USB | La consola, l'ordre `gm diag` i l'API de les apps per USB van per l'USB integrat (`/dev/ttyACM0`) |

**Què no té respecte del ThinkNode M5:**
- **So:** dos xiulets en arribar un missatge, pel còdec ES8311 (I²C 0x18,
  I²S BCK G41, WS G43, DOUT G42). Volum fix, pendent d'ajustar a l'orella.
- **Rellotge de bateria:** no en té. L'hora ve del GPS, de l'app o es posa a mà: Menú ▸ Sistema ▸ Intro, «AAAA-MM-DD HH:MM» en hora local. Surt marcada com a «manual» i el GPS o l'app la corregeixen.
- **GPS:** no es pot apagar físicament. «Apagat» vol dir que no se n'usen les
  dades, però el mòdul continua consumint.

## Teclat

| Tecla | Funció |
|---|---|
| `;` o `,` | Amunt |
| `.` o `/` | Avall |
| Intro | Obre o accepta |
| `` ` `` (Esc) o Esborra | Torna enrere |
| A l'inici: Intro | Bústia |
| A l'inici: Esc | Canvi de xarxa |

**Escriure un missatge lliure:**
- Menú ▸ Missatges ràpids ▸ **«Escriu un text…»**. Per a un directe:
  Nodes ▸ node ▸ **«Escriu un text…»**.
- Mentre escrius, les tecles escriuen. Fn + `;` / `.` són les fletxes.
- Intro revisa el text: tries el canal i confirmes.
- El màxim és de 140 bytes.

**Respondre:** a la bústia, obre el missatge i prem Intro. Escrius la resposta, Intro la revisa i Intro l'envia: al mateix canal, o en directe si era un directe.

**Lletres catalanes:**
- Alt + a/e/o → à è ò
- Opt + e/i/o/u → é í ó ú
- Opt + Maj + i/u → ï ü
- Alt + c → ç
- Alt + . → · (per a la l·l)

## Dades a la microSD

Amb una microSD posada, les dades sobreviuen a cada gravació des del Launcher.

- **Bústies:** al fitxer `GUAITAMS/BUSTIA.BIN`, de 2 MB. Els textos es desen
  **sense xifrar**, com al ThinkNode M5.
- **Configuració:**
  - Inclou les identitats i les claus privades, els canals, els contactes i
    els ajustos.
  - La viva és a una NVS pròpia de la flash interna (`gm_nvs`), separada de la
    del Launcher.
  - Cada minut, si ha canviat, se'n desa una **còpia xifrada** a
    `GUAITAMS/CONFIG.GMX`. La còpia anterior queda a `CONFIG.OLD`.
- **Xifratge de la còpia:**
  - AES-256-CCM amb una clau derivada de la teva contrasenya
    (PBKDF2-HMAC-SHA256, 20.000 iteracions).
  - Sense la contrasenya no es pot llegir, i qualsevol canvi al fitxer es
    detecta.
- **La primera vegada:** et demana una contrasenya nova, de 6 caràcters com a
  mínim. Pots saltar-te-la amb Esc, i llavors no es fa cap còpia.
- **Després de gravar el firmware:**
  - si hi ha còpia i la memòria interna és buida, et demana la contrasenya i ho
    recupera tot;
  - si te la saltes, **la còpia no es toca**.
- **Sense microSD:** tot va a la flash interna (`gm_nvs` i `dades`).
- La contrasenya no es desa enlloc. Només es desa la clau derivada, a la flash
  interna, que ja té les claus en clar.

## Compilar

```bash
bash cardputer-adv/build.sh
```

Les imatges queden a `cardputer-adv/firmware/`.

| Fitxer | Ús |
|---|---|
| `GuaitaMesh_CardputerAdv_app.bin` | Aplicació |
| `GuaitaMesh_CardputerAdv_full.bin` | Carregador, taula i aplicació, a `0x0` |
| `GuaitaMesh_CardputerAdv_bootloader.bin` | Carregador |
| `GuaitaMesh_CardputerAdv_particions.bin` | Taula de particions |

## Particions

| Nom | Tipus | Adreça | Mida | Ús |
|---|---|---|---|---|
| nvs | nvs | 0x9000 | 20 KB | La del Launcher (compartida) |
| otadata | ota | 0xE000 | 8 KB | |
| app0 | ota_0 | 0x10000 | 2 MB | GuaitaMesh (1,3 MB) |
| gm_nvs | nvs | 0x210000 | 64 KB | Configuració pròpia |
| dades | 0x40 | 0x220000 | 1 MB | Bústia, si no hi ha microSD |
| coredump | coredump | 0x320000 | 64 KB | Volcat de fallades |

Aquesta és la taula de la imatge completa.

**Amb el M5Launcher:**
- L'aplicació va a la partició que el Launcher li assigna, i no es creen
  `gm_nvs` ni `dades`.
- En arrencar, el GuaitaMesh registra `gm_nvs` als **últims 64 KB de la
  flash**, si estan lliures, i hi trasllada la configuració que hi hagi a la
  NVS compartida.
- La bústia va a la microSD.
