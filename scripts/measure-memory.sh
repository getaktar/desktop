#!/usr/bin/env bash
# Measures how much memory Aktar uses in the tray on Linux, with its whole
# WebKitGTK process tree, in a few fixed states (docs/memory-usage.md). The
# Linux counterpart of scripts/measure-memory.ps1.
#
#   scripts/measure-memory.sh --exe src-tauri/target/release/aktar --label main --runs 3 --out mem.csv
#
# Each run starts the binary with --autostart (the sign-in launch: nothing
# opens), then samples:
#
#   idle          START_SETTLE seconds after launch, nothing opened
#   panel         the panel opened once (`aktar --panel`, handed over to the
#                 running copy) and closed (WM_DELETE_WINDOW, which hides
#                 it), SETTLE seconds later
#   panel-late    the same, LATE_SETTLE seconds after closing (0 skips it),
#                 then panel-reopen: opened and closed once more
#   windows       Settings and then the Library opened (aktar://settings,
#                 aktar://library) and closed, SETTLE seconds later
#   windows-late  the same, LATE_SETTLE seconds after closing
#
# and the time from asking for each window until it's mapped. Memory is
# summed over the binary and every process under it (WebKitWebProcess,
# WebKitNetworkProcess, the bubblewrap and D-Bus proxy helpers): PSS
# (shared pages split between the processes sharing them, so the sum is
# fair), USS (pages only that process has) and RSS, from
# /proc/<pid>/smaps_rollup (read with sudo -n when the sandbox hides them).
#
# Needs an X11 display in DISPLAY (a desktop session, or Xvfb: no window
# manager is needed) and xdotool. Don't run another copy of the same build
# meanwhile; a build with its own identifier keeps the installed app's
# data out of it.
set -euo pipefail
export LC_ALL=C

exe=""
label="aktar"
runs=3
start_settle=30
settle=20
late_settle=315
open_for=3
out=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --exe) exe="$2"; shift 2 ;;
    --label) label="$2"; shift 2 ;;
    --runs) runs="$2"; shift 2 ;;
    --start-settle) start_settle="$2"; shift 2 ;;
    --settle) settle="$2"; shift 2 ;;
    --late-settle) late_settle="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    # NAME=VALUE for the app (repeatable).
    --env) export "${2?}"; shift 2 ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
[[ -x "$exe" ]] || { echo "--exe must be an executable" >&2; exit 2; }
exe="$(realpath "$exe")"
: "${DISPLAY:?needs an X11 display in DISPLAY}"
export GDK_BACKEND=x11
unset WAYLAND_DISPLAY

descendants() {
  local pids=("$1") i=0 child
  while [[ $i -lt ${#pids[@]} ]]; do
    for child in $(ps -o pid= --ppid "${pids[$i]}" 2>/dev/null); do pids+=("$child"); done
    i=$((i + 1))
  done
  echo "${pids[@]}"
}

# "processes pss_mb uss_mb rss_mb" for the tree under $1.
sample() {
  local pid file n=0 pss=0 uss=0 rss=0 values
  for pid in $(descendants "$1"); do
    file="/proc/$pid/smaps_rollup"
    values="$( (cat "$file" 2>/dev/null || sudo -n cat "$file" 2>/dev/null) | awk '
      /^Pss:/ {pss += $2} /^Rss:/ {rss += $2} /^Private_(Clean|Dirty):/ {uss += $2}
      END {if (rss > 0) print pss, uss, rss}')"
    [[ -n "$values" ]] || continue
    read -r p u r <<< "$values"
    pss=$((pss + p)); uss=$((uss + u)); rss=$((rss + r)); n=$((n + 1))
  done
  awk -v n="$n" -v p="$pss" -v u="$uss" -v r="$rss" 'BEGIN {printf "%d %.1f %.1f %.1f\n", n, p/1024, u/1024, r/1024}'
}

visible_windows() {
  xdotool search --onlyvisible --pid "$1" --name '.+' 2>/dev/null | sort || true
}

# From the monotonic boot clock (10 ms steps): a VM's wall clock can jump
# while it's synced with the host.
now_ms() { awk '{printf "%d\n", $1 * 1000}' /proc/uptime; }

# Runs `exe <argument>`, waits for a new mapped window of the running copy;
# prints "milliseconds window" (or "-1 0").
open_window() {
  local root="$1" argument="$2" before start new
  before="$(visible_windows "$root")"
  start=$(now_ms)
  "$exe" "$argument" >/dev/null 2>&1 </dev/null &
  while [[ $(( $(now_ms) - start )) -lt 15000 ]]; do
    new="$(comm -13 <(echo "$before") <(visible_windows "$root") | head -1)"
    if [[ -n "$new" ]]; then
      echo "$(( $(now_ms) - start )) $new"
      return
    fi
    sleep 0.02
  done
  echo "-1 0"
}

# WM_DELETE_WINDOW, as the window manager's close button sends it: Settings
# and the Library close, the panel hides. Works without a window manager.
close_window() {
  python3 - "$1" <<'EOF'
import ctypes, sys
x = ctypes.cdll.LoadLibrary("libX11.so.6")
x.XOpenDisplay.restype = ctypes.c_void_p
x.XInternAtom.restype = ctypes.c_ulong
x.XInternAtom.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]
class ClientMessage(ctypes.Structure):
    _fields_ = [("type", ctypes.c_int), ("serial", ctypes.c_ulong), ("send_event", ctypes.c_int),
                ("display", ctypes.c_void_p), ("window", ctypes.c_ulong), ("message_type", ctypes.c_ulong),
                ("format", ctypes.c_int), ("data", ctypes.c_long * 5)]
class Event(ctypes.Union):
    _fields_ = [("client", ClientMessage), ("pad", ctypes.c_long * 24)]
display = x.XOpenDisplay(None)
window = int(sys.argv[1])
event = Event()
event.client.type = 33  # ClientMessage
event.client.window = window
event.client.message_type = x.XInternAtom(display, b"WM_PROTOCOLS", 0)
event.client.format = 32
event.client.data[0] = x.XInternAtom(display, b"WM_DELETE_WINDOW", 0)
event.client.data[1] = 0  # CurrentTime
x.XSendEvent.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_long, ctypes.POINTER(Event)]
x.XSendEvent(display, window, 0, 0, ctypes.byref(event))
x.XFlush(display)
x.XCloseDisplay(display)
EOF
}

rows=()
record() {
  local run="$1" state="$2" latency="$3" n pss uss rss
  read -r n pss uss rss <<< "$(sample "$root")"
  rows+=("$label,$run,$state,$n,$pss,$uss,$rss,$latency")
  printf '%s run %s %-13s procs=%s pss=%s MB uss=%s MB rss=%s MB %s\n' "$label" "$run" "$state" "$n" "$pss" "$uss" "$rss" "${latency:+latency=$latency ms}"
}

stop_tree() {
  local pids
  pids="$(descendants "$1")"
  kill $pids 2>/dev/null || true
  sleep 2
  kill -9 $pids 2>/dev/null || true
}

pkill -f -x "$exe.*" 2>/dev/null || true
for run in $(seq 1 "$runs"); do
  "$exe" --autostart >/dev/null 2>&1 </dev/null &
  root=$!
  sleep "$start_settle"
  record "$run" idle ""

  read -r latency window <<< "$(open_window "$root" --panel)"
  sleep "$open_for"
  [[ "$window" != 0 ]] && close_window "$window"
  sleep "$settle"
  record "$run" panel "$latency"
  if [[ "$late_settle" -gt "$settle" ]]; then
    sleep $((late_settle - settle))
    record "$run" panel-late ""
    read -r latency window <<< "$(open_window "$root" --panel)"
    sleep "$open_for"
    [[ "$window" != 0 ]] && close_window "$window"
    record "$run" panel-reopen "$latency"
  fi

  read -r settings_latency window <<< "$(open_window "$root" aktar://settings)"
  sleep "$open_for"
  [[ "$window" != 0 ]] && close_window "$window"
  sleep 1
  read -r library_latency window <<< "$(open_window "$root" aktar://library)"
  sleep "$open_for"
  [[ "$window" != 0 ]] && close_window "$window"
  sleep "$settle"
  record "$run" windows "$settings_latency/$library_latency"
  if [[ "$late_settle" -gt "$settle" ]]; then
    sleep $((late_settle - settle))
    record "$run" windows-late ""
  fi
  stop_tree "$root"
  wait "$root" 2>/dev/null || true
  sleep 3
done

echo
echo "median of $runs runs, $label"
printf '%s\n' "${rows[@]}" | awk -F, '
  { key[$3] = 1; n[$3] = n[$3] " " $4; p[$3] = p[$3] " " $5; u[$3] = u[$3] " " $6; r[$3] = r[$3] " " $7; order[++count] = $3 }
  function median(list,   values, k, i, j, t) {
    k = split(list, values, " ")
    for (i = 1; i <= k; i++) for (j = i + 1; j <= k; j++) if (values[j] + 0 < values[i] + 0) { t = values[i]; values[i] = values[j]; values[j] = t }
    return values[int((k + 1) / 2)]
  }
  END {
    for (i = 1; i <= count; i++) if (!(order[i] in seen)) {
      seen[order[i]] = 1; s = order[i]
      printf "  %-13s procs=%s pss=%s MB uss=%s MB rss=%s MB\n", s, median(n[s]), median(p[s]), median(u[s]), median(r[s])
    }
  }'
if [[ -n "$out" ]]; then
  [[ -f "$out" ]] || echo "label,run,state,processes,pss_mb,uss_mb,rss_mb,latency_ms" > "$out"
  printf '%s\n' "${rows[@]}" >> "$out"
fi
