#!/bin/sh
# Run every stage even when an earlier one fails.
set -u
case "${1-}:$#" in
    :0|--live:1) ;;
    *) echo 'usage: check.sh [--live]' >&2; exit 2 ;;
esac
cd "$(dirname "$0")" || exit 1
result=0
summary=
for stage in tests lint e2e; do
    echo "=== $stage ==="
    if [ "$stage" = e2e ]; then
        "./check-$stage.sh" "$@"
    else
        "./check-$stage.sh"
    fi
    code=$?
    case "$code" in
        0) status=PASS ;;
        77) status=UNAVAILABLE; [ "$result" -ne 0 ] || result=77 ;;
        *) status="FAIL (exit $code)"; result=1 ;;
    esac
    summary="$summary
$stage  $status"
done
printf '%s\n' "$summary"
exit "$result"
