#!/bin/sh
# Check the summary contract without running any real toolchain.
set -eu
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
cp "$(dirname "$0")/check.sh" "$scratch/"
cd "$scratch"
for stage in tests lint e2e; do
    cat > "check-$stage.sh" <<'STAGE'
#!/bin/sh
echo "$0 $*" >> calls
case "$0" in
    *lint*) exit 77 ;;
    *tests*) exit "${TEST_EXIT:-0}" ;;
esac
STAGE
    chmod +x "check-$stage.sh"
done
code=0
./check.sh --live > summary || code=$?
test "$code" = 77
grep -qx 'lint  UNAVAILABLE' summary
grep -qx './check-e2e.sh --live' calls
code=0
TEST_EXIT=1 ./check.sh > summary || code=$?
test "$code" = 1
grep -qx 'tests  FAIL (exit 1)' summary
grep -qx 'e2e  PASS' summary
