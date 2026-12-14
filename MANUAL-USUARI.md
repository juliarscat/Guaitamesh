# Manual d'usuari · GuaitaMesh 2.1

## 1. Primeres passes

1. Engega el M5. La pantalla d'inici mostra:
   - la xarxa activa (Meshtastic o MeshCore);
   - l'estat del Bluetooth, el GPS, l'hora i la bateria;
   - els missatges nous i els nodes o contactes;
   - el temps d'emissió lliure.
2. Tria la xarxa: ▲ llarg a l'inici ▸ ▼ llarg ▸ ▼ llarg per confirmar.
3. Si vols, connecta l'app oficial de la xarxa:

   | Xarxa | Nom Bluetooth | App |
   |---|---|---|
   | Meshtastic | `GuaitaMesh-MT` | Meshtastic |
   | MeshCore | `MeshCore-Guaita` | MeshCore |

   S'han provat les apps d'Android. Les d'iOS i els clients web encara no
   s'han provat.

   El mòbil demana un PIN de sis dígits, que surt a la pantalla. El PIN
   desapareix quan acaba l'aparellament.

## 2. Botons

| Gest | Acció |
|---|---|
| ▲ curt | anterior |
| ▼ curt | següent |
| ▼ llarg (mig segon) | acceptar / obrir |
| ▲ llarg | enrere |
| ▲ i ▼ alhora durant 2 s | bloquejar o desbloquejar els botons |

- **A l'inici:**
  - prem curt per obrir el menú;
  - ▼ llarg obre la bústia;
  - ▲ llarg obre el canvi de xarxa.
- El peu de cada pantalla recorda què fan els botons.
- Després de 90 s sense tocar res es torna a l'inici.
- Enviar un missatge, canviar de xarxa, esborrar la bústia o oblidar els vincles **sempre**
  demana que ho confirmis a la pantalla abans de fer-ho. Aquesta confirmació la fas
  tu. No té res a veure amb la confirmació de ràdio (ACK) d'un missatge, que es veu
  després a la bústia.

## 3. Menú

| Opció | Què fa |
|---|---|
| Bústia | Missatges de la xarxa activa, del més nou al més antic |
| Missatges ràpids | 13 missatges predefinits per enviar a un canal |
| Nodes / Contactes | Llista, detall i directes ràpids |
| Xarxa | Canvi entre Meshtastic i MeshCore |
| GPS | Estat, posició, satèl·lits; encendre o apagar |
| Mode | Normal, silenciós o només recepció |
| Llum de pantalla | Apagada, 15 s amb cada botó o sempre encesa. La intensitat es regula amb la roda superior dreta |
| Ràdio | Freqüència, paràmetres, potència i temps d'emissió del 10 % |
| Bateria | Estat i explicació de l'estimació |
| Estadístiques | Trames, missatges, temps a l'aire, temps en marxa, arrencades; **esborrar la bústia** de la xarxa activa (es conserven els preferits i l'altra xarxa) |
| Bluetooth | Nom, estat; oblidar els vincles |
| So | Activar o silenciar el brunzidor |
| Sistema | Versió, memòria, bústia, empremta PKI, USB |
| Crèdits | Autoria i llicències |

## 4. Missatges

### Bústia

Marques de la llista:

| Marca | Significat |
|---|---|
| `*` | No llegit |
| `.` | Enviat, pendent |
| `~` | Retransmès per un veí (ACK implícit) |
| `x` | Cancel·lat |
| `?` | Caducat: el M5 es va reiniciar abans de confirmar-lo. Pot haver arribat o no |
| `>` | Emès, sense confirmació |
| `=` | Confirmat per ràdio |
| `!` | Ha fallat o retingut pel cicle de treball |

En obrir un missatge veuràs:
- el remitent o el canal;
- la data i l'hora, amb la font (GPS, app, RTC o remitent) o «desconeguda»;
- el text;
- la **protecció real** i el senyal (RSSI, SNR i salts).

Obrir-lo el marca com a llegit.

**Una confirmació de ràdio vol dir que el missatge ha arribat a un node, no
que una persona l'hagi llegit.**

### Missatges ràpids a un canal

Menú ▸ Missatges ràpids ▸ tria el missatge ▸ tria el canal ▸ confirma.

La confirmació avisa que és una **difusió**: tothom qui tingui la clau del
canal el pot llegir. En un canal amb clau pública (LongFast per defecte o
Public de MeshCore), qualsevol persona.

### Directes

Menú ▸ Nodes (o Contactes) ▸ tria el node ▸ ▼ llarg ▸ missatge ▸ confirma.

| Xarxa | Condició |
|---|---|
| Meshtastic | Cal tenir la **clau PKI** del node, que s'aprèn quan se'n rep el NodeInfo. Sense clau, o si el node ha anunciat una clau diferent de la coneguda, no s'ofereix el directe |
| MeshCore | Només a contactes de tipus «xat» |

## 5. Modes

| Mode | Comportament |
|---|---|
| Normal | Ús habitual, amb avís sonor quan arriba un text |
| Silenciós | Sense cap so |
| Només recepció | **No s'emet res per ràdio**: ni missatges, ni confirmacions, ni anuncis, ni posició |

El mode queda desat. En «Només recepció», els altres nodes no reben les teves
confirmacions i els nodes nous no aprenen la teva clau.

## 6. GPS i hora

- El GPS comença **apagat**. S'encén amb:
  - l'interruptor del M5;
  - Menú ▸ GPS;
  - l'app (Meshtastic: Posició ▸ Mode GPS; MeshCore: variable `gps`).
- **Què es publica amb el GPS encès:**
  - **Meshtastic:** com el firmware oficial, el M5 **difon la posició** cada
    «interval de difusió» (15 min per defecte). Amb la **posició
    intel·ligent** activada (per defecte, com l'oficial) també la difon abans
    d'hora si t'has mogut 100 m, però mai més d'un cop cada 5 min. En un canal
    amb clau pública la precisió es redueix a uns 3 km, i aleshores moure's
    100 m rarament canvia res. Tot es configura a l'app: Posició.
  - **MeshCore:** la posició només va als anuncis si l'app ho permet
    (política d'ubicació dels anuncis).
  - Per no publicar res, apaga el GPS.

  *(Correcció de la 2.1: el manual de la 2.0 deia que encendre el GPS no
  publicava la posició, i a Meshtastic no era cert.)*
- **Interval de lectura del GPS** (Meshtastic: Posició ▸ «GPS update
  interval»; MeshCore: variable `gps_interval`). És el mateix GPS per a
  les dues xarxes:
  - 0 o menys de 5 min: GPS sempre encès, com fins ara;
  - 5 min o més: el GPS s'encén cada interval fins que té posició (2 min
    com a màxim), espera 10 s més perquè s'estabilitzi i s'apaga. Estalvia
    bateria, però:
    - la posició pot tenir fins a un interval d'antiguitat;
    - la primera lectura de cada cicle pot trigar més (arrencada en fred).
- La pantalla GPS mostra l'interval de lectura i, a Meshtastic, la distància
  de la posició intel·ligent.
- L'hora surt del GPS, de l'app o del rellotge de bateria (RTC), que la
  conserva entre apagades. La pantalla mostra l'hora local de Madrid i la seva
  font.

## 7. Bateria

- Amb el USB connectat es mostra «USB» i no es dona percentatge, perquè la
  tensió de càrrega no representa la càrrega real.
- Sense USB, el percentatge és una **estimació per la tensió**, amb la corba
  oficial del M5.

## 8. Connexió per USB

Pots connectar el M5 al PC i fer servir els clients oficials:

```bash
meshtastic --port /dev/ttyUSB0 --info          # amb Meshtastic actiu
meshcore-cli -s /dev/ttyUSB0 infos             # amb MeshCore actiu
```

- Només respon el client de la xarxa activa.
- Mentre hi ha un client connectat, la consola no mostra missatges de
  diagnòstic i l'app per Bluetooth no rep els paquets en directe.
- Obrir el port pot **reiniciar el M5**. És el circuit de reinici del CH340, i
  no es perd res.

**Ordres de diagnòstic.** Funcionen amb un terminal sèrie a 115200 baud
(per exemple, `python3 -m serial.tools.miniterm --eol LF /dev/ttyUSB0 115200`), sense cap client connectat. Escriu l'ordre
i prem Retorn:

| Ordre | Què fa |
|---|---|
| `gm diag` | Informe d'estat: versió, xarxa, memòria, cues, últim senyal, bústia, bateria… |
| `gm prova-xarxa 50` | 50 canvis de xarxa seguits (un cada 3 s), sense emetre, amb informe de memòria |
| `gm energia estalvi` | CPU entre 80 i 240 MHz segons la feina (per defecte) |
| `gm energia maxima` | CPU sempre a 240 MHz |

## 9. Bluetooth

- Per tornar a aparellar des de zero: Menú ▸ Bluetooth ▸ oblida vincles ▸
  confirma.
- Les identitats, els canals i els missatges **no** s'esborren.

## Perfils de Catalunya i Barcelona

A **Ràdio**, mantén premut el botó inferior per obrir **Perfil de xarxa**. Fes una
pulsació curta per recórrer les opcions i una de llarga per aplicar la seleccionada.
Mantén premut el botó superior per tornar a la pantalla de ràdio.

| Perfil | Freqüència | BW | SF | CR |
| --- | ---: | ---: | ---: | ---: |
| MeshCore Catalunya | 869,618 MHz | 62,5 kHz | 7 | 4/6 |
| Meshtastic SFNarrow (EU_868, personalitzat) | 869,618 MHz | 62,5 kHz | 7 | 4/5 |
| Meshtastic LongFast (EU_868) | 869,525 MHz | 250 kHz | 11 | 4/5 |

Escollir un perfil reaplica els seus valors de ràdio, preservant noms, canals i
claus. En instal·lacions existents amb un primari que té nom explícit, es conserva
aquest nom. Per entrar a SFNarrow, comprova que el primari sigui **SFNarrow** i
que usi la clau pública **AQ==**. **Personalitzat (app)** indica on editar els
paràmetres que admet cada app. L'opció no canvia el perfil actiu.

Amb Meshtastic SFNarrow actiu, pots afegir **Barcelona (AQ==)**, **Test (Ag==)**
o **Bots (Ag==)** des del menú, si queda algun slot lliure. Es respecta una
entrada amb el mateix nom i una altra clau. Amb MeshCore actiu en mode
transmissor, **Envia un anunci MeshCore** posa un anunci local sense coordenades
a la cua, subjecte al pressupost d'aire. La clau de Public és
`8B3387E9C5CDEA6AC9E5EDBAA115CD72`.

Els perfils comunitaris demanen 22 dBm i aquesta compilació limita la sortida
conduïda a 14 dBm a 869,618 MHz. El comptador de cicle de treball del 10 %
és compartit pels dos protocols. La pantalla mostra la potència que demana
realment el firmware al SX1262, abans del guany de l'antena. Queden pendents
mesurar amb l'equip físic la potència radiada i l'amplada ocupada. Les dues
xarxes fan servir el mateix transceptor i s'escolten per torn, segons el perfil
seleccionat.
