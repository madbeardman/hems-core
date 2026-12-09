#!/usr/bin/env bash
# Update the existing home-core installation. Configuration and SQLite stay on Pi.
set -euo pipefail
cd "$(dirname "$0")"
PI_HOST=${PI_HOST:-home-core}
revision=$(git rev-parse HEAD)
release="$(git rev-parse --short=7 HEAD)-$(date -u +%Y%m%dT%H%M%SZ)-$$"
if [[ -n $(git status --porcelain --untracked-files=normal) ]]; then
  echo 'Deploying current local files, including any uncommitted source changes.'
fi

echo '==> Checking Pi access and existing installation...'
ssh -o BatchMode=yes "$PI_HOST" 'set -eu
command -v cc >/dev/null
. "$HOME/.cargo/env"
command -v cargo >/dev/null
sudo -n test -s /etc/hems-core/hems-core.env
sudo -n test -s /var/lib/hems-core/history.sqlite3
sudo -n test -L /opt/hems-core/current
systemctl is-active --quiet hems-core
# Keep enough capacity for a full SQLite backup and normal service operation.
database_size=$(sudo -n stat -c %s /var/lib/hems-core/history.sqlite3)
free_kib=$(df -Pk /var/backups/hems-core | tail -1 | tr -s " " | cut -d " " -f 4)
required_kib=$(( (database_size + 1023) / 1024 + 1048576 ))
if [ "$free_kib" -lt "$required_kib" ]; then
  echo "Insufficient Pi storage for a full database backup plus 1 GiB free headroom." >&2
  echo "Available: $free_kib KiB; required: $required_kib KiB. Deployment cancelled." >&2
  exit 1
fi
'

echo '==> Building frontend locally...'
npm --prefix frontend run build

echo '==> Syncing source and compiled frontend assets...'
ssh "$PI_HOST" "mkdir -p hems-core/releases/$release/frontend"
rsync -az Cargo.toml Cargo.lock src "$PI_HOST:hems-core/releases/$release/"
rsync -az frontend/dist "$PI_HOST:hems-core/releases/$release/frontend/"

echo '==> Building on Pi (one job, low priority)...'
ssh "$PI_HOST" bash -s -- "$release" "$revision" <<'REMOTE'
set -euo pipefail
release=$1
revision=$2
base="$HOME/hems-core"
. "$HOME/.cargo/env"
# Refuse concurrent deployments rather than racing the active release.
exec 9>"$base/deploy.lock"
flock -n 9 || { echo 'Another deployment is running'; exit 1; }
# Reuse the first deployment's compiled dependencies, then keep one shared cache.
if [[ ! -e "$base/target" && -d "$base/releases/57a95df/target" ]]; then
  mv "$base/releases/57a95df/target" "$base/target"
fi
cd "$base/releases/$release"
CARGO_TARGET_DIR="$base/target" CARGO_BUILD_JOBS=1 nice -n 15 cargo build --release --locked
sudo -n install -d -m 755 "/opt/hems-core/releases/$release"
sudo -n install -m 755 "$base/target/release/hems-core" "/opt/hems-core/releases/$release/hems-core"
printf '%s\n' "$revision (local working files)" | sudo -n tee "/opt/hems-core/releases/$release/REVISION" >/dev/null
previous=$(readlink /opt/hems-core/current)
printf '%s\n' "$previous" > "$base/previous-release"
activate() {
  sudo -n ln -sfn "$1" /opt/hems-core/current.new
  sudo -n mv -Tf /opt/hems-core/current.new /opt/hems-core/current
  sudo -n systemctl restart hems-core
}
schema_version() {
  sudo -n python3 - "$1" <<'PYSCHEMA'
import sqlite3,sys
with sqlite3.connect('file:'+sys.argv[1]+'?mode=ro',uri=True,timeout=5) as db:
    print(db.execute('PRAGMA user_version').fetchone()[0])
PYSCHEMA
}
database=/var/lib/hems-core/history.sqlite3
backup="/var/backups/hems-core/$release.sqlite3"
rollback() {
  local current_schema
  if current_schema=$(schema_version "$database") && [[ "$current_schema" == "$previous_schema" ]]; then
    echo '==> Verification failed; database schema unchanged; restoring previous binary...'
    activate "$previous"
  else
    echo '==> Verification failed; database schema changed or could not be verified.'
    echo '    Leaving the new binary and live database in place to preserve history.'
    echo "    Pre-activation backup: $backup (schema $previous_schema)."
    echo '    Diagnose the new release before any manual database restore.'
  fi
  sudo -n journalctl -u hems-core -n 25 --no-pager
}
echo '==> Backing up live SQLite history before activation...'
sudo -n install -d -m 700 /var/backups/hems-core
# Recheck after compilation, immediately before committing backup disk space.
database_size=$(sudo -n stat -c %s "$database")
free_kib=$(df -Pk /var/backups/hems-core | tail -1 | tr -s " " | cut -d " " -f 4)
required_kib=$(( (database_size + 1023) / 1024 + 1048576 ))
if [ "$free_kib" -lt "$required_kib" ]; then
  echo "Insufficient free space for SQLite backup; leaving running HEMS unchanged." >&2
  echo "Available: $free_kib KiB; required: $required_kib KiB." >&2
  exit 1
fi
sudo -n python3 - "$database" "$backup" <<'PYBACKUP'
import os,sqlite3,sys
from contextlib import closing
os.umask(0o077)
destination=sys.argv[2]
temporary=destination+'.partial'
try:
    with closing(sqlite3.connect('file:'+sys.argv[1]+'?mode=ro',uri=True)) as source:
        with closing(sqlite3.connect(temporary)) as backup:
            source.backup(backup)
            assert backup.execute('PRAGMA integrity_check').fetchone()==('ok',)
            backup.execute('PRAGMA journal_mode=DELETE')
    os.replace(temporary,destination)
finally:
    for suffix in ('','-wal','-shm','-journal'):
        try:
            os.unlink(temporary+suffix)
        except FileNotFoundError:
            pass
PYBACKUP
previous_schema=$(schema_version "$backup")
# Rotate only completed deployment backups, after the new backup passes
# integrity and schema checks. Keep this deployment's rollback snapshot.
echo '==> Keeping the three newest SQLite deployment backups...'
sudo -n python3 - "$backup" <<'PYRETENTION'
from pathlib import Path
import re,sys

newest=Path(sys.argv[1])
directory=newest.parent
pattern=re.compile(r"[0-9a-f]+-\d{8}T\d{6}Z-\d+\.sqlite3")
backups=sorted(
    (p for p in directory.iterdir()
     if p != newest and not p.is_symlink() and p.is_file()
     and pattern.fullmatch(p.name)),
    key=lambda p: (p.stat().st_mtime_ns,p.name),
    reverse=True,
)
for old in backups[2:]:
    old.unlink()
    for suffix in ("-wal","-shm","-journal"):
        sidecar=Path(str(old)+suffix)
        if sidecar.is_file() and not sidecar.is_symlink():
            sidecar.unlink()
    print("Removed older deployment backup:",old.name)
print("Retained",min(len(backups)+1,3),"deployment backups.")
PYRETENTION
echo '==> Restarting HEMS...' 
# The running binary is untouched until its replacement has built successfully.
if ! activate "/opt/hems-core/releases/$release"; then rollback; exit 1; fi
healthy=false
for attempt in $(seq 1 30); do
  if curl -fsS --max-time 5 http://127.0.0.1:3001/api/health >/dev/null; then healthy=true; break; fi
  sleep 2
done
if [[ $healthy != true ]]; then rollback; exit 1; fi
# Probe bounded read paths rather than whole-history statistics or modelling
# scans, whose runtime depends on the size and speed of the Pi's storage.
for path in / /api/health /api/version /api/energy /api/forecasts '/api/history/samples?metric=household&limit=1' /api/planner /api/demand-today '/api/demand-accuracy?days=7' /api/accounting /api/heating; do
  echo "==> Checking $path"
  if ! curl -fsS --max-time 90 -o /dev/null "http://127.0.0.1:3001$path"; then rollback; exit 1; fi
done
if ! systemctl is-enabled --quiet hems-core; then rollback; exit 1; fi
curl -fsS http://127.0.0.1:3001/api/version
printf '\n==> Deployed %s. Previous binary: %s\n' "$release" "$previous"
REMOTE

echo '==> Done. Dashboard: https://hems.monstershome.net/'
echo '    Pi configuration, history, Pi-hole and Caddy were left in place.'
