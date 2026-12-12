# RTKbase-rs

Logiciel de base GNSS en Rust pour un récepteur **UM980** (Unicore) branché en USB sur un
Raspberry Pi Zero 2 W. Il remplace RTKBase pour un cas limité :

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
cp rtkbase.example.toml rtkbase.toml   # rtkbase.toml contient le mot de passe, il est ignoré par git
./target/aarch64-unknown-linux-musl/release/rtkbase-rs rtkbase.toml
```

Sans argument, le programme lit `rtkbase.toml` dans le répertoire courant. Les traces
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

## Tests

`cargo test` lance 30 tests :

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
ExecStart=/home/pi/rtkbase-rs /home/pi/rtkbase.toml
Restart=always
```

## Récepteur et antenne

`receiver_model` et `antenna_model` (section `[receiver]`, éditables dans l'interface) décrivent le matériel
de la station. Elles sont enregistrées dans la configuration mais **ne sont pas encore envoyées au
récepteur** : la commande Unicore qui fixe ces informations n'est pas vérifiée. À confirmer dans le manuel
des commandes avant de l'ajouter.

## Satellites et position

La passerelle demande au récepteur les phrases NMEA listées dans `nmea_messages`, sur le port RTCM.
La page affiche la position, le type de fix, les satellites utilisés, le HDOP, et par constellation
le nombre de satellites en vue et le SNR moyen.

Ces commandes sont **non fatales** : si le récepteur les refuse, le RTCM continue et l'erreur apparaît
sur la page. Leur syntaxe n'est pas vérifiée (même réserve que pour les commandes RTCM).

## Binaires pour Raspberry Pi

| Fichier | Matériel | Système |
|---|---|---|
| `rtkbase-rs-aarch64` | Pi Zero 2 W, Pi 3, Pi 4, Pi 5 | Raspberry Pi OS 64 bits (recommandé) |
| `rtkbase-rs-armv7` | Pi 3, Pi 4, Pi 5 | Raspberry Pi OS 32 bits |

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
