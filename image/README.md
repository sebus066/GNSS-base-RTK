# Image Armbian personnalisée (Raspberry Pi Zero 2 W)

Image prête à flasher : le binaire GNSS-base-RTK, le service systemd et l'import de la
configuration au premier démarrage sont inclus. Ce dossier est une recette, rien n'est construit
ici. La release `v0.2.0` reste inchangée ; l'image est un asset supplémentaire.

## Construire

Armbian se construit sous Linux (ou dans Docker, y compris depuis macOS, plus lent).

1. Cloner le framework Armbian et préparer les personnalisations :

```bash
git clone --depth 1 https://github.com/armbian/build.git
cd build
./compile.sh                      # premier lancement : crée userpatches/ (puis Ctrl-C)
```

2. Copier les fichiers de ce dossier, depuis le dépôt GNSS-base-RTK :

```bash
RTK=/chemin/vers/RTKbase-rs
cp "$RTK/image/config-gnss-base-rtk.conf" userpatches/
cp "$RTK/image/customize-image.sh" userpatches/customize-image.sh   # remplace le modèle : vérifier son en-tête
cp -r "$RTK/image/overlay" userpatches/overlay
cp "$RTK/dist/gnss-base-rtk-aarch64" userpatches/overlay/usr/local/bin/gnss-base-rtk
chmod +x userpatches/customize-image.sh
```

3. Construire :

```bash
./compile.sh gnss-base-rtk
```

L'image sort dans `output/images/`. Le script de personnalisation échoue si le binaire manque.

## Installer sur la carte

1. Flasher l'image sur la carte SD (Raspberry Pi Imager « utiliser un fichier personnalisé », ou `dd`).
2. Monter la partition boot (FAT) sur le Mac et y copier une `gnss-base-rtk.toml` adaptée
   (à partir de `gnss-base-rtk.example.toml`).
3. Démarrer le Pi. Au premier démarrage, le fichier est importé vers `/etc/gnss-base-rtk/` et
   **supprimé de la partition boot**, pour ne pas laisser le mot de passe de la base en clair.
4. Régler ensuite le reste depuis la page `http://<adresse-du-pi>:8080/config`.

## Points à savoir

- Le service tourne en root (image dédiée à cet usage). Pas d'utilisateur de service à créer.
- Le dossier RINEX de l'image est `/var/lib/gnss-base-rtk/rinex` ; l'import remplace
  `/home/pi/rinex` de l'exemple.
- Si le fichier est recopié sur la partition boot, il est réimporté au démarrage suivant et écrase
  la configuration en place.
- Le script `customize-image.sh` est écrit sans avoir été exécuté : le modèle créé par Armbian et
  les chemins `/boot/firmware` ou `/boot` restent à vérifier sur le premier build.
- Le build n'a pas été lancé ici ; il n'a pas été testé sur matériel.
