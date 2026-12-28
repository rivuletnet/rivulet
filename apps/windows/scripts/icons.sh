#!/usr/bin/env bash
# Draws the app's, the installer's and the notification area's icons from the wave mark of the macOS icon
# (apps/macos/Support/Rivulet.icon/Assets/Waves.svg). Needs ImageMagick.
set -euo pipefail

out=$(cd "$(dirname "$0")/../App/Assets" && pwd)
work=$(mktemp -d)
trap 'rm -rf -- "${work:?}"' EXIT

wave="M5 0 C6.85 -1.22 8.28 .77 10.15 .77 C12.2 .77 13.5 -1.1 15.6 -1.1 C16.87 -1.1 18 -.52 19 0"

# draw <file> <size> <color> <plate color or none> <wave scale> <stroke>: drawn at four times
# the size. Small icons get a larger mark with a thicker line.
draw() {
    local file=$1 size=$2 color=$3 plate=$4 scale=$5 stroke=$6
    local big=$((size * 4)) unit commands=""
    unit=$(awk "BEGIN { print $big / 24 }")
    if [ "$plate" != none ]; then
        commands="scale $unit,$unit fill $plate stroke none roundrectangle 1.2,1.2 22.8,22.8 5.2,5.2"
        commands="$commands scale $(awk "BEGIN { print 1 / $unit }"),$(awk "BEGIN { print 1 / $unit }")"
    fi
    for y in -4 0 4; do
        commands="$commands push graphic-context scale $unit,$unit translate 12,12 scale $scale,$scale translate -12,$y"
        commands="$commands fill none stroke $color stroke-width $stroke stroke-linecap round path '$wave' pop graphic-context"
    done
    magick -size "${big}x$big" xc:none -draw "$commands" -resize "${size}x$size" "$work/$file-$size.png"
}

for size in 16 20 24 32 40 48 64 128 256; do
    if [ "$size" -le 24 ]; then draw app "$size" '#090909' '#ffffff' 1.12 2.2; else draw app "$size" '#090909' '#ffffff' 1 1.84; fi
done
for size in 16 20 24 32 40 48; do
    draw light "$size" '#1d1d1f' none 1.5 1.75
    draw dark "$size" '#ffffff' none 1.5 1.75
done
# One size per picture, smallest first; Windows picks the one that fits the scale. Packed by
# hand: ImageMagick writes a picture of one color with one bit of transparency.
pack() {
    for s in "${@:3}"; do magick "$work/$1-$s.png" -depth 8 "bgra:$work/$1-$s.raw"; done
    python3 - "$work/$1" "$out/$2" "${@:3}" <<'END'
import struct, sys

source, target, *sizes = sys.argv[1:]
entries, pictures = b"", b""
offset = 6 + 16 * len(sizes)
for size in map(int, sizes):
    row = size * 4
    if size < 256:
        rows = open(f"{source}-{size}.raw", "rb").read()
        color = b"".join(rows[y * row : (y + 1) * row] for y in reversed(range(size)))
        # The one-bit mask stays empty: the fourth byte of each pixel says it all.
        picture = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, 0, 0, 0, 0, 0) + color + bytes((size + 31) // 32 * 4 * size)
    else:
        picture = open(f"{source}-{size}.png", "rb").read()
    entries += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(picture), offset)
    pictures += picture
    offset += len(picture)
open(target, "wb").write(struct.pack("<HHH", 0, 1, len(sizes)) + entries + pictures)
END
}
pack app Rivulet.ico 16 20 24 32 40 48 64 128 256
cp "$work/app-256.png" "$out/../../installer/Rivulet.png"
pack light TrayLight.ico 16 20 24 32 40 48
pack dark TrayDark.ico 16 20 24 32 40 48
