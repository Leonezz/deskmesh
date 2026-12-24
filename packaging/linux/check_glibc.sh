#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
  echo "Usage: $0 <binary> [max_glibc_version|static]" >&2
  exit 1
fi

BIN="$1"
LIMIT="${2:-2.35}"

if [ ! -f "$BIN" ]; then
  echo "ERROR: binary not found: $BIN" >&2
  exit 1
fi

if [ "$LIMIT" = "static" ]; then
  FILE_INFO="$(file "$BIN")"
  echo "$FILE_INFO"
  if ! printf '%s' "$FILE_INFO" | grep -q "ELF"; then
    echo "ERROR: expected an ELF binary: $BIN" >&2
    exit 1
  fi
  NEEDED="$(readelf -d "$BIN" | grep '(NEEDED)' || true)"
  if [ -n "$NEEDED" ]; then
    echo "ERROR: expected a fully static binary with no DT_NEEDED entries, found:" >&2
    echo "$NEEDED" >&2
    exit 1
  fi
  echo "OK: $BIN is fully static (no DT_NEEDED libraries)"
  exit 0
fi

GLIBC_VERSIONS="$(objdump -T "$BIN" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu || true)"
if [ -z "$GLIBC_VERSIONS" ]; then
  echo "OK: $BIN has no GLIBC_* symbol version requirements"
  exit 0
fi

MAX_GLIBC="$(printf '%s\n' "$GLIBC_VERSIONS" | tail -n 1 | sed 's/^GLIBC_//')"
echo "$BIN max GLIBC requirement: $MAX_GLIBC (limit: $LIMIT)"

HIGHEST="$(printf '%s\n%s\n' "$LIMIT" "$MAX_GLIBC" | sort -V | tail -n 1)"
if [ "$HIGHEST" != "$LIMIT" ]; then
  echo "ERROR: $BIN requires GLIBC_$MAX_GLIBC, which exceeds limit GLIBC_$LIMIT" >&2
  exit 1
fi

echo "OK: $BIN satisfies GLIBC <= $LIMIT"
