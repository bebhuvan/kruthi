#!/bin/sh
# Make site/img/tour.webp, the moving picture at the top of the README, from the website's pictures.
# Run it again when those change. It needs ImageMagick.
set -eu
cd "$(dirname "$0")/../site/img"
folder=$(mktemp -d)
trap 'rm -rf "$folder"' EXIT
set -- library-w moby-w-white moby-w-leaf moby-w-night vachana-w-white notes-w
for name in "$@"; do
    magick "$name.webp" -resize '1200x750!' "$folder/$name.png"
done
first=$1
frames=
while [ $# -gt 0 ]; do
    next=${2:-$first}
    # Each picture stays for 2.8 seconds, then fades into the next.
    frames="$frames -delay 280 $folder/$1.png -delay 8"
    for part in 25 50 75; do
        magick "$folder/$1.png" "$folder/$next.png" -define compose:args=$part -compose blend -composite \
            "$folder/$1-$part.png"
        frames="$frames $folder/$1-$part.png"
    done
    shift
done
# shellcheck disable=SC2086 # The names have no spaces.
magick $frames -loop 0 -quality 72 -define webp:method=6 tour.webp
