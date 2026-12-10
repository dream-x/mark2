#!/bin/sh
# Reuse the independent protocol checker once the application can be started.
set -eu

for file in server.py static/index.html static/app.js static/style.css; do
    [ -f "$file" ] || exit 0
done

here=$(cd "$(dirname "$0")" && pwd)
exec python3 -B -E -s "$here/checks/protocol.py" --post-edit
