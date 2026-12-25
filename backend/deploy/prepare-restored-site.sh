#!/usr/bin/env bash
# Only on a NEW isolated host. No application, cron or worker starts automatically.
set -euo pipefail
: "${RECOVERY_TARGET:?}" "${RECOVERY_SNAPSHOT:?}" "${ENV_FILE:?}"
source deploy/release-compose.sh registry
verify=(python3 deploy/recovery.py verify --snapshot "$RECOVERY_SNAPSHOT" --target "$RECOVERY_TARGET")
"${verify[@]}"
# Restore with the immutable database image from the verified snapshot. This
# also covers databases that still need extensions supplied by an older image.
if [[ -z ${POSTGRES_IMAGE:-} ]]; then
    POSTGRES_IMAGE=$(python3 -c '
import json, sys
with open(sys.argv[1]) as source:
    print(json.load(source)["images"]["db"]["ref"])
' "$RECOVERY_TARGET/snapshot/recovery.json")
    export POSTGRES_IMAGE
fi
exec 9>"$RECOVERY_TARGET/prepare.lock"
flock -n 9 || { echo 'Recovery preparation already running.' >&2; exit 1; }
export RECOVERY_TARGET
dc config --format json | python3 -B -c '
import json, os, pathlib, subprocess, sys
from deploy.recovery import prepare_guard
target = pathlib.Path(os.environ["RECOVERY_TARGET"])
volume = json.loads((target / "restored.json").read_text())["volume"]
point = json.loads((target / "snapshot/recovery.json").read_text())
config = json.load(sys.stdin)
db = config["services"]["db"]
def check(ok):
    if not ok:
        sys.exit("Restored volume, image, environment or mounts do not match.")
check(config["volumes"]["pgdata"]["name"] == volume == os.environ["POSTGRES_VOLUME_NAME"])
check(config["volumes"]["pgdata"]["external"])
check(config["name"] == os.environ["COMPOSE_PROJECT_NAME"])
check(db["environment"]["POSTGRES_DB"] == point["postgres"]["business"])
check(db["environment"]["POSTGRES_USER"] == point["postgres"]["user"])
check(not db.get("ports") and not db.get("command") and not db.get("entrypoint"))
check(any(m["source"]=="pgdata" and m["target"]=="/var/lib/postgresql/data" for m in db["volumes"]))
check(config["services"]["web"]["environment"].get("FILE_STORAGE_MODE","local") == point["mode"])
check(os.environ["BACKEND_COMMIT"] == point["commit"])
for name in ("db","web","gateway"):
    ref = config["services"][name]["image"]
    image_id = subprocess.check_output(["docker","image","inspect","-f","{{.Id}}",ref],text=True).strip()
    check(image_id == point["images"][name]["id"])
prepare_guard(target, config["name"], volume, point)
'
dc up -d --wait --no-deps --no-build --no-recreate --pull never db
DB_CONTAINER=$(dc ps -q db)
export DB_CONTAINER
"${verify[@]}" --db-container "$DB_CONTAINER"
# Create only the stopped web container, so the regular release verifier checks actual mounts.
dc create --no-build --no-recreate --pull never web
python3 deploy/verify-release-compose.py
app() { dc run --rm -T --no-deps web /nwuicu "$@"; }
app migrate --check
receipt=$(python3 -c '
import json, sys
with open(sys.argv[1]) as source:
    print(json.dumps(json.load(source)["files"]))
' "$RECOVERY_TARGET/snapshot/recovery.json" | app storage prepare --manifest-stdin)
printf '%s\n' "$receipt" | python3 -B -c '
import json, os, sys
from deploy.recovery import restored_storage_reports, sql
with open(sys.argv[1]) as source:
    point = json.load(source)
db = point["postgres"]
restored_storage_reports(sys.stdin.buffer.read(), point["mode"],
                         lambda q: sql(os.environ["DB_CONTAINER"], db["user"], q, db["business"]))
' "$RECOVERY_TARGET/snapshot/recovery.json"
printf '%s\n' "$receipt"
digest=$(app publish-site-bootstrap)
[[ "$digest" == "$SITE_BOOTSTRAP_SHA256" ]] || {
    echo 'Restored site configuration differs from the release digest.' >&2
    exit 1
}
echo 'Ready for isolated HTTP validation. No app, worker or scheduler has been started.'
