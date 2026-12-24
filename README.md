<p align="center">
  <img src="docs/banner.svg" alt="GNSS-base-RTK" width="100%">
</p>

<p align="center"><b>Trois logiciels libres, une seule chaîne RTK : de la base au point mesuré</b></p>

<p align="center">
  <a href="https://github.com/sebus066/GNSS-base-RTK"><img src="docs/ensemble/base.svg" alt="1 · LA BASE : GNSS-base-RTK, produit les corrections" width="32%"></a>
  <a href="https://github.com/sebus066/rtkcast"><img src="docs/ensemble/caster.svg" alt="2 · LE CASTER : RTKcast, diffuse les corrections" width="32%"></a>
  <a href="https://github.com/sebus066/rtk-terrain"><img src="docs/ensemble/app.svg" alt="3 · LE ROVER : RTK Terrain, mesure au centimètre" width="32%"></a>
</p>

<h1 align="center">GNSS-base-RTK</h1>

<p align="center">
  Station de base GNSS en Rust pour Raspberry Pi : configure le récepteur, relaie le RTCM vers
  les casters NTRIP (RTKcast) et enregistre le RINEX pour le post-traitement.
</p>

<p align="center">
  <a href="#démarrage-rapide">Démarrage rapide</a> ·
  <a href="#récepteurs-compatibles">Récepteurs</a> ·
  <a href="#configuration">Configuration</a> ·
  <a href="#interface-web">Interface web</a> ·
  <a href="#statut-de-vérification">Statut</a>
</p>

---

## Présentation

GNSS-base-RTK fait tourner une station de base RTK sur un Raspberry Pi, sans RTKBase. Le
programme :

1. ouvre le port du récepteur et le configure en base (survey-in ou position fixe) ;
2. demande les messages RTCM et les phrases NMEA (position, satellites) ;
3. relaie le RTCM vers jusqu'à **3 casters NTRIP** en parallèle (v1 `SOURCE` et v2 `POST`),
   avec reconnexion automatique ;
4. enregistre optionnellement le RINEX 3.04 (observations MSM7 et éphémérides), un fichier par
   période de 24 h ou 48 h, pour le post-traitement ;
5. sert une page d'état et une interface de configuration web.

Le binaire est statique et ne dépend d'aucune bibliothèque système. Il fait partie du projet
**RTK Terrain**, avec **RTKcast** comme caster.

## Aperçu

Captures en [mode simulation](#simulation) : satellites, position et casters sont fictifs ou locaux.

**Page d'état** : radar de ciel, position de la base, récepteur et casters.

<p align="center"><img src="docs/captures/etat.png" alt="Page d'état : radar des satellites, carte et état des casters" width="820"></p>

| Configuration du récepteur | Casters NTRIP |
|---|---|
| <img src="docs/captures/configuration.png" alt="Page de configuration, section récepteur GNSS"> | <img src="docs/captures/casters.png" alt="Page de configuration, section casters NTRIP"> |

## Fonctionnalités

- Trois familles de récepteurs : Unicore UM980, u-blox ZED-F9P, Septentrio mosaic-X5
  (voir [Récepteurs compatibles](#récepteurs-compatibles)).
- Survey-in ou position fixe, messages RTCM MSM7 (GPS, GLONASS, Galileo, BeiDou) et 1005.
- Jusqu'à 3 casters en parallèle, chacun avec sa file et ses compteurs ; un caster lent ne retarde
  pas les autres.
- Reconnexion automatique : délai qui double de 1 s à 30 s côté caster, nouvel essai du port série
  toutes les 5 s.
- Page d'état publique : port, récepteur, casters, compteurs, radar de ciel, carte, satellites.
- Interface de configuration protégée par mot de passe : formulaire, validation en direct,
  validation serveur avant écriture, redémarrage depuis la page.
- Mode simulation pour tester l'interface sans récepteur.
- RINEX 3.04 avec noms de fichiers conformes, rotation à minuit UTC, reprise en ajout.

## Récepteurs compatibles

Le champ `kind` de `[receiver]` choisit la famille. Le relais RTCM, les casters, la page d'état et
le RINEX sont communs ; seules les commandes envoyées au démarrage changent.

| `kind` | `rtcm_port` | Ce qui est envoyé | Statut |
|---|---|---|---|
| `um980` (défaut) | `COM2` | commandes texte `MODE BASE`, `RTCMxxxx`, `SAVECONFIG`, NMEA | syntaxe **à confirmer** sur le manuel Unicore |
| `zed-f9p` | `USB` ou `UART1` | trames binaires UBX-CFG-VALSET (survey-in, position fixe, RTCM, NMEA, sauvegarde) | clés et identifiants **vérifiés** dans le manuel d'interface u-blox ; une trame de la note « Moving base » est reproduite octet pour octet dans les tests |
| `mosaic-x5` | `COM2` (ou COM1 à COM4, USB1) | commandes CLI `setDataInOut`, `setNMEAOutput`, `setPVTMode, Static` | sous-ensemble d'une configuration publiée (FW 4.15) ; **format des réponses `$R:` à confirmer** |

Limites connues (signalées dans les journaux au démarrage) :

- **ZED-F9P** : pas de sortie RTCM 1033, donc le type d'antenne ne part pas vers le caster.
  Pas d'éphémérides RTCM (1019, 1020, 1042, 1044, 1046) : le fichier de navigation RINEX reste vide.
  La précision verticale du survey-in est ignorée. La période RTCM est comptée en époques.
- **mosaic-X5** : survey-in en mode automatique seulement, position fixe refusée, messages RTCM non
  réglables (le récepteur envoie ses messages par défaut), pas de sauvegarde pour l'instant.
- **UM980** : comportement inchangé.

Un récepteur non listé n'est pas pris en charge. Un pilote dédié se construit à partir de
`src/zed.rs` ou `src/mosaic.rs`.

## Démarrage rapide

Trois façons d'installer, selon le besoin :

**1. Image Armbian personnalisée** (prévue, recette dans [`image/`](image/README.md)) : une carte SD
prête à l'emploi, avec le logiciel et le service. La construction n'a pas encore été lancée.

**2. Script d'installation sur un Pi Linux** (systemd requis) :

```bash
sudo ./install.sh --binary ./gnss-base-rtk-aarch64 --config ./gnss-base-rtk.toml
```

Le script installe le binaire, la configuration (droits 600), le service et le dossier RINEX.
Sans `--binary`, il télécharge la release avec GitHub CLI (`gh` installé et connecté).

**3. Manuellement** : copier `gnss-base-rtk-aarch64` (ou `armv7`) et une configuration sur le Pi,
puis lancer `./gnss-base-rtk gnss-base-rtk.toml`.

### Binaires

| Fichier | Matériel | Système |
|---|---|---|
| `gnss-base-rtk-aarch64` | Pi Zero 2 W, Pi 3, 4, 5 | Raspberry Pi OS 64 bits (recommandé) |
| `gnss-base-rtk-armv7` | Pi 3, 4, 5 | Raspberry Pi OS 32 bits |

Les binaires sont publiés avec chaque [release](https://github.com/sebus066/GNSS-base-RTK/releases).

## Configuration

Le fichier TOML est lu au démarrage. Le modèle complet est
[`gnss-base-rtk.example.toml`](gnss-base-rtk.example.toml). Exemple minimal :

```toml
[receiver]
kind = "zed-f9p"
port = "/dev/serial/by-id/usb-u-blox_..."
rtcm_port = "USB"

[base]
mode = "survey-in"
seconds = 600
horizontal_accuracy_m = 2.0
vertical_accuracy_m = 2.0

[rtcm]
messages = [1005, 1077, 1087, 1097, 1127]

[[ntrip]]
host = "<hôte-du-caster>"
port = 2101
mountpoint = "<point-de-montage>"
password = "<mot-de-passe-de-la-base>"
protocol = "v1"

[status]
listen = "0.0.0.0:8080"
password = "<mot-de-passe-de-l'interface>"
```

Le fichier contient des mots de passe : il ne doit pas être versionné (il est ignoré par Git).

## Interface web

Sur `http://<adresse-du-pi>:8080/` :

- **État** : port série, récepteur, casters, compteurs, dernière erreur, radar de ciel et carte. La page
  se rafraîchit toutes les 2 s. Le JSON brut est sur `/api/status`. Cette partie est publique :
  à garder sur le réseau local.
- **Configuration** (`/config`, identifiant `admin`) : formulaire par sections, validation en direct,
  « Enregistrer et redémarrer ». Le fichier TOML est réécrit à chaque enregistrement, donc les
  commentaires du fichier d'origine ne sont pas conservés. Sans mot de passe, la configuration est
  désactivée.

La carte utilise OpenStreetMap et Leaflet, donc un accès Internet à l'ordinateur qui affiche la page
est nécessaire ; sans Internet, les coordonnées sont affichées à la place.

## Enregistrement RINEX 3.04

Désactivé par défaut. Dans `[rinex]` : `enabled = true`, `period_hours` (24 ou 48), `directory` et
`country`. Le `[station]` donne le nom du marqueur et la position de référence.

- **Observations** : messages MSM7 (1077, 1087, 1097, 1127), un fichier `MO` par période, avec C, L et S
  par signal. Codes retenus : GPS `1C 2C 2W 5Q`, GLONASS `1C 1P 2C 2P`, Galileo `1C 5Q 7Q`, BeiDou `2I 7I`.
  QZSS n'est pas écrit.
- **Navigation** : éphémérides 1019, 1020, 1042, 1044, 1046, un fichier `MN` par période.
- **Nom de fichier** : `BASE00FRA_R_<AAAADDDHHMM>_01D_01S_MO.rnx`, à partir de minuit UTC. Un fichier
  déjà commencé est repris en ajout.
- Les messages RINEX ne sont pas relayés aux casters.
- Les messages RTCM ne donnent que l'heure dans la semaine : **le Raspberry Pi doit avoir une heure
  juste** (NTP ou horloge temps réel).

## Tests

```bash
cargo test          # 119 tests
cargo clippy --all-targets
```

Les tests couvrent : le découpage RTCM (CRC-24Q), les commandes et acquittements de chaque famille,
le décodage MSM7 et des éphémérides, le RINEX (en-têtes, époques, rotation à minuit), le relais vers
plusieurs casters, les protocoles NTRIP v1 et v2 contre un faux caster local, la reconnexion, et la
configuration (validation, mot de passe masqué). Les acquittements binaires du ZED-F9P sont testés
avec un faux récepteur.

## Build

```bash
cargo build --release                                                  # machine courante
rustup target add aarch64-unknown-linux-musl armv7-unknown-linux-musleabihf
cargo build --release --target aarch64-unknown-linux-musl
cargo build --release --target armv7-unknown-linux-musleabihf
```

Les binaires sont statiques (musl). L'édition de liens depuis macOS passe par `rust-lld`, configuré
dans `.cargo/config.toml`. `serialport` est compilé sans `libudev`.

## Simulation

```bash
GNSS_BASE_SIMULATE=1 ./gnss-base-rtk gnss-base-rtk.toml
```

Remplit la page d'état avec une position et des satellites fictifs, et envoie un message 1005
chaque seconde à chaque caster, sans ouvrir le port série. Utile pour tester l'interface et la
connexion au caster. Les observations satellites ne sont pas simulées.

## Statut de vérification

Rien n'a encore été testé sur matériel. Points à confirmer sur la carte :

- **UM980** : syntaxe des commandes (`MODE BASE`, `RTCMxxxx`, `SAVECONFIG`), format des acquittements
  `$command,...,response: OK`, port de sortie RTCM selon le câblage.
- **ZED-F9P** : sortie RTCM sur le port choisi, acquittements UBX, sauvegarde après redémarrage.
- **mosaic-X5** : format des réponses `$R:` et `$R?`, acceptation de `setDataInOut, COM2, , RTCMv3+NMEA`,
  messages RTCM réellement émis.
- **Casters** : seuls des faux casters locaux ont été utilisés. Chaque caster (RTKcast en v1 ou v2)
  doit être essayé avant usage.
- **RINEX** : bits des éphémérides et identifiants des signaux MSM écrits de mémoire, à confronter à
  la RTCM 10403.3 ; fichiers à valider avec RTKLIB (`convbin`, `rnx2rtkp`) et CSRS-PPP.
- **Survey-in** : fin du relevé, relance après une coupure ou un déplacement de plus de 20 m.
- **Port série** : `/dev/ttyACM0` peut changer d'index ; préférer `/dev/serial/by-id/...`.
- **Charge** : pertes de trames (« file d'envoi pleine ») et charge réelle du Pi.

## Hors périmètre

- Sourcetable NTRIP, relais d'un autre caster, envoi de la position (GGA) au caster.
- Configuration du récepteur par formulaire champ par champ (la page utilise l'éditeur TOML validé).
- Réglage du modèle de récepteur et du type d'antenne dans le récepteur : enregistrés dans la
  configuration, pas encore envoyés au récepteur.

## Fait partie de RTK Terrain

GNSS-base-RTK est la station de base d'un ensemble plus large, **[RTK Terrain](https://github.com/sebus066/rtk-terrain)** :

- **GNSS-base-RTK** (ce dépôt) : la station de base, qui produit les corrections RTCM.
- **[RTKcast](https://github.com/sebus066/rtkcast)** : le caster NTRIP, qui les relaie aux rovers.
- **[RTK Terrain](https://github.com/sebus066/rtk-terrain)** : le rover, l'application qui mesure au centimètre sur le terrain.

## Crédits et licence

Le code est écrit à partir des documentations publiques d'Unicore, u-blox, Septentrio et du
protocole NTRIP. Aucun code de RTKBase ni de RTKcast n'a été copié.

Double licence, au choix : [MIT](LICENSE-MIT) ou [Apache 2.0](LICENSE-APACHE).
