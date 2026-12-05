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
    all | two-key | pressed-knob | pressed-actions | action-tools | led | led-software | led-status | led-modes | storage | app-profiles | terminal-tmux | app-fallback) ;;
    *)
        printf 'Usage: %s [all|two-key|pressed-knob|pressed-actions|action-tools|led|led-software|led-status|led-modes|storage|app-profiles|terminal-tmux|app-fallback]\n' "$0" >&2
        exit 2
        ;;
esac

test_app_name='Ghostty'
test_profile_name='Ghostty + tmux'
test_profile_applications='["com.mitchellh.ghostty", "Ghostty", "ghostty"]'
if [[ "$mode" == terminal-tmux ]]; then
    if [[ $(uname -s) != Darwin ]]; then
        printf 'The terminal-tmux guided test currently requires macOS Terminal.\n' >&2
        exit 2
    fi
    test_app_name='Terminal'
    test_profile_name='Terminal + tmux'
    test_profile_applications='["com.apple.Terminal", "Terminal"]'
fi

key1_test_action='{ Scroll = { horizontal = 0, vertical = 0 } }'
key2_test_action='{ Scroll = { horizontal = 0, vertical = 0 } }'
key3_test_action='{ Scroll = { horizontal = 0, vertical = 0 } }'
key4_test_action='{ Scroll = { horizontal = 0, vertical = 0 } }'
knob_press_test_action='{ Scroll = { horizontal = 0, vertical = 0 } }'
clockwise_test_action='{ Scroll = { horizontal = 0, vertical = 0 } }'
counter_clockwise_test_action='{ Scroll = { horizontal = 0, vertical = 0 } }'
if [[ "$mode" == action-tools ]]; then
    key1_test_action='{ LaunchApplication = { target = "com.apple.Terminal" } }'
    key2_test_action='"BrightnessUp"'
    key3_test_action='"BrightnessDown"'
    key4_test_action='{ MouseClick = { button = "Right", clicks = 1 } }'
    clockwise_test_action='{ Scroll = { horizontal = 0, vertical = 20 } }'
    counter_clockwise_test_action='{ Scroll = { horizontal = 0, vertical = -20 } }'
fi

if pgrep -ix hagibis; then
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
tmux_session=''
left_pane=''
right_pane=''
original_led_effect=''
led_restore_pending=false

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
    local question=${5:-Does this match what you did?}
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
            read_reply "$question [Y/n/r=repeat/s=skip/q=quit] "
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

read_led_effect() {
    local output effect
    output=$("$binary" led-effect)
    effect=${output#effect=}
    effect=${effect%% *}
    if [[ ! "$effect" =~ ^[0-9]+$ ]]; then
        printf 'Could not parse LED effect response: %s\n' "$output" >&2
        return 1
    fi
    printf '%s\n' "$effect"
}

restore_original_led() {
    "$binary" led-effect "$original_led_effect" >/dev/null
    if [[ $(read_led_effect) == "$original_led_effect" ]]; then
        led_restore_pending=false
        return 0
    fi
    return 1
}

check_software_led() {
    local alternate=3
    original_led_effect=$(read_led_effect)
    led_restore_pending=true
    printf '\nSaved the original LED effect: %s.\n' "$original_led_effect"
    record PASS 'Software LED state read'
    if [[ "$original_led_effect" == 3 ]]; then
        alternate=5
    fi
    "$binary" led-effect "$alternate" >/dev/null
    check_led_gesture 'Software RGB effect selection' \
        "The script selected RGB effect $alternate." \
        'Did the light turn on or change to another RGB effect?' || true
    if ! "$aborted"; then
        "$binary" led-effect 0 >/dev/null
        check_led_gesture 'Software LED off' \
            'The script selected effect 0.' \
            'Is the light off now?' || true
    fi
    if ! "$aborted"; then
        "$binary" led-effect 5 >/dev/null
        check_led_gesture 'Software LED on and effect selection' \
            'The script selected effect 5.' \
            'Did the light turn on with an RGB effect?' || true
    fi
    if restore_original_led; then
        printf 'Restored and verified original LED effect %s.\n' "$original_led_effect"
        record PASS 'Original LED effect restoration'
    else
        record FAIL 'Original LED effect restoration'
    fi
}

check_led_modes() {
    local effect reply
    local count=0
    local complete=false
    original_led_effect=$(read_led_effect)
    led_restore_pending=true
    printf '\nSaved the original LED effect: %s.\n' "$original_led_effect"
    printf 'Starting at effect 1. Effect 0 is off and is not counted as a color mode.\n'
    printf 'Answer y only for a visible effect not already seen during this run.\n'
    for ((effect = 1; effect <= 32; effect += 1)); do
        "$binary" led-effect "$effect" >/dev/null
        printf '\nSelected RGB effect %d (confirmed available: %d).\n' "$effect" "$count"
        while true; do
            read_reply 'Is this a new visible RGB effect? [y=new, r=repeated, n=no effect, q=quit] '
            case "$reply" in
                y | Y)
                    count=$((count + 1))
                    led_changes=$((led_changes + 1))
                    record PASS "RGB effect $effect is available"
                    break
                    ;;
                r | R | n | N)
                    complete=true
                    break
                    ;;
                q | Q)
                    aborted=true
                    record UNVERIFIED "RGB mode count (stopped after $count confirmed modes)"
                    break
                    ;;
                *) printf 'Please enter y, r, n, or q.\n' ;;
            esac
        done
        if "$complete" || "$aborted"; then
            break
        fi
    done
    if "$complete"; then
        printf '\nEffect %d did not add a new visible mode. Confirmed RGB color modes: %d.\n' "$effect" "$count"
        record PASS "Confirmed RGB mode count: $count (excluding off)"
    elif ! "$aborted"; then
        record UNVERIFIED 'RGB mode count (32 effects checked without reaching the end)'
    fi
    if restore_original_led; then
        printf 'Restored and verified original LED effect %s.\n' "$original_led_effect"
        record PASS 'Original LED effect restoration'
    else
        record FAIL 'Original LED effect restoration'
    fi
}

check_led_status() {
    original_led_effect=$(read_led_effect)
    led_restore_pending=true
    printf '\nSaved the original LED effect: %s. Status changes are temporary.\n' "$original_led_effect"
    if start_driver; then
        check_led_gesture 'Ready status pattern' \
            'Custom mode is active with ready + activity status.' \
            'Did the light change to the slow breathing ready pattern?' || true
        if ! "$aborted"; then
            check_action 'Activity status pattern' \
                'Press and release the top-left hub key once, then watch the light.' \
                'key 1 ×1: Scroll (1, 0)' 1 \
                'Did the light orbit briefly, then return to the ready pattern?' || true
        fi
        if ! stop_driver; then
            record FAIL 'Status driver shutdown'
        fi
        if [[ $(read_led_effect) == "$original_led_effect" ]]; then
            record PASS 'Original LED effect restored after status mode'
        else
            record FAIL 'Original LED effect restored after status mode'
        fi
        if verify_restoration; then
            record PASS 'Firmware restoration after status mode'
        else
            record FAIL 'Firmware restoration after status mode'
        fi
    else
        record FAIL 'Status driver startup'
    fi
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

setup_tmux() {
    local i
    if ! command -v tmux >/dev/null 2>&1; then
        printf 'tmux is required for the app-profile test.\n' >&2
        return 1
    fi
    tmux_session="hagibis-knob-check-$$"
    tmux new-session -d -s "$tmux_session" -n one
    for ((i = 0; i < 100; i += 1)); do
        if left_pane=$(tmux display-message -p -t "$tmux_session:one" '#{pane_id}' 2>/dev/null); then
            break
        fi
        sleep 0.05
    done
    if [[ -z "$left_pane" ]]; then
        printf 'The tmux practice session did not become ready.\n' >&2
        return 1
    fi
    right_pane=$(tmux split-window -h -P -F '#{pane_id}' -t "$left_pane")
    tmux new-window -d -t "$tmux_session:" -n two
    tmux new-window -d -t "$tmux_session:" -n three
    tmux select-window -t "$tmux_session:one"
    tmux select-pane -t "$right_pane"
    printf '\nCreated an isolated tmux session named %s.\n' "$tmux_session"
    printf 'It has windows one/two/three and two side-by-side panes in window one.\n'
    printf 'Open a separate %s window or tab and run:\n\n' "$test_app_name"
    printf '  tmux attach-session -t %s\n\n' "$tmux_session"
    read_reply 'Attach it, return to this script, then press Return [q=quit]: '
    if [[ "$reply" == q || "$reply" == Q ]]; then
        aborted=true
        return 1
    fi
}

check_app_profiles() {
    tmux select-window -t "$tmux_session:one"
    tmux select-pane -t "$right_pane"
    check_action "$test_app_name profile: left pane" \
        'In the attached tmux window, press the top-left hub key, then return to this script.' \
        "$test_profile_name: key 1 ×1: tmux: left pane" 1 \
        'Did tmux select the pane to the left without a prefix?' || true
    if ! "$aborted"; then
        check_action "$test_app_name profile: right pane" \
            'In the attached tmux window, press the bottom-right hub key, then return to this script.' \
            "$test_profile_name: key 3 ×1: tmux: right pane" 3 \
            'Did tmux select the pane to the right without a prefix?' || true
    fi
    if ! "$aborted"; then
        tmux select-window -t "$tmux_session:one"
        check_action "$test_app_name profile: next window" \
            'Wait two seconds. In tmux window one, rotate clockwise one detent, then return here.' \
            "$test_profile_name: slow rotation ×1: tmux: next window" 6 \
            'Did tmux switch to window two without a prefix?' || true
    fi
    if ! "$aborted"; then
        tmux select-window -t "$tmux_session:two"
        check_action "$test_app_name profile: previous window" \
            'Wait two seconds. In tmux window two, rotate counterclockwise one detent, then return here.' \
            "$test_profile_name: slow rotation ×1: tmux: previous window" 5 \
            'Did tmux switch back to window one without a prefix?' || true
    fi
    if ! "$aborted"; then
        tmux select-window -t "$tmux_session:one"
        tmux select-window -t "$tmux_session:two"
        tmux select-window -t "$tmux_session:one"
        check_action "$test_app_name profile: last window" \
            'In the attached tmux window, press and release the knob, then return here.' \
            "$test_profile_name: knob press ×1: tmux: last window" 0 \
            'Did tmux switch to the previously active window without a prefix?' || true
    fi
    if ! "$aborted"; then
        check_action "Non-$test_app_name global fallback" \
            "Switch to TextEdit or another non-$test_app_name app. Press the top-right hub key there, then return here." \
            'key 4 ×1: Scroll (0, 0)' 4 \
            "Was a non-$test_app_name app active, with only the harmless global action logged?" || true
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
    if "$led_restore_pending" && ! restore_original_led; then
        printf 'Could not restore the original LED effect %s.\n' "$original_led_effect" >&2
        record FAIL 'LED restoration during cleanup'
        status=1
    fi
    if [[ -n "$tmux_session" ]]; then
        tmux kill-session -t "$tmux_session" 2>/dev/null || true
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

cat > "$config" <<EOF
format_version = 1
keys = [
    $key1_test_action,
    $key2_test_action,
    $key3_test_action,
    $key4_test_action,
]
knob_press = $knob_press_test_action
clockwise = $clockwise_test_action
counter_clockwise = $counter_clockwise_test_action
EOF

if [[ "$mode" == pressed-actions ]]; then
    cat >> "$config" <<'EOF'
pressed_clockwise = { Scroll = { horizontal = 0, vertical = 0 } }
pressed_counter_clockwise = { Scroll = { horizontal = 0, vertical = 0 } }
EOF
fi

if [[ "$mode" == led-status ]]; then
    cat >> "$config" <<'EOF'
led_status = "CustomModeAndActivity"
EOF
fi

cat >> "$config" <<'EOF'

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
EOF

if [[ "$mode" != pressed-actions ]]; then
    cat >> "$config" <<'EOF'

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
fi

if [[ "$mode" == app-profiles || "$mode" == terminal-tmux || "$mode" == app-fallback ]]; then
    cat >> "$config" <<EOF

[[profiles]]
name = "$test_profile_name"
enabled = true
applications = $test_profile_applications
terminal = true
keys = [
    { Tmux = { operation = { SelectPane = { direction = "Left" } } } },
    { Tmux = { operation = { SelectPane = { direction = "Down" } } } },
    { Tmux = { operation = { SelectPane = { direction = "Right" } } } },
    { Tmux = { operation = { SelectPane = { direction = "Up" } } } },
]
knob_press = { Tmux = { operation = "LastWindow" } }
clockwise = { Tmux = { operation = "NextWindow" } }
counter_clockwise = { Tmux = { operation = "PreviousWindow" } }

[profiles.acceleration]
medium_max_interval_ms = 180
fast_max_interval_ms = 70
slow_repeat = 1
medium_repeat = 1
fast_repeat = 1
EOF
fi

if [[ "$mode" == led-status ]]; then
    device_id=$("$binary" devices | while IFS= read -r line; do
        printf '%s\n' "${line#id=}" | cut -d' ' -f1
        break
    done)
    if [[ -n "$device_id" ]]; then
        cat >> "$config" <<EOF

[[devices]]
id = "$device_id"
name = "Guided per-device test"
keys = [
    { Scroll = { horizontal = 1, vertical = 0 } },
    { Scroll = { horizontal = 0, vertical = 0 } },
    { Scroll = { horizontal = 0, vertical = 0 } },
    { Scroll = { horizontal = 0, vertical = 0 } },
]
knob_press = { Scroll = { horizontal = 0, vertical = 0 } }
clockwise = { Scroll = { horizontal = 0, vertical = 0 } }
counter_clockwise = { Scroll = { horizontal = 0, vertical = 0 } }
led_status = "CustomModeAndActivity"

[devices.acceleration]
medium_max_interval_ms = 180
fast_max_interval_ms = 70
slow_repeat = 1
medium_repeat = 2
fast_repeat = 5
EOF
    fi
fi

if [[ "$mode" == led-software || "$mode" == led-modes ]]; then
    printf '\nThis test changes the RGB effect temporarily, but not your saved settings or key assignments.\n'
    printf 'Watch the hub light when the script selects effects and answer the visible-response questions.\n'
    if [[ "$mode" == led-modes ]]; then
        printf 'Mark repeated or unavailable effects so the script can stop and calculate the total.\n'
    fi
    printf 'The script restores the original RGB effect on exit.\n'
else
    printf '\nThis test changes device assignments temporarily, but not your saved settings.\n'
    if [[ "$mode" == app-profiles || "$mode" == terminal-tmux ]]; then
        printf '%s actions control only the isolated tmux session; other apps use harmless test actions.\n' "$test_app_name"
        printf 'You will switch between the test tmux window, another app, and this script.\n'
    elif [[ "$mode" == action-tools ]]; then
        printf 'This test launches Terminal, raises then restores brightness, and tests a right click and wheel scrolling.\n'
        printf 'No URLs are opened and no files are changed. Device assignments are restored on exit.\n'
    elif [[ "$mode" == app-fallback ]]; then
        printf 'The non-Ghostty action is a zero-distance scroll: no visible effect is expected.\n'
        printf 'The test verifies the foreground app and global binding in the driver log.\n'
    else
        printf 'All test actions are zero-distance scrolls: logs appear without changing volume or typing.\n'
        printf 'Identify the keys clockwise from the top-left. Operate only the hub during input steps.\n'
    fi
    printf 'The script restores key assignments on exit. LED checks use hardware gestures.\n'
fi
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

if [[ "$mode" == app-profiles || "$mode" == terminal-tmux ]] && ! setup_tmux; then
    if "$aborted"; then
        record UNVERIFIED 'tmux practice session setup (aborted)'
    else
        record FAIL 'tmux practice session setup'
    fi
    exit 1
fi

if [[ "$mode" == led-status ]]; then
    check_led_status
    exit $?
fi

if [[ "$mode" == storage ]]; then
    check_storage
    exit $?
fi

if [[ "$mode" == led-software ]]; then
    check_software_led
    exit $?
fi

if [[ "$mode" == led-modes ]]; then
    check_led_modes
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
    if [[ "$mode" == pressed-actions ]] && ! "$aborted"; then
        check_action 'Direct pressed clockwise binding' 'Hold the knob down, rotate clockwise one detent, then release the knob.' 'slow pressed clockwise rotation ×1: Scroll (0, 0)' 8 || true
        if ! "$aborted"; then check_action 'Direct pressed counterclockwise binding' 'Hold the knob down, rotate counterclockwise one detent, then release the knob.' 'slow pressed counterclockwise rotation ×1: Scroll (0, 0)' 7 || true; fi
    fi
    if [[ "$mode" == action-tools ]] && ! "$aborted"; then
        check_action 'Launch application' 'Press the top-left hub key once.' 'key 1 ×1: Launch: com.apple.Terminal' 1 \
            'Did Terminal launch or become active?' || true
        if ! "$aborted"; then check_action 'Brightness up' 'Press the bottom-left hub key once.' 'key 2 ×1: Brightness up' 2 \
            'Did the display brightness increase?' || true; fi
        if ! "$aborted"; then check_action 'Brightness down (restore)' 'Press the bottom-right hub key once.' 'key 3 ×1: Brightness down' 3 \
            'Did the display brightness return to its previous level?' || true; fi
        if ! "$aborted"; then check_action 'Mouse right click' 'In Terminal, move the pointer over its content, then press the top-right hub key once.' 'key 4 ×1: Mouse right click ×1' 4 \
            'Did a right-click context menu appear?' || true; fi
        if ! "$aborted"; then check_action 'Mouse wheel down' 'Dismiss the menu. Use a scrollable Terminal/document view, wait two seconds, then rotate clockwise one detent.' 'slow rotation ×1: Scroll (0, 20)' 6 \
            'Did the view scroll?' || true; fi
        if ! "$aborted"; then check_action 'Mouse wheel up' 'Wait two seconds, then rotate counterclockwise one detent.' 'slow rotation ×1: Scroll (0, -20)' 5 \
            'Did the view scroll back?' || true; fi
    fi
    if [[ "$mode" == app-profiles || "$mode" == terminal-tmux ]] && ! "$aborted"; then
        check_app_profiles
    fi
    if [[ "$mode" == app-fallback ]] && ! "$aborted"; then
        check_action 'Non-Ghostty global fallback' \
            'Switch to TextEdit or another non-Ghostty app. Wait one second, press the top-right hub key there, then return here.' \
            'key 4 ×1: Scroll (0, 0)' 4 \
            'Was a non-Ghostty app active, with the harmless global action logged instead of tmux?' || true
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
    printf '\nThese LED checks use hardware gestures rather than software writes.\n'
    printf 'Watch the hub light during each three-second key hold.\n'
    check_led_gesture 'Hardware LED toggle' 'Hold the bottom-left key for three seconds, then release it.' 'Did the light switch on or off?' || true
    if ! "$aborted"; then check_led_gesture 'Hardware LED toggle back' 'Hold the bottom-left key for three seconds again.' 'Did the light switch back?' || true; fi
    if ! "$aborted"; then check_led_gesture 'Hardware RGB mode change' 'Turn the light on if needed, then hold the bottom-right key for three seconds.' 'Did the color or lighting effect change?' || true; fi
    if ! "$aborted"; then check_led_gesture 'Hardware LED off' 'Hold the bottom-left key for three seconds.' 'Is the light off now?' || true; fi
fi
if [[ "$mode" == all || "$mode" == led ]] && ! "$aborted" && ((led_changes == 0)); then
    record FAIL 'Hardware LED gestures (no visible response)'
fi
