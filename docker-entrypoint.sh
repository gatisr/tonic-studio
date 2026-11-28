#!/bin/sh
# Never run the app as root. Started as root (the default): hand the volume folders to
# PUID:PGID, then drop to that user. Started as a user already (compose `user:`): just run.
set -e
if [ "$(id -u)" = 0 ]; then
  PUID="${PUID:-1000}"
  PGID="${PGID:-1000}"
  for v in "$PUID" "$PGID"; do
    case "$v" in '' | *[!0-9]*) v=0 ;; esac # non-numeric fails like 0 (also catches 00)
    [ "$v" -gt 0 ] || { echo "PUID and PGID must be non-zero numbers (got $PUID:$PGID)" >&2; exit 1; }
  done
  for d in "$MODELS_DIR" "$DATA_DIR" "$OUTPUT_DIR"; do
    mkdir -p "$d"
    # Only what isn't theirs yet (e.g. after a PUID change), so restarts stay fast; -h: never follow symlinks.
    # Not fatal: a read-only mount (e.g. `/models:ro`) or a share that refuses chown is fine.
    find "$d" \( ! -user "$PUID" -o ! -group "$PGID" \) -exec chown -h "$PUID:$PGID" {} + \
      || echo "warning: could not hand all of $d to $PUID:$PGID" >&2
  done
  exec setpriv --reuid="$PUID" --regid="$PGID" --clear-groups -- "$@"
fi
exec "$@"
