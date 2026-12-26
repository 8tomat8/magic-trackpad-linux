#!/bin/bash -p
# Sealed build context (SPEC §15.8, SR-16): the only way Cargo is started.
PATH=/usr/bin
set -eu
case $0 in */*) cd -P -- "${0%/*}" ;; esac
D=$(pwd -P)

failed=0
fail() { printf 'sealed: %s: %s\n' "$1" "$2" >&2; failed=1; }

# Mode octal string -> true when group or others may write.
writable_by_others() { (( 8#$1 & 8#022 )); }

# C1
if [[ $UID -eq 0 || $EUID -eq 0 ]]; then fail 'running as root' "$D"; fi

# C2: home from the user database, never from HOME.
H=
ent=$(/usr/bin/getent passwd "$UID") || ent=
IFS=: read -r _ _ _ _ _ H _ <<<"$ent" || true
if [[ $H != /* || ! -d $H ]]; then
    fail 'no home directory in the user database for uid' "$UID"
    H=/nonexistent
fi

# C3
T=$H/.rustup/toolchains/stable-x86_64-unknown-linux-gnu
if [[ ! -d $T ]]; then fail 'toolchain directory missing' "$T"; fi
for tool in cargo rustc cargo-clippy clippy-driver; do
    f=$T/bin/$tool
    if [[ -L $f || ! -f $f ]]; then fail 'not a regular file' "$f"; continue; fi
    read -r owner mode < <(/usr/bin/stat -c '%u %a' -- "$f")
    if [[ $owner != "$UID" && $owner != 0 ]]; then fail 'owned by another user' "$f"; fi
    if writable_by_others "$mode"; then fail 'writable by group or others' "$f"; fi
done

# C4
for f in /usr/bin/cc /usr/bin/env; do
    if ! stat_out=$(/usr/bin/stat -L -c '%u %a' -- "$f" 2>/dev/null); then fail 'missing' "$f"; continue; fi
    read -r owner mode <<<"$stat_out"
    if [[ $owner != 0 ]]; then fail 'not owned by root' "$f"; fi
    if writable_by_others "$mode"; then fail 'writable by group or others' "$f"; fi
done

# C5: Cargo configuration in the project directory, every directory above it, and H.
dirs=("$H")
d=$D
while :; do
    dirs+=("$d")
    [[ $d == / ]] && break
    d=${d%/*}; d=${d:-/}
done
for d in "${dirs[@]}"; do
    for name in config config.toml; do
        f=${d%/}/.cargo/$name
        if [[ -e $f || -L $f ]]; then fail 'Cargo configuration file present' "$f"; fi
    done
done

case ${1-} in
check)
    exit "$failed" ;;
cargo)
    shift
    # C6
    for arg in "$@"; do
        case $arg in --config* | -Z* | +*) fail 'refused Cargo argument' "$arg" ;; esac
    done
    if [[ $failed -ne 0 ]]; then exit 1; fi
    exec /usr/bin/env -i PATH="$T/bin:/usr/bin" HOME="$H" LC_ALL=C CARGO_NET_OFFLINE=true \
        RUSTFLAGS='-C target-feature=+crt-static' "$T/bin/cargo" "$@" ;;
*)
    fail 'usage: sealed.sh check | sealed.sh cargo <arguments…>' "${1-}"
    exit 1 ;;
esac
