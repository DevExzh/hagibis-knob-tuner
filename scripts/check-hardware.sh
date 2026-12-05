#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
binary="$root/target/release/hagibis"
case "$(uname -s)" in
    Darwin | Linux) ;;
    *)
        printf 'This guided script currently supports macOS and Linux.\n' >&2
        exit 2
        ;;
esac

mode=${1:-all}
case "$mode" in
    all | two-key | pressed-knob | led | storage) ;;
    *)
        printf 'Usage: %s [all|two-key|pressed-knob|led|storage]\n' "$0" >&2
        exit 2
        ;;
esac

if pgrep -fl '/Applications/Hagibis.app/' || pgrep -fl 'target/release/hagibis'; then
    printf '\nQuit the stock app and other HAGiBiS driver instances before testing.\n' >&2
    exit 1
fi

printf 'Building the release driver...\n'
cargo build --manifest-path "$root/Cargo.toml" --workspace --release
mkdir -p "$root/target"
work_dir=$(mktemp -d "$root/target/hardware-check.XXXXXX")
config="$work_dir/input.toml"
driver_log="$work_dir/driver.log"
original="$work_dir/original.txt"
driver_pid=''
passed=0
failed=0
unverified=0
led_changes=0
results=''
aborted=false

record() {
    results+="$1: $2"$'\n'
    case "$1" in
        PASS) passed=$((passed + 1)) ;;
        FAIL) failed=$((failed + 1)) ;;
        UNVERIFIED) unverified=$((unverified + 1)) ;;
    esac
}

collect_assignments() {
    local destination=$1
    local raw="$destination.raw"
    local line
    local count=0
    : > "$destination"
    "$binary" probe > "$raw"
    while IFS= read -r line; do
        case "$line" in
            zone=*' function='*' raw='*)
                printf '%s\n' "${line%% raw=*}" >> "$destination"
                count=$((count + 1))
                ;;
        esac
    done < "$raw"
    if ((count != 9)); then
        printf 'Expected nine key assignments, received %d.\n' "$count" >&2
        return 1
    fi
}

compare_original() {
    collect_assignments "$work_dir/current.txt" && diff -u "$original" "$work_dir/current.txt"
}

restore_original() {
    local entry zone value
    while IFS= read -r entry; do
        zone=${entry%% *}
        zone=${zone#zone=}
        value=${entry#* function=}
        "$binary" set-key "$zone" "$((value))"
    done < "$original"
}

verify_restoration() {
    if compare_original; then
        printf 'Verified: all nine original key assignments are restored.\n'
        return 0
    fi
    printf '\nAssignments differ from the original; attempting recovery.\n' >&2
    restore_original
    if compare_original; then
        printf 'Recovered all original key assignments, but restoration initially failed.\n' >&2
    else
        printf 'Could not restore every original assignment; see the saved original.txt.\n' >&2
    fi
    return 1
}

log_contains() {
    local needle=$1
    local offset=$2
    local line
    while IFS= read -r line; do
        if ((offset > 0)); then
            offset=$((offset - 1))
            continue
        fi
        if [[ "$line" == *"$needle"* ]]; then
            return 0
        fi
    done < "$driver_log"
    return 1
}

show_new_logs() {
    local offset=$1
    local line
    while IFS= read -r line; do
        if ((offset > 0)); then
            offset=$((offset - 1))
        else
            printf '  %s\n' "$line"
        fi
    done < "$driver_log"
}

start_driver() {
    : > "$driver_log"
    "$binary" run --config "$config" > "$driver_log" 2>&1 &
    driver_pid=$!
    local i
    for ((i = 0; i < 150; i += 1)); do
        if log_contains 'Custom mode running' 0; then
            printf 'Driver is ready; temporary F13-F21 triggers are active.\n'
            return 0
        fi
        if ! kill -0 "$driver_pid" 2>/dev/null; then
            wait "$driver_pid" || true
            driver_pid=''
            printf 'Driver failed to start:\n' >&2
            show_new_logs 0 >&2
            return 1
        fi
        sleep 0.1
    done
    printf 'Timed out starting the driver.\n' >&2
    return 1
}

stop_driver() {
    local pid=${driver_pid:-}
    local status=0
    local i
    if [[ -z "$pid" ]]; then
        return 0
    fi
    kill -INT "$pid" 2>/dev/null || true
    for ((i = 0; i < 300; i += 1)); do
        if ! kill -0 "$pid" 2>/dev/null; then
            break
        fi
        sleep 0.1
    done
    if kill -0 "$pid" 2>/dev/null; then
        printf 'Driver did not stop within 30 seconds; forcing it to stop.\n' >&2
        kill -KILL "$pid" 2>/dev/null || true
        status=1
    fi
    wait "$pid" || status=$?
    driver_pid=''
    return "$status"
}

read_reply() {
    printf '%s' "$1"
    IFS= read -r reply || reply=q
}

check_action() {
    local name=$1
    local instruction=$2
    local expected=$3
    local zone=${4:-}
    local offset reply
    while true; do
        offset=$(wc -l < "$driver_log")
        printf '\n%s\n  %s\n' "$name" "$instruction"
        read_reply 'Operate the device, then press Return [s=skip, q=quit]: '
        case "$reply" in
            q | Q)
                record UNVERIFIED "$name (aborted)"
                aborted=true
                return 1
                ;;
            s | S)
                record UNVERIFIED "$name"
                return 0
                ;;
        esac
        if log_contains "$expected" "$offset" && { [[ -z "$zone" ]] || log_contains "zone $zone pressed" "$offset"; }; then
            printf 'Driver detected: %s (zone %s).\n' "$expected" "${zone:-?}"
            read_reply 'Does this match what you did? [Y/n/r=repeat/s=skip/q=quit] '
            case "$reply" in
                '' | y | Y) record PASS "$name"; return 0 ;;
                n | N) record FAIL "$name (wrong control or behavior)"; return 0 ;;
                r | R) continue ;;
                s | S) record UNVERIFIED "$name"; return 0 ;;
                q | Q)
                    record UNVERIFIED "$name (aborted)"
                    aborted=true
                    return 1
                    ;;
            esac
        else
            printf 'No matching action was logged. Events in this attempt:\n'
            show_new_logs "$offset"
            read_reply '[Return]=retry, f=record failure, s=skip, q=quit: '
            case "$reply" in
                f | F) record FAIL "$name (no matching driver action)"; return 0 ;;
                s | S) record UNVERIFIED "$name"; return 0 ;;
                q | Q)
                    record UNVERIFIED "$name (aborted)"
                    aborted=true
                    return 1
                    ;;
            esac
        fi
    done
}

check_led_gesture() {
    local name=$1
    local instruction=$2
    local question=$3
    local reply
    printf '\n%s\n  %s\n' "$name" "$instruction"
    read_reply "$question [y/n/u=unsure/q=quit] "
    case "$reply" in
        y | Y)
            led_changes=$((led_changes + 1))
            record PASS "$name"
            ;;
        n | N) record FAIL "$name" ;;
        u | U) record UNVERIFIED "$name" ;;
        q | Q)
            record UNVERIFIED "$name (aborted)"
            aborted=true
            return 1
            ;;
        *) record UNVERIFIED "$name (unrecognized response)" ;;
    esac
}

check_storage() {
    local actual reply i
    local connected=false
    "$binary" set-key 0 234
    collect_assignments "$work_dir/programmed.txt"
    IFS= read -r actual < "$work_dir/programmed.txt"
    if [[ "$actual" != 'zone=0 function=0x000000ea' ]]; then
        printf 'The device did not accept the temporary knob-click assignment.\n' >&2
        record FAIL 'Device-side assignment write'
        return 1
    fi
    printf '\nThe device accepted F13 for the knob click.\n'
    read_reply 'Unplug the hub, wait five seconds, reconnect it, then press Return [q=quit]: '
    if [[ "$reply" == q || "$reply" == Q ]]; then
        aborted=true
        record UNVERIFIED 'Device-side persistence (aborted)'
        return 0
    fi
    for ((i = 0; i < 20; i += 1)); do
        if collect_assignments "$work_dir/reconnected.txt"; then
            connected=true
            break
        fi
        sleep 0.5
    done
    if ! "$connected"; then
        record FAIL 'Device reconnection during persistence test'
        return 1
    fi
    IFS= read -r actual < "$work_dir/reconnected.txt"
    if [[ "$actual" == 'zone=0 function=0x000000ea' ]]; then
        record PASS 'Device-side assignment survives unplugging and reconnecting'
    else
        printf 'After reconnecting, the assignment was: %s\n' "$actual"
        record FAIL 'Device-side assignment persistence'
    fi
    restore_original
    if verify_restoration; then
        record PASS 'Restoration after persistence test'
    else
        record FAIL 'Restoration after persistence test'
    fi
}

cleanup() {
    local status=$?
    trap - EXIT INT TERM HUP
    if ! stop_driver; then
        printf 'The driver did not shut down cleanly.\n' >&2
        status=1
    fi
    if [[ -f "$original" ]] && ! verify_restoration; then
        status=1
    fi
    printf '\n===== Hardware check summary =====\n'
    printf '%s' "$results"
    printf 'Passed: %d; failed: %d; unverified: %d; visible LED responses: %d.\n' \
        "$passed" "$failed" "$unverified" "$led_changes"
    printf 'Logs and original assignments: %s\n' "$work_dir"
    if ((failed > 0 || unverified > 0)); then
        status=1
    fi
    if [[ "$mode" == all || "$mode" == led ]] && ((led_changes == 0)); then
        status=1
    fi
    if "$aborted"; then
        status=1
    fi
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP

cat > "$config" <<'EOF'
format_version = 1
keys = [
    { Scroll = { horizontal = 0, vertical = 0 } },
    { Scroll = { horizontal = 0, vertical = 0 } },
    { Scroll = { horizontal = 0, vertical = 0 } },
    { Scroll = { horizontal = 0, vertical = 0 } },
]
knob_press = { Scroll = { horizontal = 0, vertical = 0 } }
clockwise = { Scroll = { horizontal = 0, vertical = 0 } }
counter_clockwise = { Scroll = { horizontal = 0, vertical = 0 } }

[acceleration]
medium_max_interval_ms = 180
fast_max_interval_ms = 70
slow_repeat = 1
medium_repeat = 2
fast_repeat = 5

[[rotation_rules]]
name = "key 1 + clockwise"
direction = "Clockwise"
held_keys = 1
knob_pressed = false
band = "Any"
action = { Scroll = { horizontal = 0, vertical = 0 } }
repeat = 1

[[rotation_rules]]
name = "keys 1+4 + clockwise"
direction = "Clockwise"
held_keys = 9
knob_pressed = false
band = "Any"
action = { Scroll = { horizontal = 0, vertical = 0 } }
repeat = 2

[[rotation_rules]]
name = "pressed knob + clockwise"
direction = "Clockwise"
held_keys = 0
knob_pressed = true
band = "Any"
action = { Scroll = { horizontal = 0, vertical = 0 } }
repeat = 3

[[rotation_rules]]
name = "pressed knob + counterclockwise"
direction = "CounterClockwise"
held_keys = 0
knob_pressed = true
band = "Any"
action = { Scroll = { horizontal = 0, vertical = 0 } }
repeat = 1
EOF

printf '\nThis test changes device assignments temporarily, but not your saved settings.\n'
printf 'All test actions are zero-distance scrolls: logs appear without changing volume or typing.\n'
printf 'Identify the keys clockwise from the top-left. Operate only the hub during input steps.\n'
printf 'The script restores key assignments on exit. LED checks use hardware gestures.\n'
printf 'Connect the hub, then press Return to begin [q=quit]: '
IFS= read -r begin || begin=q
if [[ "$begin" == q || "$begin" == Q ]]; then
    aborted=true
    exit 1
fi

collect_assignments "$original"
while IFS= read -r entry; do
    value=${entry#* function=}
    if ((value >= 234 && value <= 242)); then
        printf 'A reserved F13-F21 trigger is still assigned: %s\n' "$entry" >&2
        printf 'Restore the original profile with the stock app before running this test.\n' >&2
        exit 1
    fi
done < "$original"
printf 'Saved all nine original assignments.\n'

if [[ "$mode" == storage ]]; then
    check_storage
    exit $?
fi

if start_driver; then
    if [[ "$mode" == all ]]; then
        check_action 'Key 1 (top-left)' 'Press and release the top-left key once.' 'key 1 ×1: Scroll (0, 0)' 1 || true
        if ! "$aborted"; then check_action 'Key 4 (top-right)' 'Press and release the top-right key once.' 'key 4 ×1: Scroll (0, 0)' 4 || true; fi
        if ! "$aborted"; then check_action 'Key 3 (bottom-right)' 'Press and release the bottom-right key once.' 'key 3 ×1: Scroll (0, 0)' 3 || true; fi
        if ! "$aborted"; then check_action 'Key 2 (bottom-left)' 'Press and release the bottom-left key once.' 'key 2 ×1: Scroll (0, 0)' 2 || true; fi
        if ! "$aborted"; then check_action 'Knob press' 'Press and release the knob once, without rotating it.' 'knob press ×1: Scroll (0, 0)' 0 || true; fi
        if ! "$aborted"; then check_action 'Slow clockwise rotation' 'Wait two seconds, then rotate clockwise exactly one detent.' 'slow rotation ×1: Scroll (0, 0)' 6 || true; fi
        if ! "$aborted"; then check_action 'Slow counterclockwise rotation' 'Wait two seconds, then rotate counterclockwise exactly one detent.' 'slow rotation ×1: Scroll (0, 0)' 5 || true; fi
        if ! "$aborted"; then check_action 'Medium acceleration' 'Wait two seconds. Rotate clockwise 3-4 detents at a moderate speed, about 100-170 ms between detents.' 'medium rotation ×2: Scroll (0, 0)' 6 || true; fi
        if ! "$aborted"; then check_action 'Fast acceleration' 'Turn clockwise rapidly through at least three detents, aiming for less than 70 ms between detents.' 'fast rotation ×5: Scroll (0, 0)' 6 || true; fi
        if ! "$aborted"; then check_action 'Top-left key + knob' 'Hold the top-left key, rotate clockwise one detent, then release the key.' 'key 1 + clockwise ×1: Scroll (0, 0)' 6 || true; fi
    fi
    if [[ "$mode" == all || "$mode" == two-key ]] && ! "$aborted"; then
        check_action 'Two-key combination' 'Hold the top-left and top-right keys, rotate clockwise one detent, then release both keys.' 'keys 1+4 + clockwise ×2: Scroll (0, 0)' 6 || true
    fi
    if [[ "$mode" == all || "$mode" == pressed-knob ]] && ! "$aborted"; then
        check_action 'Pressed knob + clockwise' 'Hold the knob down, rotate clockwise one detent, then release the knob.' 'pressed knob + clockwise ×3: Scroll (0, 0)' 8 || true
        if ! "$aborted"; then check_action 'Pressed knob + counterclockwise' 'Hold the knob down, rotate counterclockwise one detent, then release the knob.' 'pressed knob + counterclockwise ×1: Scroll (0, 0)' 7 || true; fi
    fi
    if ! stop_driver; then
        record FAIL 'Clean driver shutdown'
    fi
    if ! verify_restoration; then
        record FAIL 'Firmware restoration after driver session'
    else
        record PASS 'Firmware restoration after driver session'
    fi
else
    record FAIL 'Driver startup'
fi

if [[ "$mode" == all || "$mode" == led ]] && ! "$aborted"; then
    printf '\nLED checks use hardware gestures, not an unverified software command.\n'
    printf 'Watch the hub light during each three-second key hold.\n'
    check_led_gesture 'Hardware LED toggle' 'Hold the bottom-left key for three seconds, then release it.' 'Did the light switch on or off?' || true
    if ! "$aborted"; then check_led_gesture 'Hardware LED toggle back' 'Hold the bottom-left key for three seconds again.' 'Did the light switch back?' || true; fi
    if ! "$aborted"; then check_led_gesture 'Hardware RGB mode change' 'Turn the light on if needed, then hold the bottom-right key for three seconds.' 'Did the color or lighting effect change?' || true; fi
    if ! "$aborted"; then check_led_gesture 'Hardware LED off' 'Hold the bottom-left key for three seconds.' 'Is the light off now?' || true; fi
fi
if [[ "$mode" == all || "$mode" == led ]] && ! "$aborted" && ((led_changes == 0)); then
    record FAIL 'Hardware LED gestures (no visible response)'
fi
