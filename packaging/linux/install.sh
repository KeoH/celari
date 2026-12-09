#!/usr/bin/env bash
set -euo pipefail

# Installs Celari binaries (celari-app, celari-cli), desktop launcher, and icon.
# Default: user-local install under ~/.local (no root required).
# Pass --system to install system-wide under /usr/local (requires root/sudo).

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

PREFIX="${HOME}/.local"
if [[ "${1:-}" == "--system" ]]; then
  PREFIX="/usr/local"
fi

BIN_DIR="${PREFIX}/bin"
APPS_DIR="${PREFIX}/share/applications"
ICONS_DIR="${PREFIX}/share/icons/hicolor/scalable/apps"

mkdir -p "${BIN_DIR}" "${APPS_DIR}" "${ICONS_DIR}"

install -m 755 "${SCRIPT_DIR}/celari-app" "${BIN_DIR}/celari-app"
install -m 755 "${SCRIPT_DIR}/celari-cli" "${BIN_DIR}/celari-cli"
install -m 644 "${SCRIPT_DIR}/celari.svg" "${ICONS_DIR}/celari.svg"

sed \
  -e "s|^Exec=.*|Exec=${BIN_DIR}/celari-app|" \
  -e "s|^Icon=.*|Icon=celari|" \
  "${SCRIPT_DIR}/celari.desktop" > "${APPS_DIR}/celari.desktop"

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "${APPS_DIR}" || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "${PREFIX}/share/icons/hicolor" || true

echo "Celari installed to ${PREFIX}"
echo "  - Desktop app: ${BIN_DIR}/celari-app"
echo "  - Headless CLI: ${BIN_DIR}/celari-cli"
echo "  - Launcher: ${APPS_DIR}/celari.desktop"
