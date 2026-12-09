#!/usr/bin/env bash
set -euo pipefail

# Computes the next semantic version for Celari based on:
#   1. Optional manual override argument: "patch", "minor", "major", or explicit "X.Y.Z"
#   2. Base version declared in root Cargo.toml ([workspace.package] version)
#   3. Latest vX.Y.Z git tag and Conventional Commits since that tag
#
# Outputs key=value pairs to stdout and (when running in GitHub Actions) to $GITHUB_OUTPUT.

OVERRIDE="${1:-}"

read_cargo_version() {
  awk '
    /^\[workspace\.package\]/ { in_section=1; next }
    /^\[/ { in_section=0 }
    in_section && /^version[[:space:]]*=/ {
      gsub(/.*=[[:space:]]*"/, "")
      gsub(/".*/, "")
      print
      exit
    }
  ' Cargo.toml
}

version_gt() {
  # Returns 0 if $1 > $2 (both X.Y.Z)
  local IFS=.
  local -a a=($1) b=($2)
  for i in 0 1 2; do
    if (( ${a[i]:-0} > ${b[i]:-0} )); then
      return 0
    elif (( ${a[i]:-0} < ${b[i]:-0} )); then
      return 1
    fi
  done
  return 1
}

bump_semver() {
  local base="$1"
  local kind="$2"
  local IFS=.
  local -a parts=($base)
  local major="${parts[0]:-0}"
  local minor="${parts[1]:-0}"
  local patch="${parts[2]:-0}"

  case "$kind" in
    major) echo "$((major + 1)).0.0" ;;
    minor) echo "${major}.$((minor + 1)).0" ;;
    patch) echo "${major}.${minor}.$((patch + 1))" ;;
    *)
      echo "Unknown bump kind: $kind" >&2
      exit 1
      ;;
  esac
}

emit_output() {
  local key="$1"
  local val="$2"
  echo "${key}=${val}"
  if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
    echo "${key}=${val}" >> "${GITHUB_OUTPUT}"
  fi
}

CARGO_VERSION="$(read_cargo_version)"
if [[ -z "${CARGO_VERSION}" ]]; then
  echo "Error: could not read [workspace.package] version from Cargo.toml" >&2
  exit 1
fi

LAST_TAG="$(git tag -l 'v[0-9]*.[0-9]*.[0-9]*' --sort=-v:refname | head -n 1 || true)"
HEAD_TAG="$(git tag --points-at HEAD 'v[0-9]*.[0-9]*.[0-9]*' | head -n 1 || true)"

# Avoid duplicate releases if HEAD is already tagged (unless manual override was provided)
if [[ -n "${HEAD_TAG}" && -z "${OVERRIDE}" ]]; then
  emit_output "should_release" "false"
  emit_output "version" "${HEAD_TAG#v}"
  emit_output "tag" "${HEAD_TAG}"
  emit_output "prev_tag" "${LAST_TAG}"
  exit 0
fi

NEXT_VERSION=""

if [[ -n "${OVERRIDE}" ]]; then
  case "${OVERRIDE}" in
    major|minor|patch)
      BASE="${LAST_TAG#v}"
      if [[ -z "${BASE}" ]]; then
        NEXT_VERSION="${CARGO_VERSION}"
      else
        NEXT_VERSION="$(bump_semver "${BASE}" "${OVERRIDE}")"
      fi
      ;;
    *)
      CLEAN="${OVERRIDE#v}"
      if [[ ! "${CLEAN}" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$ ]]; then
        echo "Error: invalid version override '${OVERRIDE}' (expected X.Y.Z, patch, minor, or major)" >&2
        exit 1
      fi
      NEXT_VERSION="${CLEAN}"
      ;;
  esac
elif [[ -z "${LAST_TAG}" ]]; then
  # First release: use Cargo.toml version directly
  NEXT_VERSION="${CARGO_VERSION}"
else
  LAST_VERSION="${LAST_TAG#v}"
  if version_gt "${CARGO_VERSION}" "${LAST_VERSION}"; then
    # Cargo.toml was manually bumped above the latest tag
    NEXT_VERSION="${CARGO_VERSION}"
  else
    # Inspect commits since LAST_TAG using Conventional Commits
    COMMITS="$(git log "${LAST_TAG}..HEAD" --pretty=format:'%s%n%b' || true)"
    if grep -Eq '(^BREAKING CHANGE:|^[a-zA-Z0-9_-]+(\([^)]+\))?!:)' <<< "${COMMITS}"; then
      NEXT_VERSION="$(bump_semver "${LAST_VERSION}" major)"
    elif grep -Eq '^feat(\([^)]+\))?:' <<< "${COMMITS}"; then
      NEXT_VERSION="$(bump_semver "${LAST_VERSION}" minor)"
    else
      NEXT_VERSION="$(bump_semver "${LAST_VERSION}" patch)"
    fi
  fi
fi

emit_output "should_release" "true"
emit_output "version" "${NEXT_VERSION}"
emit_output "tag" "v${NEXT_VERSION}"
emit_output "prev_tag" "${LAST_TAG}"
