#!/bin/bash -p
# Static checks A1–A16 (SPEC §16.1). Stops at the first failed check, naming it; exit status 1.
PATH=/usr/bin
set -eu
case $0 in */*) cd -P -- "${0%/*}" ;; esac

fail() { printf 'audit: %s FAILED: %s\n' "$1" "$2" >&2; exit 1; }
ok() { printf 'audit: %s ok\n' "$1"; }

# grep over src/; no match (status 1) is not an error.
srch() { /usr/bin/grep -r "$@" src || [[ $? -eq 1 ]]; }

# only CHECK WHAT ALLOWED LIST: every path of LIST (one per line) must be ALLOWED; ALLOWED empty = none.
only() {
    local f
    while IFS= read -r f; do
        [[ -z $f || $f == "$3" ]] || fail "$1" "$2: $f"
    done <<<"$4"
}

# scan MODE KIND FILE: prints the lines of FILE that start mt2d or Cargo other than in the one allowed form.
# MODE all: every line; MODE md: lines of fenced code blocks and inline code spans.
scan() {
    /usr/bin/awk -v mode="$1" -v kind="$2" '
        BEGIN {
            if (kind == "cargo-run") {
                allowed = "\\./sealed\\.sh cargo"
                bad = "(^|[^[:alnum:]_.-])cargo[[:space:]]+[-+[:alnum:]]"
            } else {
                allowed = "(~|%h)/\\.local/bin/mt2d"
                bad = "(^|[^[:alnum:]_.-])mt2d[[:space:]]+(run|check|table|template|--version)([^[:alnum:]_-]|$)"
            }
        }
        function test(s) { gsub(allowed, "", s); if (s ~ bad) printf "%s:%d: %s\n", FILENAME, FNR, $0 }
        mode == "all" { test($0); next }
        /^[[:space:]]*(```|~~~)/ { fenced = !fenced; next }
        fenced { test($0); next }
        {
            s = $0
            while (match(s, /`[^`]+`/)) { test(substr(s, RSTART + 1, RLENGTH - 2)); s = substr(s, RSTART + RLENGTH) }
        }
    ' "$3"
}

# A1
[[ -f Cargo.lock ]] || fail A1 'no Cargo.lock'
n=$(/usr/bin/grep -c '^\[\[package\]\]' Cargo.lock) || true
[[ $n == 1 ]] || fail A1 "Cargo.lock lists $n packages, not 1"
ok A1

# A2: every table name, from headers and from dotted keys / inline tables (key path under its header).
names=$(/usr/bin/awk '
    function clean(s) { gsub(/[[:space:]"\047]/, "", s); return s }
    /^[[:space:]]*(#|$)/ { next }
    /^[[:space:]]*\[/ { s = $0; sub(/#.*/, "", s); gsub(/[][]/, "", s); h = clean(s); print h; next }
    /=/ { k = $0; sub(/=.*/, "", k); k = clean(k); print (h == "" ? k : h "." k) }
' Cargo.toml) || fail A2 'cannot read Cargo.toml'
bad=$(printf '%s\n' "$names" | /usr/bin/grep -E 'dependencies|^(patch|replace|workspace|target)' || true)
[[ -z $bad ]] || fail A2 "forbidden table in Cargo.toml: $bad"
ok A2

# A3
out=$(./sealed.sh cargo tree --offline --locked --edges all --prefix none) || fail A3 'the dependency tree command failed'
[[ -n $out && $out != *$'\n'* ]] || fail A3 "the dependency tree is not one line: $out"
ok A3

# A4
out=$(/usr/bin/find . -path ./target -prune -o \( -name build.rs -o -name 'rust-toolchain*' \
    -o \( -name .cargo \( -type d -o -xtype d \) \) \) -print) || fail A4 'find failed'
[[ -z $out ]] || fail A4 "forbidden file or directory: $out"
ok A4

# A5
[[ -d src ]] || fail A5 'no src directory'
out=$(srch -nF -e std::net -e process::Command -e 'include_bytes!' -e 'include_str!' -e 'include!' \
    -e 'extern crate' -e proc_macro -e home_dir -e env::vars -e set_var -e remove_var) || fail A5 'grep failed'
[[ -z $out ]] || fail A5 "forbidden name in src: $out"
ok A5

# A6
out=$(srch -lw unsafe) || fail A6 'grep failed'
only A6 'unsafe outside src/sys.rs' src/sys.rs "$out"
ok A6

# A7: names of the functions declared inside extern blocks of src/sys.rs, comments stripped.
out=$(/usr/bin/awk '
    { sub(/\/\/.*/, "") }
    !inblock && match($0, /extern[[:space:]]*("[^"]*")?[[:space:]]*\{/) {
        inblock = 1; depth = 0; $0 = substr($0, RSTART + RLENGTH - 1)
    }
    inblock {
        s = $0
        while (match(s, /fn[[:space:]]+[A-Za-z_][A-Za-z0-9_]*/)) {
            name = substr(s, RSTART, RLENGTH); sub(/^fn[[:space:]]+/, "", name); print name
            s = substr(s, RSTART + RLENGTH)
        }
        depth += gsub(/\{/, "{") - gsub(/\}/, "}")
        if (depth <= 0) inblock = 0
    }
' src/sys.rs | /usr/bin/sort) || fail A7 'cannot read src/sys.rs'
[[ $out == $'clock_gettime\nioctl\npoll\npthread_sigmask\nsigtimedwait' ]] ||
    fail A7 "foreign functions are not exactly clock_gettime, ioctl, poll, pthread_sigmask, sigtimedwait: ${out//$'\n'/ }"
ok A7

# A8. Part W (SPEC §10.2) is not built, so its src/hidraw.rs and src/bin/mt2d-click.rs exceptions are off.
out=$(srch -lF /dev/uinput) || fail A8 'grep failed'
only A8 '/dev/uinput outside src/uinput.rs' src/uinput.rs "$out"
out=$(srch -lF -e '.write(true)' -e File::create -e fs::write -e create_dir -e remove_file -e fs::rename) || fail A8 'grep failed'
only A8 'write-opening call outside src/uinput.rs' src/uinput.rs "$out"
out=$(srch -lF UnixDatagram) || fail A8 'grep failed'
only A8 'UnixDatagram outside src/service.rs' src/service.rs "$out"
out=$(srch -lF hidraw) || fail A8 'grep failed'
only A8 'hidraw in src' '' "$out"
ok A8

# A9
out=$(srch -nE '#!?\[[[:space:]]*(allow|expect)[[:space:]]*\(') || fail A9 'grep failed'
re='^src/sys\.rs:[0-9]+:[[:space:]]*#!\[allow\(unsafe_code\)\][[:space:]]*$'
[[ $out =~ $re ]] || fail A9 "allow/expect attributes other than the one #![allow(unsafe_code)] in src/sys.rs: $out"
ok A9

# A10
bin=target/release/mt2d
if [[ -f $bin ]]; then
    out=$(/usr/bin/readelf -lW -- "$bin") || fail A10 "readelf -l failed on $bin"
    [[ $out != *INTERP* ]] || fail A10 "$bin has an INTERP program header"
    out=$(/usr/bin/readelf -dW -- "$bin") || fail A10 "readelf -d failed on $bin"
    [[ $out != *NEEDED* ]] || fail A10 "$bin has a NEEDED entry"
    out=$(LD_PRELOAD=/nonexistent/mt2d-probe.so target/release/mt2d --version 2>/dev/null) && rc=0 || rc=$?
    [[ $rc == 0 ]] || fail A10 "$bin --version exited $rc under LD_PRELOAD"
    [[ $out =~ ^mt2d\ [^[:space:]]+$ ]] || fail A10 "$bin --version printed no single version line: $out"
    err=$(LD_PRELOAD=/nonexistent/mt2d-probe.so target/release/mt2d --version 2>&1 >/dev/null) || true
    [[ -z $err ]] || fail A10 "$bin --version wrote to standard error under LD_PRELOAD: $err"
    ok A10
else
    printf 'audit: A10 ok (no release binary)\n'
fi

# A11: the compiler by absolute path in the same sealed environment as sealed.sh (§15.8).
ent=$(/usr/bin/getent passwd "$UID") || fail A11 "uid $UID not in the user database"
IFS=: read -r _ _ _ _ _ H _ <<<"$ent" || true
T=$H/.rustup/toolchains/stable-x86_64-unknown-linux-gnu
rustc_v=$(/usr/bin/env -i PATH="$T/bin:/usr/bin" HOME="$H" LC_ALL=C "$T/bin/rustc" --version) || fail A11 'rustc --version failed'
cargo_v=$(./sealed.sh cargo --version) || fail A11 'the Cargo version command failed'
printf 'audit: A11 %s\naudit: A11 %s\n' "$rustc_v" "$cargo_v"
ok A11

# A12
./sealed.sh check || fail A12 './sealed.sh check failed'
for f in sealed.sh audit.sh; do
    IFS= read -r line <"$f" || true
    [[ $line == '#!/bin/bash -p' ]] || fail A12 "first line of $f is not #!/bin/bash -p"
done
[[ -f README.md && -f INSTALL.md ]] || fail A12 'no README.md or INSTALL.md'
out=$(scan all cargo-run audit.sh; scan md cargo-run README.md; scan md cargo-run INSTALL.md) || fail A12 'scan failed'
[[ -z $out ]] || fail A12 "Cargo run other than as ./sealed.sh cargo: $out"
ok A12

# A13: every env::var / env::var_os occurrence, then drop the allowed literal ones.
out=$(srch -noE 'env::var(_os)?([^_[:alnum:]][^)]*\)?|$)') || fail A13 'grep failed'
bad=$(printf '%s\n' "$out" | /usr/bin/grep -vE ':[0-9]+:env::var(_os)?\([[:space:]]*"(NOTIFY_SOCKET|XDG_CONFIG_HOME|HOME)"[[:space:]]*\)$' || true)
[[ -z $bad ]] || fail A13 "environment read other than NOTIFY_SOCKET, XDG_CONFIG_HOME, HOME: $bad"
ok A13

# A14
u=dist/mt2d.service
[[ -f $u ]] || fail A14 "no $u"
out=$(/usr/bin/grep -nE '^[[:space:]]*(Environment|PassEnvironment|ExecStartPre)' "$u") && fail A14 "forbidden line in $u: $out"
out=$(/usr/bin/grep -E '^[[:space:]]*ExecStart[[:space:]]*=' "$u") || fail A14 "no ExecStart in $u"
while IFS= read -r line; do
    [[ $line =~ ^[[:space:]]*ExecStart[[:space:]]*=[[:space:]]*%h/ ]] || fail A14 "ExecStart does not begin with %h/: $line"
done <<<"$out"
out=$(scan md mt2d-run README.md; scan md mt2d-run INSTALL.md) || fail A14 'scan failed'
[[ -z $out ]] || fail A14 "README.md or INSTALL.md starts mt2d other than as ~/.local/bin/mt2d: $out"
ok A14

# A15: the code lines of the compositor script, trimmed, comments and blank lines dropped (SPEC §14.5).
js=dist/mt2d-halt/contents/code/main.js
[[ -f $js ]] || fail A15 "no $js"
out=$(/usr/bin/awk '{ sub(/^[[:space:]]+/, ""); sub(/[[:space:]]+$/, "") } $0 != "" && !/^\/\// { print }' "$js") ||
    fail A15 "cannot read $js"
want='function halt() {
callDBus("org.freedesktop.systemd1", "/org/freedesktop/systemd1", "org.freedesktop.systemd1.Manager", "KillUnit", "mt2d.service", "main", 23);
}
workspace.windowActivated.connect(halt);
workspace.currentDesktopChanged.connect(halt);'
[[ $out == "$want" ]] || fail A15 "$js is not exactly the five lines of SPEC §14.5"
ok A15

# A16: the lines of the four key-sender files, trimmed, comments and blank lines dropped (SPEC §14.6).
for f in dist/mt2d-keys dist/mt2d-layers.socket dist/mt2d-layers@.service dist/mt2d-keys@.service; do
    [[ -f $f ]] || fail A16 "no $f"
    case $f in
    dist/mt2d-keys) want='while IFS= read -r line; do
[[ $line == [+-]* ]] && IFS= read -r pid < "$1" && [[ $pid =~ ^[1-9][0-9]*$ ]] && kill -URG "$pid"
done 2>/dev/null' ;;
    dist/mt2d-layers.socket) want='[Unit]
Description=mt2d: the layer changes of keyd, for the service manager alone
[Socket]
ListenStream=/run/mt2d-layers.sock
SocketMode=0600
Accept=yes
MaxConnections=2
[Install]
WantedBy=sockets.target' ;;
    dist/mt2d-layers@.service) want='[Unit]
Description=mt2d: one reader of the layer changes of keyd
After=keyd.service
CollectMode=inactive-or-failed
[Service]
ExecStart=/usr/bin/keyd listen
StandardInput=null
StandardOutput=socket
StandardError=journal
DynamicUser=yes
SupplementaryGroups=keyd
CapabilityBoundingSet=
ProtectHome=yes
PrivateDevices=yes
RestrictAddressFamilies=AF_UNIX
LockPersonality=yes
MemoryDenyWriteExecute=yes
RestrictRealtime=yes
SystemCallArchitectures=native' ;;
    dist/mt2d-keys@.service) want='[Unit]
Description=mt2d: halt a coasting scroll at a layer change of keyd, for user %i
Requires=mt2d-layers.socket
After=mt2d-layers.socket
StartLimitIntervalSec=0
[Service]
User=%i
ExecStart=/usr/local/lib/mt2d/mt2d-keys /sys/fs/cgroup/user.slice/user-%i.slice/user@%i.service/app.slice/mt2d.service/cgroup.procs
StandardInput=file:/run/mt2d-layers.sock
StandardOutput=null
StandardError=null
Restart=always
RestartSec=2
NoNewPrivileges=yes
CapabilityBoundingSet=
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
RestrictAddressFamilies=none
LockPersonality=yes
MemoryDenyWriteExecute=yes
RestrictRealtime=yes
SystemCallArchitectures=native
[Install]
WantedBy=multi-user.target' ;;
    esac
    out=$(/usr/bin/awk '{ sub(/^[[:space:]]+/, ""); sub(/[[:space:]]+$/, "") } $0 != "" && !/^#/ { print }' "$f") ||
        fail A16 "cannot read $f"
    [[ $out == "$want" ]] || fail A16 "$f is not exactly the lines of SPEC §14.6"
done
IFS= read -r line <dist/mt2d-keys || true
[[ $line == '#!/bin/bash -p' ]] || fail A16 'first line of dist/mt2d-keys is not #!/bin/bash -p'
ok A16

printf 'audit: all checks passed\n'
