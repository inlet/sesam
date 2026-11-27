#!/bin/sh
# Stand-in for the real `op` in tests. It never talks to 1Password.
# Every call is recorded as one line of arguments in $FAKE_OP_LOG.
if [ -n "${FAKE_OP_LOG:-}" ]; then
  printf '%s\n' "$*" >> "$FAKE_OP_LOG"
fi

# Echo mode: show what arrived, for the hand-over tests.
if [ "${FAKE_OP_ECHO:-}" = "1" ]; then
  printf 'args=%s\n' "$*"
  printf 'var=%s\n' "${HANDOVER_PROBE:-}"
  /bin/cat
  exit "${FAKE_OP_EXIT:-0}"
fi

exit 0
