# GNSS-base-RTK

Logiciel de base GNSS en Rust pour un récepteur **UM980** (Unicore), **ZED-F9P** (u-blox) ou
**mosaic-X5** (Septentrio) branché en USB sur un Raspberry Pi Zero 2 W. Le choix se fait par
`kind` dans `[receiver]`. Il remplace RTKBase pour un cas limité :

1. ouvre le port série du récepteur (`/dev/ttyACM0` par défaut) ;
2. configure la station de base : survey-in ou position fixe, et les messages RTCM à 1 Hz
   (1005, 1033, MSM7 GPS 1077, GLONASS 1087, Galileo 1097, BeiDou 1127) ;
3. lit le flux RTCM et l'envoie au caster **RTKcast** en mode source NTRIP (v1 `SOURCE` ou
   v2 `POST`), avec reconnexion automatique ;
4. se configure par un fichier TOML.

Le code est écrit à partir de la documentation Unicore ; aucun code de RTKBase ni de RTKcast n'a été copié.

## Build

```bash
cargo test                                             # tests unitaires et d'intégration (simulés)
cargo build --release                                  # binaire pour cette machine
rustup target add aarch64-unknown-linux-musl
cargo build --release --target aarch64-unknown-linux-musl
```

Le binaire aarch64 est statique (musl). L'édition de liens depuis macOS passe par `rust-lld`,
configuré dans `.cargo/config.toml`. `serialport` est compilé sans `libudev`, donc sans
dépendance système sur le Pi.

## Configuration

```bash
cp gnss-base-rtk.example.toml gnss-base-rtk.toml   # gnss-base-rtk.toml contient le mot de passe, il est ignoré par git
./target/aarch64-unknown-linux-musl/release/gnss-base-rtk gnss-base-rtk.toml
```

Sans argument, le programme lit `gnss-base-rtk.toml` dans le répertoire courant. Les traces
n'affichent jamais le mot de passe. `RUST_LOG` n'est pas géré : le niveau est INFO.

## Fonctionnement

- `serial.rs` ouvre le port ; deux threads lisent et écrivent ; le reste utilise des canaux tokio.
- `receiver.rs` envoie chaque commande, attend son acquittement `$command,...,response: OK`,
  puis relaie les trames RTCM.
- `rtcm.rs` découpe le flux : préambule `0xD3`, longueur, CRC-24Q. Les octets invalides
  sont ignorés et le décodeur se resynchronise.
- `ntrip.rs` tient la connexion caster : requête, lecture de la réponse (`ICY 200` ou `HTTP/1.1 200`),
  envoi. En v2 le flux est en `chunked`. En cas de coupure, nouvelle tentative avec un délai
  de 1 s doublé jusqu'à 30 s. Le port série est rouvert et reconfiguré de la même façon (5 s entre deux essais).
- `um980.rs` construit les commandes et lit les acquittements.
- `recorder.rs` écrit le RINEX 3.04 (voir la section suivante) dans une tâche à part, alimentée
  par une file bornée de 256 trames. Le relais RTCM ne l'attend jamais.

## Tests

`cargo test` lance 95 tests :

- RINEX : en-tête (colonnes 61 à 80), lignes SYS, nom de fichier, bloc d'époque,
  champs D19.12 des éphémérides, enregistrement GPS sur 8 lignes, GLONASS sur 4 lignes.
  Enregistreur : nom de fichier, en-tête et un bloc d'observations (trames MSM7 synthétiques),
  rotation à minuit UTC (23:59:59, 00:00:00, 00:00:01 donnent deux fichiers), désactivation
  complète quand `enabled = false`.
- Décodage : MSM7 (1077, 1087, 1097, 1127), éphémérides 1019, 1020, 1042, 1044, 1046,
  bits signés et valeurs invalides, temps GPS/BDT/GLONASS.
- Relais : les messages RINEX ne vont qu'à l'enregistreur, jamais aux casters.

- RTCM : CRC-24Q (valeur de contrôle `0xCDE703` pour « 123456789 »), trames coupées octet par
  octet, bruit avant trame, CRC corrompu suivi d'une trame valide, préambule dans la charge utile.
- UM980 : commandes survey-in et fixe, ordre d'envoi, `SAVECONFIG` optionnel, lecture des
  acquittements, nettoyage du flux binaire.
- Configuration : valeurs par défaut, clé inconnue refusée, mot de passe masqué dans `Debug`.
- Récepteur simulé (canaux) : envoi ordonné des commandes, refus, délai sans acquittement,
  relais RTCM découpé en paquets.
- NTRIP contre un faux caster TCP local : requête v1, en-têtes v2, chunking, envoi complet,
  reconnexion après un `403`.

## À vérifier sur la vraie carte (non testé ici, pas de matériel)

Pour le ZED-F9P et le mosaic-X5, ajouter à la liste ci-dessous :

- ZED-F9P : que le RTCM sort bien sur le port choisi (`USB` ou `UART1`) et que les acquittements UBX-ACK-ACK arrivent ; vérifier la sauvegarde (couche flash) après redémarrage.
- mosaic-X5 : le format exact des réponses (`$R: commande` / `$R? commande`), que `setDataInOut, COM2, , RTCMv3+NMEA` est accepté, et quels messages RTCM sortent réellement.


1. **Syntaxe des commandes UM980.** Je n'ai pas pu consulter le *Reference Commands Manual* Unicore :
   le téléchargement échoue avec une erreur de certificat TLS, et le PDF de manuel utilisateur
   trouvé ne contient pas le chapitre des commandes. Les formes utilisées sont
   `MODE BASE TIME <s> <h> <v>`, `MODE BASE <lat> <lon> <h>`, `RTCMxxxx <port> <période>`,
   `SAVECONFIG`. Elles viennent des guides d'intégrateurs, pas du manuel. Les
   confronter au manuel avant la mise en service. Toutes sont dans `src/um980.rs`.
2. **Port du RTCM** (`receiver.rtcm_port`, `COM2` par défaut) : doit correspondre au port
   physique qui sort le flux sur le câblage utilisé. Si le UM980 n'a pas de port USB natif sur
   ce montage, le RTCM doit sortir sur le port UART relié au convertisseur USB.
3. **Acquittements** : le format `$command,...,response: OK*xx` est supposé. Si la carte répond
   autrement, `configure` échoue par délai (3 s) et le log l'indique.
4. **Survey-in** : vérifier que le UM980 passe bien en mode base et émet après la fin du relevé.
   Une fois alimenté ou déplacé de plus de 20 m, le survey-in doit être relancé.
5. **Période 1 Hz pour 1005** : le message 1005 est souvent émis plus lentement (10 s) ; confirmer
   le besoin de RTKcast.
6. **Protocole de RTKcast** : la source v1 (`SOURCE`) est le réglage par défaut. Le v2
   (`POST` avec `chunked`) est implémenté mais non testé contre le caster réel. Vérifier sur
   `192.168.1.4:2102` avec `protocol = "v2"` si le caster le demande.
7. **Port série** : `/dev/ttyACM0` peut changer d'index après un redémarrage. Un lien udev
   stable (`/dev/serial/by-id/...`) est recommandé.
8. **Charge** : le binaire est léger, mais la charge réelle du Pi et les pertes de trames
   (log « file d'envoi pleine ») sont à observer en conditions réelles.
9. **Enregistrement RINEX, rien n'a été testé sur matériel.** À vérifier sur la carte :
   - la syntaxe des commandes `RTCM1019`, `RTCM1020`, `RTCM1042`, `RTCM1044`, `RTCM1046` et
     `RTCM1077`/`1087`/`1097`/`1127` avec le port et la période réels ;
   - que le UM980 émet bien ces messages, et à quelle période pour les éphémérides (30 s) ;
   - les bits des éphémérides : écrits de mémoire d'après les ICD GPS, GLONASS, BDS et Galileo,
     **non vérifiés contre la RTCM 10403.3** (les tableaux de bits n'ont pas été trouvés en ligne) ;
   - les identifiants de signaux MSM (`sig_id`) et l'ordre des champs : même remarque ;
   - la table des identifiants de signaux MSM ci-dessus (codes RINEX) ;
   - l'heure GLONASS dans MSM (UTC + 3 h) et le numéro de semaine BeiDou ;
   - la validité du RINEX 3.04 produit : à faire passer dans RTKLIB (`convbin`, `rnx2rtkp`) et
     dans CSRS-PPP ;
   - la rotation réelle à minuit UTC, et le redémarrage en cours de période (reprise en ajout) ;
   - le nom d'intervalle : `01S` pour un RTCM à 1 Hz, tiré de `rtcm.period_s` (un exemple de
     nommage indiquait `30S`, mais le nom suit la période réelle) ;
   - le format des lignes d'observations : cinq observations par ligne, comme dans le RINEX 3.04 ;
   - la précision de l'heure système sur le Pi (voir plus haut).

## Enregistrement RINEX 3.04 (post-traitement)

Désactivé par défaut. Dans `[rinex]` : `enabled = true`, `period_hours` (24 ou 48), `directory`
(chemin absolu, créé au besoin) et `country` (3 lettres ISO, `FRA` par défaut `XXX`). Le
`[station]` donne le marqueur (4 premiers caractères alphanumériques, complétés par `X`) et la
position de référence (si renseignée, `APPROX POSITION XYZ` est écrit).

- Observations : messages MSM7 1077, 1087, 1097, 1127, un fichier `MO` par période. Chaque époque
  est écrite avec des `C`, `L` et `S` par signal. Codes RINEX retenus (table `src/gnss.rs`) :
  GPS `1C 2C 2W 5Q`, GLONASS `1C 1P 2C 2P`, Galileo `1C 5Q 7Q`, BeiDou `2I 7I`. QZSS n'est pas
  écrit en observations (aucune table de signaux).
- Navigation : éphémérides 1019, 1020, 1042, 1044, 1046, un fichier `MN` par période. Une
  éphéméride identique à la précédente (rediffusion toutes les 30 s) n'est pas réécrite.
- Nom de fichier RINEX 3 : `BASE00FRA_R_<AAAADDDHHMM>_01D_01S_MO.rnx`, l'heure étant le début
  de la période en UTC (minuit). Un fichier déjà commencé est repris en ajout, sans second en-tête.
- Le récepteur reçoit les messages supplémentaires nécessaires (MSM et éphémérides, ces dernières
  toutes les 30 s), mais ils ne sont pas relayés aux casters : seuls les numéros de `rtcm.messages`
  le sont.
- Dates : les messages RTCM ne donnent que l'heure dans la semaine. La date est retrouvée en
  prenant l'instant le plus proche de l'horloge du système. **Le Raspberry Pi doit avoir une
  heure juste** (NTP ou horloge temps réel) ; sans cela les dates sont fausses.
- Erreurs : trames perdues (file pleine), messages non décodés, erreurs d'écriture ; tout est compté
  et affiché sur la page d'état, sans interrompre la diffusion RTCM.
- Indicateur LLI : bit 0 mis quand le compteur de verrouillage repart à zéro, bit 1 quand le
  demi-cycle est ambigu. C'est une heuristique, pas le calcul du récepteur.

## Plusieurs casters (jusqu'à 3)

Chaque bloc `[[ntrip]]` est un caster, avec son adresse, son point de montage, son mot de passe
et son protocole (`v1` ou `v2`). Le même RTCM part vers chacun. Chaque caster a sa propre file :
un caster lent perd ses trames sans retarder les autres. Ses coupures et ses erreurs sont comptées
séparément. Plus de 3 blocs refusé à la lecture de la configuration.

## Page d'état

Avec la section `[status]`, la passerelle sert une page à `http://<adresse-du-pi>:8080` : état du
port série, du récepteur, de chaque caster, compteurs, dernière erreur. Elle se rafraîchit toutes les
2 s. Le JSON brut est sur `/api/status`. Cette partie est publique, sans authentification : à garder sur le réseau
local. La configuration est protégée (voir plus bas).

## Configuration à distance

Sur `http://<adresse-du-pi>:8080/config` : formulaire de configuration par sections (récepteur, station de
base, messages RTCM, réception satellites, casters NTRIP, page d'état). Les champs invalides sont signalés
en direct, et « Enregistrer » reste désactivé tant qu'il reste une erreur. La validation finale est refaite
par le serveur avant l'écriture : en cas d'échec, l'ancien fichier reste en place. Le changement
s'applique après « Enregistrer et redémarrer ».

L'API sous-jacente (JSON, authentifiée) : `GET /api/config` et `POST /api/config`. Le fichier TOML est
réécrit à chaque enregistrement : les commentaires du fichier d'origine ne sont pas conservés.

- Accès protégé par `[status] password` (identifiant `admin`). Sans mot de passe, la page est désactivée.
- Le redémarrage quitte le programme : un superviseur doit le relancer. Exemple systemd (non testé) :

```ini
[Service]
ExecStart=/home/pi/gnss-base-rtk /home/pi/gnss-base-rtk.toml
Restart=always
```

## Récepteurs compatibles

Le champ `kind` de `[receiver]` choisit la famille. Le relais RTCM, les casters, la page
d'état et le RINEX sont communs ; seules les commandes envoyées au démarrage changent.

| `kind` | Port `rtcm_port` | Ce qui est envoyé | Statut |
|---|---|---|---|
| `um980` (défaut) | `COM2` | commandes texte `MODE BASE`, `RTCMxxxx`, `SAVECONFIG`, NMEA | syntaxe **non confirmée** sur le manuel Unicore |
| `zed-f9p` | `USB` ou `UART1` | trames binaires UBX-CFG-VALSET (survey-in, position fixe, RTCM, NMEA, sauvegarde) | clés et identifiants **vérifiés** dans le manuel d'interface u-blox ZED-F9P ; la trame d'exemple de la note « Moving base » est reproduite octet pour octet dans les tests |
| `mosaic-x5` | `COM2` (ou COM1 à COM4, USB1) | commandes CLI `setDataInOut`, `setNMEAOutput`, `setPVTMode, Static` | sous-ensemble d'une configuration publiée par ArduSimple (FW 4.15) ; **format des réponses `$R:` non confirmé** |

Limites connues par famille (signalées dans les journaux au démarrage) :

- **ZED-F9P** : le message 1033 (descripteurs d'antenne) n'a pas de sortie RTCM : il est ignoré,
  donc le type d'antenne n'est pas transmis au caster. Les éphémérides RTCM (1019, 1020, 1042,
  1044, 1046) ne sont pas disponibles : le fichier de navigation RINEX reste vide. La précision
  verticale du survey-in est ignorée (une seule précision). La période RTCM est comptée en
  époques (1 Hz par défaut).
- **mosaic-X5** : survey-in en mode automatique seulement (durée et précision non réglables ici),
  position fixe refusée à la validation, liste des messages RTCM non réglable (le récepteur envoie
  ses messages par défaut), pas de sauvegarde (`SAVECONFIG`) pour l'instant.
- **UM980** : comportement inchangé.

Un récepteur non listé ici n'est pas pris en charge : il faut un pilote dédié (`src/zed.rs` et
`src/mosaic.rs` servent de modèles).

## Récepteur et antenne

`receiver_model` et `antenna_model` (section `[receiver]`, éditables dans l'interface) décrivent le matériel
de la station. Elles sont enregistrées dans la configuration mais **ne sont pas encore envoyées au
récepteur** : la commande Unicore qui fixe ces informations n'est pas vérifiée. À confirmer dans le manuel
des commandes avant de l'ajouter.

## Simulation (test sans récepteur)

`GNSS_BASE_SIMULATE=1 ./gnss-base-rtk gnss-base-rtk.toml` remplit la page d'état avec une position et des satellites
fictifs, sans ouvrir le port série. Les casters restent configurés et tentent de se connecter normalement.
Ce mode sert uniquement à tester l'interface : il n'envoie aucun RTCM au caster.

## Satellites et position

La page d'état affiche un radar de ciel (zénith au centre, horizon sur le bord, nord en haut), la liste
des satellites avec élévation, azimut et signal, et une carte OpenStreetMap avec la position et sa trace.
La carte demande un accès Internet à l'ordinateur qui affiche la page (Leaflet et les tuiles viennent
d'Internet) ; sans Internet, les coordonnées sont affichées à la place.


La passerelle demande au récepteur les phrases NMEA listées dans `nmea_messages`, sur le port RTCM.
La page affiche la position, le type de fix, les satellites utilisés, le HDOP, et par constellation
le nombre de satellites en vue et le SNR moyen.

Ces commandes sont **non fatales** : si le récepteur les refuse, le RTCM continue et l'erreur apparaît
sur la page. Leur syntaxe n'est pas vérifiée (même réserve que pour les commandes RTCM).

## Binaires pour Raspberry Pi

| Fichier | Matériel | Système |
|---|---|---|
| `gnss-base-rtk-aarch64` | Pi Zero 2 W, Pi 3, Pi 4, Pi 5 | Raspberry Pi OS 64 bits (recommandé) |
| `gnss-base-rtk-armv7` | Pi 3, Pi 4, Pi 5 | Raspberry Pi OS 32 bits |

Les deux sont statiques : rien à installer sur le Pi. Les anciens Pi (Zero W, Pi 1) ne sont pas visés.

```bash
rustup target add aarch64-unknown-linux-musl armv7-unknown-linux-musleabihf
cargo build --release --target aarch64-unknown-linux-musl
cargo build --release --target armv7-unknown-linux-musleabihf
```

## Compatibilité avec les casters

Les deux protocoles NTRIP sont implémentés : `SOURCE` (v1) et `POST` avec `chunked` (v2). La réponse
du caster est lue de façon tolérante : `ICY 200` ou `HTTP/1.x 200`, casse libre, lignes vides avant la
réponse. Les refus 401, 403 et 404 sont expliqués dans la page et dans les traces.
**Limite** : les tests ne parlent qu'à des faux casters locaux. Aucun caster réel n'a été testé
(ni RTKcast, ni un caster public). Chaque caster doit être essayé sur la carte avant usage.

## Hors périmètre v1

Sourcetable, relais d'un autre caster, envoi de la position (GGA) au caster, service systemd
(à ajouter une fois la configuration validée sur la carte).
