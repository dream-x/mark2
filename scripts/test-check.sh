#!/bin/sh
# Check the summary contract without running any real toolchain.
set -eu
source_dir=$(cd "$(dirname "$0")" && pwd)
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

# Exercise the offline test dispatch with stubbed commands and a fake venv.
mkdir -p scripts bin bench/uitest/.venv/bin bench/tasks/chat/selftest bench/shared/board/selftest
cp "$source_dir/check-tests.sh" scripts/
for tool in cargo node python3 sh; do
    printf '%s\n' '#!/bin/sh' 'echo "$*" >> calls' > "bin/$tool"
    chmod +x "bin/$tool"
done
touch bench/tasks/chat/selftest/run.sh bench/shared/board/selftest/run.sh
code=0
PATH="$PWD/bin:$PATH" ./scripts/check-tests.sh > /dev/null 2>&1 || code=$?
test "$code" = 77
grep -qx 'bench/viewer/test-url-state.mjs' calls
if grep -q 'selftest/run.sh' calls; then exit 1; fi
touch bench/uitest/requirements.txt
cksum < bench/uitest/requirements.txt > bench/uitest/.venv/.bootstrap-stamp
cp bin/python3 bench/uitest/.venv/bin/python
PATH="$PWD/bin:$PATH" ./scripts/check-tests.sh > /dev/null
grep -qx 'bench/tasks/chat/selftest/run.sh' calls
grep -qx 'bench/shared/board/selftest/run.sh' calls
