#!/bin/bash
# One run of the thread-mask A/B, at the starting position, standing still, no input.
#   ab-run.sh none   the title's own thread masks left untouched (true baseline)
#   ab-run.sh wide   once in the world, every victory.exe thread's mask set to all CPUs (0-11)
#   ab-run.sh thin3  masks untouched; VICTORY_THIN_THREADS=3 (3 list-translation threads, not 8)
# Launches the game; the user loads the save. In world = 6 frame lines in a row with
# >= MIN_DRAWS (4000) draws/frame: the settled starting view has ~4,500 (>= 1000 fired mid-load). Then: arm applied, SETTLE s, HOLD s, game killed by its exact pid.
# The report's window (last 58 s, ending 2 s before the end) lies inside HOLD.
# No perf, nothing else touched (wineserver and the other wine processes are left alone).
set -u
ARM="${1:-}"; case "$ARM" in none|wide) ;; thin3) export VICTORY_THIN_THREADS=3 ;; *) echo "usage: $0 none|wide|thin3" >&2; exit 2 ;; esac
SETTLE="${SETTLE:-45}"; HOLD="${HOLD:-60}"
: "${PROJECT:?set PROJECT to the local project folder}" "${RUN_HOME:?set RUN_HOME to the run folder (logs/, handoff/)}" "${ARTIFACTS:?set ARTIFACTS to the folder with the built victory.exe}"
OUTDIR="$PROJECT/victory-run/profile/ab-masks"
TREE="$PROJECT/victory-run/korvax-tree"
mkdir -p "$OUTDIR"; cd "$RUN_HOME/handoff" || exit 1
gamepids() { for p in $(pgrep -f 'victory\.exe run'); do [ "$(cat /proc/$p/comm 2>/dev/null)" != start.exe ] && [ "$p" != $$ ] && echo "$p"; done; }
[ -n "$(gamepids)" ] && { echo "a victory.exe is already running; close it first" >&2; exit 1; }
TAG="$(date +%Y%m%d-%H%M%S)-$ARM"; O="$OUTDIR/$TAG"
MARK="$O.start"; touch "$MARK"
say() { echo "$(date +%T) $*" | tee -a "$O.run.txt"; }

./run-korvax.sh base > "$O.console" 2>&1 &
GAME=$!
say "arm $ARM; game launched (wrapper pid $GAME); load the save, then do not touch anything"
until LOG=$(find "$RUN_HOME/logs" -maxdepth 1 -name 'play-playtest-*.log' -newer "$MARK" | head -1); [ -n "$LOG" ]; do
  kill -0 "$GAME" 2>/dev/null || { say "game exited before writing a log"; exit 1; }; sleep 2
done
say "log $LOG"; echo "$LOG" > "$O.log-path"
while :; do
  n=$(perl -pe 's/\e\[[0-9;]*m//g' "$LOG" | grep -a " fps, .* ms/frame" | tail -6 \
      | grep -oP '\d+(?= draws/frame)' | awk -v m="${MIN_DRAWS:-4000}" '$1>=m' | wc -l)
  [ "$n" -ge 6 ] && break
  kill -0 "$GAME" 2>/dev/null || { say "game exited before reaching the world"; exit 1; }; sleep 5
done
PIDS=$(gamepids); [ "$(echo "$PIDS" | grep -c .)" = 1 ] || { say "not exactly one victory.exe: $PIDS"; exit 1; }
PID=$PIDS
masks() { for t in /proc/$PID/task/*; do printf '%s\t%s\t%s\n' "${t##*/}" "$(cat "$t/comm")" "$(awk '/^Cpus_allowed_list/{print $2}' "$t/status")"; done; }
masks > "$O.masks-before"
say "game env: $(tr '\0' '\n' < /proc/$PID/environ | grep -E '^VICTORY_THIN' | tr '\n' ' ')(none means default 8)"
if [ "$ARM" = wide ]; then taskset -a -pc 0-11 "$PID" > "$O.taskset" 2>&1 || { say "taskset failed"; exit 1; }; fi
say "in world (pid $PID); arm $ARM applied; settling ${SETTLE}s, then holding ${HOLD}s"
sleep "$SETTLE"; say "window starts"
{ uptime; ps -eo pid,pcpu,comm --sort=-pcpu | head -15; } > "$O.system-at-window"
vmstat 5 $((HOLD / 5)) > "$O.vmstat" & sleep "$HOLD"
masks > "$O.masks-after"
say "killing pid $PID"; kill "$PID"; wait "$GAME" 2>/dev/null
REPORT="${LOG%.log}.report.txt"
for _ in $(seq 30); do [ -s "$REPORT" ] && break; sleep 2; done
cp "$REPORT" "$O.report.txt" 2>/dev/null || say "no report"
rm -f "$MARK"

python3 - "$ARM" "$LOG" "$O" "$TREE" >> "$O.run.txt" <<'PY'
import os, csv, hashlib, re, subprocess, sys, collections
arm, log, o, tree = sys.argv[1:]
base = log[:-4]
rep = open(base + ".report.txt").read()
m = re.search(r"ms per frame \(last .*?\): frame ([\d.]+)", rep)
ms = float(m.group(1))
ft = [(int(r["at_us"]), int(r["frame_us"])) for r in csv.DictReader(open(base + ".frametime.csv"))]
end = ft[-1][0]
w = sorted(f for t, f in ft if end - 60e6 <= t <= end - 2e6)
n = len(w); q = lambda p: w[min(n - 1, int(n * p))] / 1e3
fl = [r for r in csv.DictReader(open(base + ".framelog.csv")) if end / 1e6 - 60 <= float(r["at_s"]) <= end / 1e6 - 2]
draws = sum(float(r["draws"]) * int(r["frames"]) for r in fl) / max(1, sum(int(r["frames"]) for r in fl))
def dist(f):
    c = collections.Counter(l.split("\t")[2].strip() for l in open(f)); return dict(c)
sha = hashlib.sha256(open(os.environ["ARTIFACTS"] + "/victory-diag-korvax2/victory.exe", "rb").read()).hexdigest()[:16]
commit = subprocess.run(["git", "-C", tree, "rev-parse", "--short", "HEAD"], capture_output=True, text=True).stdout.strip()
row = dict(arm=arm, stamp=base.split("play-")[-1], ms=ms, fps=round(1000 / ms, 2), draws=round(draws),
           p50=q(.5), p95=q(.95), p99=q(.99), max=w[-1] / 1e3, over150=sum(f > 150e3 for f in w),
           masks_before=dist(o + ".masks-before"), masks_after=dist(o + ".masks-after"), exe_sha=sha, commit=commit)
vm = [l.split() for l in open(o + ".vmstat") if l.split() and l.split()[0].isdigit()][1:]
row["swap_kbps"] = round(sum(int(v[6]) + int(v[7]) for v in vm) / max(1, len(vm)))
row["io_wait"] = round(sum(int(v[15]) for v in vm) / max(1, len(vm)), 1)
row["valid"] = bool(4050 <= draws <= 4950 and row["io_wait"] < 5)
print(row)
open(o.rsplit("/", 1)[0] + "/ab-summary.txt", "a").write(repr(row) + "\n")
PY
tail -1 "$O.run.txt"
