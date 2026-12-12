#!/bin/bash
# Personnalisation de l'image Armbian (exécuté dans le rootfs, en chroot).
# Les fichiers de userpatches/overlay/ sont visibles sous /tmp/overlay.
# Vérifier l'en-tête contre le modèle créé par Armbian au premier build.
set -euo pipefail

OVERLAY=/tmp/overlay

[ -f "$OVERLAY/usr/local/bin/gnss-base-rtk" ] || {
    echo "erreur : binaire absent, copier dist/gnss-base-rtk-aarch64 dans overlay/usr/local/bin/gnss-base-rtk" >&2
    exit 1
}

install -m 755 "$OVERLAY/usr/local/bin/gnss-base-rtk" /usr/local/bin/gnss-base-rtk
install -m 755 "$OVERLAY/usr/local/sbin/gnss-base-rtk-import-config" /usr/local/sbin/gnss-base-rtk-import-config
install -m 644 "$OVERLAY/etc/systemd/system/gnss-base-rtk.service" /etc/systemd/system/gnss-base-rtk.service
install -m 644 "$OVERLAY/etc/systemd/system/gnss-base-rtk-import-config.service" /etc/systemd/system/gnss-base-rtk-import-config.service

install -d -m 700 /etc/gnss-base-rtk
install -d /var/lib/gnss-base-rtk/rinex

systemctl enable gnss-base-rtk-import-config.service gnss-base-rtk.service
