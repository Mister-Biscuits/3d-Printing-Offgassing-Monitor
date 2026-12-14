#!/usr/bin/env bash
# Linux counterpart to capture_serial.ps1.
# Demuxes the board's tagged UART stream (TAG_N,ts,val, e.g. H2_1 / ETH_2 / CO2_3 / TVOC_1)
# into per-signal .csv files, one subfolder per sensor: $OUTDIR/s1/h2.csv, $OUTDIR/s2/co2.csv, ...
# Untagged rows from older single-sensor firmware (H2,ts,val) go straight into $OUTDIR.
# No dependencies beyond coreutils/stty.
#
# Usage: ./tools/capture_serial.sh [/dev/ttyUSB0] [115200] [logs/run1]
set -euo pipefail

PORT="${1:-/dev/ttyUSB0}"
BAUD="${2:-115200}"
OUTDIR="${3:-logs/run_$(date +%Y%m%d_%H%M%S)}"

mkdir -p "$OUTDIR"

stty -F "$PORT" "$BAUD" cs8 -cstopb -parenb raw -echo -echoe -echok

echo "Logging $PORT ($BAUD baud) into $OUTDIR/s<N>/{h2,ethanol,co2,tvoc}.csv -- Ctrl+C to stop"

while IFS= read -r line; do
    line="${line%$'\r'}"
    IFS=',' read -r tag ts val extra <<< "$line"

    base="${tag%%_*}"
    if [[ "$tag" == *_* ]]; then dir="$OUTDIR/s${tag#*_}"; else dir="$OUTDIR"; fi
    case "$base" in
        H2)   file=h2.csv;      header="timestamp_s,h2_raw" ;;
        ETH)  file=ethanol.csv; header="timestamp_s,ethanol_raw" ;;
        CO2)  file=co2.csv;     header="timestamp_s,co2_ppm" ;;
        TVOC) file=tvoc.csv;    header="timestamp_s,voc_ppb" ;;
        *)    file="" ;;
    esac

    if [[ -z "$file" || -n "${extra:-}" ]]; then
        echo "$line" # not a tagged data row (startup/status/ERR message) -- just show it
        continue
    fi

    mkdir -p "$dir"
    [[ -f "$dir/$file" ]] || echo "$header" > "$dir/$file"
    echo "$ts,$val" >> "$dir/$file"
done < "$PORT"
