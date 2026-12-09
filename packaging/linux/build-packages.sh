#!/usr/bin/env bash
set -euo pipefail

# Packages Celari (celari-app + celari-cli) into Linux installers:
#   - Debian/Ubuntu package (.deb)
#   - Portable archive (.tar.gz) with install.sh
#   - Universal AppImage (.AppImage) when appimagetool is available
#   - SHA256SUMS.txt

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION=""
BIN_DIR="${ROOT_DIR}/target/release"
OUT_DIR="${ROOT_DIR}/dist"
REQUIRE_APPIMAGE=false

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version)
      VERSION="$2"
      shift 2
      ;;
    --bin-dir)
      BIN_DIR="$2"
      shift 2
      ;;
    --out-dir)
      OUT_DIR="$2"
      shift 2
      ;;
    --require-appimage)
      REQUIRE_APPIMAGE=true
      shift
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

if [[ -z "${VERSION}" ]]; then
  VERSION="$(awk '
    /^\[workspace\.package\]/ { in_section=1; next }
    /^\[/ { in_section=0 }
    in_section && /^version[[:space:]]*=/ {
      gsub(/.*=[[:space:]]*"/, "")
      gsub(/".*/, "")
      print
      exit
    }
  ' "${ROOT_DIR}/Cargo.toml")"
fi

UNAME_ARCH="$(uname -m)"
case "${UNAME_ARCH}" in
  x86_64)
    DEB_ARCH="amd64"
    ARCH_NAME="x86_64"
    ;;
  aarch64|arm64)
    DEB_ARCH="arm64"
    ARCH_NAME="aarch64"
    ;;
  *)
    DEB_ARCH="$(dpkg --print-architecture 2>/dev/null || echo "${UNAME_ARCH}")"
    ARCH_NAME="${UNAME_ARCH}"
    ;;
esac

APP_BIN="${BIN_DIR}/celari-app"
CLI_BIN="${BIN_DIR}/celari-cli"
DESKTOP_FILE="${ROOT_DIR}/crates/celari-app/assets/celari.desktop"
ICON_SVG="${ROOT_DIR}/crates/celari-app/assets/celari.svg"
README_FILE="${ROOT_DIR}/README.md"

for f in "${APP_BIN}" "${CLI_BIN}" "${DESKTOP_FILE}" "${ICON_SVG}"; do
  if [[ ! -f "${f}" ]]; then
    echo "Error: required file not found: ${f}" >&2
    exit 1
  fi
done

mkdir -p "${OUT_DIR}"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

# Copy and optionally strip binaries once
STAGE_BIN="${WORK_DIR}/bin"
mkdir -p "${STAGE_BIN}"
cp "${APP_BIN}" "${STAGE_BIN}/celari-app"
cp "${CLI_BIN}" "${STAGE_BIN}/celari-cli"
chmod 755 "${STAGE_BIN}/celari-app" "${STAGE_BIN}/celari-cli"
if command -v strip >/dev/null 2>&1; then
  strip --strip-unneeded "${STAGE_BIN}/celari-app" "${STAGE_BIN}/celari-cli" || true
fi

# ---------------------------------------------------------------------------
# 1. Build .deb package
# ---------------------------------------------------------------------------
echo "==> Building .deb package (v${VERSION}, ${DEB_ARCH})..."
DEB_ROOT="${WORK_DIR}/deb"
mkdir -p \
  "${DEB_ROOT}/DEBIAN" \
  "${DEB_ROOT}/usr/bin" \
  "${DEB_ROOT}/usr/share/applications" \
  "${DEB_ROOT}/usr/share/icons/hicolor/scalable/apps" \
  "${DEB_ROOT}/usr/share/doc/celari"

install -m 755 "${STAGE_BIN}/celari-app" "${DEB_ROOT}/usr/bin/celari-app"
install -m 755 "${STAGE_BIN}/celari-cli" "${DEB_ROOT}/usr/bin/celari-cli"
install -m 644 "${DESKTOP_FILE}" "${DEB_ROOT}/usr/share/applications/celari.desktop"
install -m 644 "${ICON_SVG}" "${DEB_ROOT}/usr/share/icons/hicolor/scalable/apps/celari.svg"
if [[ -f "${README_FILE}" ]]; then
  install -m 644 "${README_FILE}" "${DEB_ROOT}/usr/share/doc/celari/README.md"
fi

INSTALLED_SIZE="$(du -sk "${DEB_ROOT}/usr" | awk '{print $1}')"

cat > "${DEB_ROOT}/DEBIAN/control" <<EOF
Package: celari
Version: ${VERSION}
Section: graphics
Priority: optional
Architecture: ${DEB_ARCH}
Installed-Size: ${INSTALLED_SIZE}
Depends: libc6, libasound2 | libasound2t64
Recommends: ffmpeg
Maintainer: Celari Contributors
Description: 2D vector animation studio and headless CLI/MCP engine
 Celari is a 2D vector animation studio written in Rust with a strictly
 decoupled, headless-first architecture. Includes the Celari Studio desktop
 application (celari-app) and headless CLI + MCP server (celari-cli).
EOF

cat > "${DEB_ROOT}/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t /usr/share/icons/hicolor || true
fi
EOF
chmod 755 "${DEB_ROOT}/DEBIAN/postinst"

cp "${DEB_ROOT}/DEBIAN/postinst" "${DEB_ROOT}/DEBIAN/postrm"
chmod 755 "${DEB_ROOT}/DEBIAN/postrm"

DEB_OUT="${OUT_DIR}/celari_${VERSION}_${DEB_ARCH}.deb"
dpkg-deb --build --root-owner-group "${DEB_ROOT}" "${DEB_OUT}"

# ---------------------------------------------------------------------------
# 2. Build portable .tar.gz archive
# ---------------------------------------------------------------------------
echo "==> Building .tar.gz archive (v${VERSION}, ${ARCH_NAME})..."
TAR_NAME="celari-${VERSION}-linux-${ARCH_NAME}"
TAR_ROOT="${WORK_DIR}/${TAR_NAME}"
mkdir -p "${TAR_ROOT}"

install -m 755 "${STAGE_BIN}/celari-app" "${TAR_ROOT}/celari-app"
install -m 755 "${STAGE_BIN}/celari-cli" "${TAR_ROOT}/celari-cli"
install -m 644 "${DESKTOP_FILE}" "${TAR_ROOT}/celari.desktop"
install -m 644 "${ICON_SVG}" "${TAR_ROOT}/celari.svg"
install -m 755 "${ROOT_DIR}/packaging/linux/install.sh" "${TAR_ROOT}/install.sh"
if [[ -f "${README_FILE}" ]]; then
  install -m 644 "${README_FILE}" "${TAR_ROOT}/README.md"
fi

TAR_OUT="${OUT_DIR}/${TAR_NAME}.tar.gz"
tar -C "${WORK_DIR}" -czf "${TAR_OUT}" "${TAR_NAME}"

# ---------------------------------------------------------------------------
# 3. Build universal .AppImage (when appimagetool is available)
# ---------------------------------------------------------------------------
APPIMAGETOOL="$(command -v appimagetool 2>/dev/null || true)"
if [[ -n "${APPIMAGETOOL}" ]]; then
  echo "==> Building .AppImage (v${VERSION}, ${ARCH_NAME})..."
  APPDIR="${WORK_DIR}/Celari.AppDir"
  mkdir -p \
    "${APPDIR}/usr/bin" \
    "${APPDIR}/usr/share/applications" \
    "${APPDIR}/usr/share/icons/hicolor/scalable/apps" \
    "${APPDIR}/usr/share/icons/hicolor/256x256/apps"

  install -m 755 "${STAGE_BIN}/celari-app" "${APPDIR}/usr/bin/celari-app"
  install -m 755 "${STAGE_BIN}/celari-cli" "${APPDIR}/usr/bin/celari-cli"
  install -m 644 "${DESKTOP_FILE}" "${APPDIR}/usr/share/applications/celari.desktop"
  install -m 644 "${DESKTOP_FILE}" "${APPDIR}/celari.desktop"
  install -m 644 "${ICON_SVG}" "${APPDIR}/usr/share/icons/hicolor/scalable/apps/celari.svg"

  if command -v rsvg-convert >/dev/null 2>&1; then
    rsvg-convert -w 256 -h 256 "${ICON_SVG}" -o "${APPDIR}/celari.png"
    cp "${APPDIR}/celari.png" "${APPDIR}/usr/share/icons/hicolor/256x256/apps/celari.png"
    ln -sf celari.png "${APPDIR}/.DirIcon"
  else
    cp "${ICON_SVG}" "${APPDIR}/celari.svg"
    ln -sf celari.svg "${APPDIR}/.DirIcon"
  fi

  cat > "${APPDIR}/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export PATH="${HERE}/usr/bin:${PATH}"
if [ "$(basename "$0")" = "celari-cli" ]; then
  exec "${HERE}/usr/bin/celari-cli" "$@"
fi
exec "${HERE}/usr/bin/celari-app" "$@"
EOF
  chmod 755 "${APPDIR}/AppRun"

  APPIMAGE_OUT="${OUT_DIR}/Celari-${VERSION}-${ARCH_NAME}.AppImage"
  ARCH="${ARCH_NAME}" "${APPIMAGETOOL}" --appimage-extract-and-run "${APPDIR}" "${APPIMAGE_OUT}"
  chmod 755 "${APPIMAGE_OUT}"
elif [[ "${REQUIRE_APPIMAGE}" == "true" ]]; then
  echo "Error: appimagetool is required (--require-appimage) but not found on PATH" >&2
  exit 1
else
  echo "==> Skipping .AppImage (appimagetool not installed locally)"
fi

# ---------------------------------------------------------------------------
# 4. Generate SHA256SUMS.txt
# ---------------------------------------------------------------------------
echo "==> Generating SHA256SUMS.txt..."
(
  cd "${OUT_DIR}"
  shopt -s nullglob
  FILES=( *.deb *.tar.gz *.AppImage )
  if (( ${#FILES[@]} > 0 )); then
    sha256sum "${FILES[@]}" > SHA256SUMS.txt
  fi
)

echo "==> Packaging complete. Artifacts in ${OUT_DIR}:"
ls -lh "${OUT_DIR}"
