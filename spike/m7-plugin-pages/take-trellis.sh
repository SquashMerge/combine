#!/bin/sh
# Takes Trellis's own drawing code, unchanged, into the ignored folder vendor/: take-trellis.sh <trellis checkout> [commit]
# It is under Trellis's own license and is never committed here. Only reads the checkout.
set -eu
FROM=$1
AT=$(git -C "$FROM" rev-parse "${2:-HEAD}")
cd "$(dirname "$0")"
rm -rf vendor/trellis && mkdir -p vendor/trellis
git -C "$FROM" archive "$AT" web | tar -x -C vendor/trellis
echo "$AT" > vendor/trellis/COMMIT
echo "Trellis at $AT"
