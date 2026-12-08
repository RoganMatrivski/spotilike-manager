#!/usr/bin/env bash
set -euo pipefail
INPUT_DIR="${1:-}"
if [[ -z "$INPUT_DIR" || ! -d "$INPUT_DIR" ]]; then
  echo "Usage: $0 /path/to/music" >&2
  exit 1
fi
command -v ffmpeg >/dev/null 2>&1 || {
  echo "ffmpeg is required but not installed." >&2
  exit 1
}
# Normalize to an absolute path so path math is reliable
ROOT_DIR="$(cd "$INPUT_DIR" && pwd -P)"
TMP_DIR="$(mktemp -d)"
cleanup() { rm -rf "$TMP_DIR"; }
trap cleanup EXIT
TARGET_BITRATE="160k"

# Snapshot existing .opus files BEFORE converting any flac, so freshly
# converted opus files (already at TARGET_BITRATE) don't get caught and
# needlessly re-encoded a second time in the downscale pass below.
EXISTING_OPUS_LIST="$TMP_DIR/existing_opus.list"
find "$ROOT_DIR" -type f -iname '*.opus' -print0 > "$EXISTING_OPUS_LIST"

# Convert FLAC -> Opus
find "$ROOT_DIR" -type f -iname '*.flac' -print0 |
while IFS= read -r -d '' FLAC_FILE; do
  REL_PATH="${FLAC_FILE#"$ROOT_DIR"/}"
  REL_DIR="$(dirname "$REL_PATH")"
  BASE_NAME="$(basename "${FLAC_FILE%.*}")"
  mkdir -p "$TMP_DIR/$REL_DIR"
  mkdir -p "$ROOT_DIR/$REL_DIR"
  TMP_OUT="$TMP_DIR/$REL_DIR/$BASE_NAME.opus"
  FINAL_OUT="$ROOT_DIR/$REL_DIR/$BASE_NAME.opus"
  echo "Converting: $REL_PATH"
  ffmpeg -hide_banner -loglevel error -y \
    -nostdin \
    -i "$FLAC_FILE" \
    -c:a libopus \
    -b:a "$TARGET_BITRATE" \
    -vbr on \
    -compression_level 10 \
    "$TMP_OUT" </dev/null
  mv -f "$TMP_OUT" "$FINAL_OUT"
  rm -f "$FLAC_FILE"
done

# Re-encode/downscale only the .opus files that existed BEFORE this run
# (i.e. not the ones we just created from flac above)
while IFS= read -r -d '' OPUS_FILE; do
  REL_PATH="${OPUS_FILE#"$ROOT_DIR"/}"
  REL_DIR="$(dirname "$REL_PATH")"
  BASE_NAME="$(basename "${OPUS_FILE%.*}")"
  mkdir -p "$TMP_DIR/$REL_DIR"
  TMP_OUT="$TMP_DIR/$REL_DIR/$BASE_NAME.opus"
  FINAL_OUT="$OPUS_FILE"
  echo "Downscaling: $REL_PATH"
  ffmpeg -hide_banner -loglevel error -y \
    -nostdin \
    -i "$OPUS_FILE" \
    -c:a libopus \
    -b:a "$TARGET_BITRATE" \
    -vbr on \
    -compression_level 10 \
    "$TMP_OUT" </dev/null
  mv -f "$TMP_OUT" "$FINAL_OUT"
done < "$EXISTING_OPUS_LIST"
