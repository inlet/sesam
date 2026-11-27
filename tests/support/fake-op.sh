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

# As if the owner dismissed the 1Password dialog.
if [ -n "${FAKE_OP_DIR:-}" ] && [ -e "$FAKE_OP_DIR/unauthorized" ]; then
  echo "[ERROR] authorization denied" >&2
  exit 1
fi

case "$1 $2" in
  "--version ")
    echo "2.41.1-standin"
    ;;
  "vault list")
    echo '[]'
    ;;
  "item get")
    # op item get <item> --vault <vault> --format json --reveal
    file="$FAKE_OP_DIR/items/$3.json"
    if [ -f "$file" ]; then
      /bin/cat "$file"
    else
      echo "[ERROR] \"$3\" isn't an item in the \"$5\" vault" >&2
      exit 1
    fi
    ;;
  "read --no-newline")
    # op read --no-newline <reference>: fixtures are named after the
    # reference with every character outside A-Za-z0-9._- replaced by _.
    name=$(printf '%s' "$3" | /usr/bin/sed 's/[^A-Za-z0-9._-]/_/g')
    file="$FAKE_OP_DIR/reads/$name"
    if [ -f "$file" ]; then
      /bin/cat "$file"
    else
      echo "[ERROR] could not read secret '$3'" >&2
      exit 1
    fi
    ;;
esac
exit 0
