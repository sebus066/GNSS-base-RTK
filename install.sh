#!/usr/bin/env bash
# Installation de GNSS-base-RTK sur un Raspberry Pi (Linux avec systemd).
#
# Usage, sur le Pi :
#   sudo ./install.sh                         # télécharge le binaire depuis la release (gh requis)
#   sudo ./install.sh --binary ./gnss-base-rtk-aarch64
#   sudo ./install.sh --config ./mon.toml     # copie une configuration existante
#
# Installe : /usr/local/bin/gnss-base-rtk, /etc/gnss-base-rtk/gnss-base-rtk.toml (droits 600),
# le service systemd gnss-base-rtk, et le dossier RINEX de l'utilisateur de service.
# La configuration existante n'est jamais écrasée sauf avec --force-config.

set -euo pipefail

REPO="sebus066/GNSS-base-RTK"
VERSION="v0.2.0"
BIN_DST="/usr/local/bin/gnss-base-rtk"
CONF_DIR="/etc/gnss-base-rtk"
CONF_DST="$CONF_DIR/gnss-base-rtk.toml"
UNIT="/etc/systemd/system/gnss-base-rtk.service"

BINARY=""
CONFIG=""
FORCE_CONFIG=0

die() { echo "erreur : $*" >&2; exit 1; }
info() { echo "==> $*"; }

while [ $# -gt 0 ]; do
    case "$1" in
        --binary) BINARY="${2:-}"; shift 2 ;;
        --config) CONFIG="${2:-}"; shift 2 ;;
        --force-config) FORCE_CONFIG=1; shift ;;
        -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
        *) die "option inconnue : $1" ;;
    esac
done

[ "$(id -u)" -eq 0 ] || die "lancer avec sudo"
command -v systemctl >/dev/null || die "systemd est requis"

# Utilisateur de service : celui qui a lancé sudo (typiquement « pi »).
SERVICE_USER="${SUDO_USER:-}"
[ -n "$SERVICE_USER" ] && [ "$SERVICE_USER" != "root" ] || die "lancer avec sudo depuis un utilisateur normal (pas root direct)"
SERVICE_HOME="$(getent passwd "$SERVICE_USER" | cut -d: -f6)"
[ -d "$SERVICE_HOME" ] || die "dossier personnel introuvable pour $SERVICE_USER"

# 1. Binaire : fourni, ou téléchargé selon l'architecture.
if [ -z "$BINARY" ]; then
    case "$(uname -m)" in
        aarch64) ASSET="gnss-base-rtk-aarch64" ;;
        armv7l|armv6l) ASSET="gnss-base-rtk-armv7" ;;
        *) die "architecture non prise en charge : $(uname -m)" ;;
    esac
    command -v gh >/dev/null || die "gh (GitHub CLI) est requis pour télécharger la release, ou passer --binary"
    info "téléchargement de $ASSET ($VERSION)"
    TMP="$(mktemp -d)"
    trap 'rm -rf "$TMP"' EXIT
    gh release download "$VERSION" --repo "$REPO" --pattern "$ASSET" --dir "$TMP" \
        || die "téléchargement impossible : vérifier « gh auth login » sur ce Pi"
    BINARY="$TMP/$ASSET"
fi
[ -f "$BINARY" ] || die "binaire introuvable : $BINARY"

info "installation du binaire dans $BIN_DST"
install -m 755 "$BINARY" "$BIN_DST"

# 2. Configuration : jamais écrasée sans --force-config.
mkdir -p "$CONF_DIR"
if [ -f "$CONF_DST" ] && [ "$FORCE_CONFIG" -eq 0 ]; then
    info "configuration existante conservée : $CONF_DST"
else
    if [ -z "$CONFIG" ]; then
        for candidate in "$PWD/gnss-base-rtk.toml" "$PWD/gnss-base-rtk.example.toml"; do
            [ -f "$candidate" ] && CONFIG="$candidate" && break
        done
    fi
    [ -n "$CONFIG" ] && [ -f "$CONFIG" ] || die "aucune configuration : passer --config <fichier>"
    info "configuration copiée depuis $CONFIG"
    install -m 600 "$CONFIG" "$CONF_DST"
fi
chown root:root "$CONF_DST"
chmod 600 "$CONF_DST"

# 3. Port série et dossier RINEX pour l'utilisateur de service.
usermod -aG dialout "$SERVICE_USER"
RINEX_DIR="$SERVICE_HOME/rinex"
install -d -o "$SERVICE_USER" -g "$SERVICE_USER" "$RINEX_DIR"

# 4. Service systemd.
info "création du service $UNIT"
cat > "$UNIT" <<EOF
[Unit]
Description=GNSS-base-RTK (station de base GNSS)
After=network-online.target
Wants=network-online.target

[Service]
User=$SERVICE_USER
SupplementaryGroups=dialout
WorkingDirectory=$SERVICE_HOME
ExecStart=$BIN_DST $CONF_DST
Restart=always
RestartSec=5

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable --now gnss-base-rtk

info "installé. Suivre les traces : journalctl -u gnss-base-rtk -f"
info "page d'état : http://$(hostname -I | awk '{print $1}'):8080/"
info "configuration : http://$(hostname -I | awk '{print $1}'):8080/config"
echo "Note : le groupe dialout prend effet à la prochaine connexion de $SERVICE_USER."
