#!/bin/sh
# Entrypoint of the image. Started as root (docker-compose.yml does this, because a bind-mounted
# ./data may belong to root or to the host user): make the data folder writable for the
# unprivileged app user (uid 10001), then run the command as that user. Started as the app user
# (the image default, e.g. on Render): run the command directly.
set -e
if [ "$(id -u)" = "0" ]; then
  chown -R app:app "${DATA_DIR:-/app/data}" 2>/dev/null || true
  exec setpriv --reuid=app --regid=app --init-groups "$@"
fi
exec "$@"
