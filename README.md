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

## Hors périmètre v1

Interface web, sourcetable, multi-points de montage, relais d'un autre caster, service systemd
(à ajouter une fois la configuration validée sur la carte).
