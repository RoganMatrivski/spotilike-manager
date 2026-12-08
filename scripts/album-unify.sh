#!/usr/bin/env bash
# Usage:
#   ./album-unify.sh [--album-artist NAME] /path/to/album/*
#   ./album-unify.sh -a "Custom Artist" /path/to/album/*
#   DRY_RUN=1 ./album-unify.sh -a "Custom Artist" /path/to/album/*
#   ./album-unify.sh --force -a "Custom Artist" /path/to/album/*   (tag every file, even if not split)

set -u

VA="Various Artists"
FORCE=0

while (($#)); do
    case "$1" in
        -a|--album-artist)
            if (($# < 2)) || [[ -z "$2" ]]; then
                echo "Error: $1 requires a non-empty artist name" >&2
                exit 1
            fi
            VA=$2
            shift 2
            ;;
        -f|--force)
            FORCE=1
            shift
            ;;
        --)
            shift
            break
            ;;
        -*)
            echo "Error: Unknown option: $1" >&2
            exit 1
            ;;
        *)
            break
            ;;
    esac
done

for cmd in ffmpeg ffprobe; do
    command -v "$cmd" >/dev/null 2>&1 || {
        echo "Error: $cmd not found" >&2
        exit 1
    }
done

if (($# == 0)); then
    echo "Usage: $0 [-a|--album-artist NAME] /path/to/album/*" >&2
    exit 1
fi

DRY_RUN=${DRY_RUN:-0}

declare -A file_group file_aakey file_done seen group_count
files=()

read_tags() {
    T_album="" T_artist="" T_aa="" T_aakey="album_artist" T_comp=""
    local line k v
    while IFS= read -r line; do
        line=${line#TAG:}
        k=${line%%=*}
        v=${line#*=}
        k=${k,,}
        case "$k" in
            album)                      [[ -z $T_album ]]  && T_album=$v ;;
            artist)                     [[ -z $T_artist ]] && T_artist=$v ;;
            album_artist|albumartist|"album artist")
                if [[ -z $T_aa ]]; then T_aa=$v; T_aakey=$k; fi ;;
            compilation|tcmp)           [[ -z $T_comp ]]   && T_comp=$v ;;
        esac
    done < <(ffprobe -v error -select_streams a:0 \
        -show_entries format_tags:stream_tags \
        -of default=noprint_wrappers=1 "$1" 2>/dev/null)
}

# ---------- Pass 1: scan and group ----------
for file in "$@"; do
    [[ -f "$file" ]] || continue
    name=${file##*/}
    [[ "$name" == *.* ]] || continue

    audio=$(ffprobe -v error -select_streams a:0 \
        -show_entries stream=codec_type \
        -of default=noprint_wrappers=1:nokey=1 "$file" 2>/dev/null || true)
    [[ "$audio" == "audio" ]] || continue

    read_tags "$file"
    if [[ -z $T_album ]]; then
        echo "Skipping (no album tag): $file"
        continue
    fi

    dir=$(dirname -- "$file")
    gkey="$dir|$T_album"
    eff=${T_aa:-$T_artist}

    files+=("$file")
    file_group["$file"]=$gkey
    file_aakey["$file"]=$T_aakey
    [[ "$T_aa" == "$VA" && "$T_comp" == "1" ]] && file_done["$file"]=1

    if [[ -z ${seen["$gkey|$eff"]+x} ]]; then
        seen["$gkey|$eff"]=1
        group_count["$gkey"]=$(( ${group_count["$gkey"]:-0} + 1 ))
    fi
done

# ---------- Pass 2: tag groups with differing album artists ----------
failed=0

for file in "${files[@]}"; do
    gkey=${file_group["$file"]}
    if [[ $FORCE != 1 ]]; then
        (( ${group_count["$gkey"]} > 1 )) || continue
        [[ -z ${file_done["$file"]+x} ]] || continue
    fi

    name=${file##*/}
    ext=${name##*.}
    tmp="${file%.*}.tmp.$$.${ext}"

    opts=()
    [[ "${ext,,}" == "mp3" ]] && opts=(-id3v2_version 4)

    echo "Tagging [${gkey#*|}]: $file"
    if [[ $DRY_RUN == 1 ]]; then continue; fi

    # Ogg/Opus keep tags on the audio stream, so set them there as well as globally.
    if ffmpeg -hide_banner -loglevel error -nostdin -y \
        -i "$file" \
        -map 0 -map_metadata 0 -map_chapters 0 \
        -c copy \
        -metadata "${file_aakey["$file"]}=$VA" \
        -metadata "compilation=1" \
        -metadata:s:a:0 "${file_aakey["$file"]}=$VA" \
        -metadata:s:a:0 "compilation=1" \
        "${opts[@]}" "$tmp"; then
        if mv -f -- "$tmp" "$file"; then
            echo "Updated: $file"
        else
            echo "Error replacing: $file" >&2
            rm -f -- "$tmp"; failed=1
        fi
    else
        echo "Error processing: $file" >&2
        rm -f -- "$tmp"; failed=1
    fi
done

exit "$failed"
