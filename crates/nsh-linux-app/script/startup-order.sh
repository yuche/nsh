#!/usr/bin/env bash
# Writes startup-order.txt, the order link-kit.js gives the release runner's code: the functions
# apps run while they start, in the order they first run, as demangled paths without the crates'
# hashes (`std::sys::args::unix::imp::ARGV_INIT_ARRAY::init_wrapper`), so that the list outlives
# a version or feature change; link-kit.js finds each in the runner's objects.
#
# A start runs ~3,400 of the runner's 35,000 functions, 4.5 MB of its 26 MB of code, spread
# over all of it: each first call faults in the 64 KB around it (and reads 128 KB when cold), so
# the runner kept ~15 MB of code resident and read ~18 MB to start. In first-run order they make
# one run at the start of the code section (Code Viewer: ~5 MB resident, 10 MB less PSS, the
# start 16% faster with its own files cold). A function the list misses stays where it was.
#
# Run it again after changes that move much of the start-up code (a renamed function only drops
# out of the list), on x86_64 Linux with a display, nsh on PATH and a C compiler:
#
#   crates/nsh-linux-app/script/startup-order.sh <runtime> [NAME=value | <app.tsx>]...
#
# <runtime>: a runtime with the Linux runner's link kit (`cargo xtask dist`), as NSH_RUNTIME takes
# it. Each app is packaged with a copy of the kit that keeps the symbol table, started once under
# fn-trace.c for a few seconds, and the lists are merged by first run. NAME=value sets an
# environment variable for the apps after it.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
runtime=$(realpath "$1")
shift
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -a "$runtime" "$work/runtime"
sed -i '/^"--strip-all"$/d' "$work/runtime/linux/nsh-linux-app.link/link.rsp"
cc -O2 -o "$work/fn-trace" "$here/fn-trace.c"
n=0
for app in "$@"; do
  if [[ $app =~ ^[A-Za-z_][A-Za-z0-9_]*= ]]; then
    export "${app?}"
    continue
  fi
  n=$((n + 1))
  out="$work/app-$n"
  (cd "$(dirname "$app")" &&
    NSH_RUNTIME="$work/runtime" nsh package "$(basename "$app")" --target linux --out "$out" >/dev/null)
  exe=$(find "$out" -type f -perm -u+x -exec sh -c 'head -c 4 "$1" | grep -q ELF' _ {} \; -print | head -1)
  # Function entries, and each one's names (aliases share an address).
  readelf -sW "$exe" | awk '$4 == "FUNC" && $3 != "0" && $7 != "UND" { print $2, $8 }' |
    sed 's/@.*//' > "$work/names-$n"
  cut -d' ' -f1 "$work/names-$n" | sort -u > "$work/entries-$n"
  # Its own data and config directories: an app with URL schemes registers its desktop entry.
  mkdir -p "$work/xdg-$n/data" "$work/xdg-$n/config"
  XDG_DATA_HOME="$work/xdg-$n/data" XDG_CONFIG_HOME="$work/xdg-$n/config" \
    "$work/fn-trace" "$work/entries-$n" 4 "$work/ran-$n" "$exe" >/dev/null 2>"$work/log-$n" || true
  echo "$app: $(tail -1 "$work/log-$n")"
  # '<ms> <name>' for each function run.
  awk 'NR == FNR { names[$1] = names[$1] " " $2; next }
       { m = split(names[$1], a, " "); for (i = 1; i <= m; i++) print $2, a[i] }' \
    "$work/names-$n" "$work/ran-$n" >> "$work/ran"
done
# Earliest first run over the apps, then demangled without hashes, once each.
sort -s -n -k1,1 "$work/ran" | awk '!seen[$2]++ { print $2 }' | c++filt |
  sed -E 's/\[[0-9a-f]{16}\]//g' | awk '!seen[$0]++' > "$here/../startup-order.txt"
echo "$(wc -l < "$here/../startup-order.txt") functions in $here/../startup-order.txt"
