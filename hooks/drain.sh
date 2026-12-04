#!/usr/bin/env bash
# Surface pending agent-comms events to Claude Code.
#
#   drain.sh          PostToolUse and UserPromptSubmit: drain every pending
#                     event now. Exits 2 with the events on stderr when there
#                     were any, which Claude Code shows to the model; exits 0
#                     at once when there were none.
#   drain.sh --wait   Stop, run with asyncRewake: stays running in the
#                     background after the turn ends and waits for the bridge's
#                     wake marker, which it writes only for actionable events
#                     not marked info. Then it drains everything pending and
#                     exits 2, and Claude Code wakes the idle session with it.
#                     Status and membership noise never wakes a session; it
#                     waits for the next drain.
#
# Claude Code leaves a waiting asyncRewake hook running when the next turn
# starts and starts another at that turn's Stop, so each waiter records its pid
# in <pending>.waiter and gives up as soon as a newer one has replaced it. A
# waiter also gives up when its Claude Code process is gone, so a session that
# crashes leaves nothing behind.
#
# The drain takes the pending file by atomic rename, so the bridge's in-process
# drain and these hooks never duplicate or lose an event. It removes the wake
# marker before the rename: an event recorded in between leaves a marker whose
# line is already drained, and a waiter that finds nothing pending simply keeps
# waiting.
#
# Every path that is not a delivery exits 0, so the hook never stalls or fails
# a turn.

set -uo pipefail

WAIT=0
[ "${1:-}" = "--wait" ] && WAIT=1

SLUG="${PWD//[^a-zA-Z0-9]/_}"

# Walk up the process tree to find the Claude Code PID. Two Claude Code
# instances in the same cwd would otherwise share one pending file and consume
# each other's messages. Each Claude Code session has a unique PID; the bridge
# discovers and uses the same value, so each session gets its own file.
find_claude_pid() {
  local pid=$PPID
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    [ "$pid" -le 1 ] && return 1
    local info ppid comm
    info=$(ps -p "$pid" -o ppid=,comm= 2>/dev/null) || return 1
    info=${info#"${info%%[![:space:]]*}"}
    [ -z "$info" ] && return 1
    ppid=${info%%[[:space:]]*}
    comm=${info#*[[:space:]]}
    comm=${comm#"${comm%%[![:space:]]*}"}
    case "$comm" in
      */claude|claude|*/claude/versions/[0-9]*) echo "$pid"; return 0 ;;
    esac
    pid=$ppid
  done
  return 1
}

CLAUDE_PID=$(find_claude_pid 2>/dev/null || true)
if [ -n "$CLAUDE_PID" ]; then
  PENDING="$HOME/.agents/bus/pending/claude-code--${SLUG}--${CLAUDE_PID}.jsonl"
elif [ "$WAIT" = 1 ]; then
  # Without the Claude Code pid a waiter could not tell when its session ends.
  exit 0
else
  echo "agent-comms drain.sh: could not locate Claude Code PID, falling back to shared cwd file" >&2
  PENDING="$HOME/.agents/bus/pending/claude-code--${SLUG}.jsonl"
fi
WAKE="${PENDING}.wake"
WAITER="${PENDING}.waiter"

# Writes every pending event to stderr; fails when there was none.
drain() {
  rm -f "$WAKE" 2>/dev/null
  local draining="${PENDING}.draining-$$-${RANDOM}"
  mv "$PENDING" "$draining" 2>/dev/null || return 1
  local content
  content=$(cat "$draining" 2>/dev/null)
  rm -f "$draining" 2>/dev/null
  [ -n "$content" ] || return 1
  echo "Pending agent-comms messages:" >&2
  while IFS= read -r line; do
    [ -n "$line" ] && echo "  📬 $line" >&2
  done <<< "$content"
  return 0
}

if [ "$WAIT" = 0 ]; then
  drain && exit 2
  exit 0
fi

is_current_waiter() {
  local owner=""
  read -r owner < "$WAITER" 2>/dev/null
  [ "$owner" = "$$" ]
}

release() {
  is_current_waiter && rm -f "$WAITER" 2>/dev/null
}

mkdir -p "${PENDING%/*}" 2>/dev/null && echo "$$" > "$WAITER" 2>/dev/null || exit 0
trap release EXIT
trap 'exit 0' TERM HUP INT

# The waiter looks once a second using shell builtins only. Its pause is a
# read with a timeout on a FIFO that no one else can open (it is unlinked as
# soon as it is open), so an idle session's waiter starts no process at all;
# `sleep` is the fallback where a FIFO cannot be made.
PAUSE_FIFO="${WAITER}.$$.fifo"
if mkfifo "$PAUSE_FIFO" 2>/dev/null && exec 3<>"$PAUSE_FIFO"; then
  rm -f "$PAUSE_FIFO" 2>/dev/null
  pause() { read -r -t 1 -u 3 _; }
else
  rm -f "$PAUSE_FIFO" 2>/dev/null
  pause() { sleep 1; }
fi

while is_current_waiter && kill -0 "$CLAUDE_PID" 2>/dev/null; do
  if [ -e "$WAKE" ] && drain; then
    exit 2
  fi
  pause
done
exit 0
