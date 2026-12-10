#!/bin/sh
set -eu
exec mark2 --base-url "$MARK2_BASE_URL" --model "$MARK2_MODEL" "$@"
