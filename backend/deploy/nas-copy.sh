#!/usr/bin/env bash
# RESTIC_REPOSITORY points to the independent NAS repository. SOURCE_REPOSITORY is read-only.
set -euo pipefail
umask 077
: "${NAS_MOUNT:?}" "${NAS_OBJECT_DIR:?}" "${SOURCE_REPOSITORY:?}" "${SOURCE_PASSWORD_FILE:?}"
: "${RESTIC_REPOSITORY:?}" "${RESTIC_PASSWORD_FILE:?}" "${RCLONE_DATA_ROOT:?}"
mountpoint -q "$NAS_MOUNT"
root="$(realpath -e "$NAS_MOUNT")"
objects="$(realpath -e "$NAS_OBJECT_DIR")"
repository="$(realpath -e "$RESTIC_REPOSITORY")"
[[ "$root" != / && "$objects" == "$root"/* && "$repository" == "$root"/* &&
   "$objects/" != "$repository/"* && "$repository/" != "$objects/"* ]]
# The NAS job is the sole local writer. Do not run concurrent forget/prune jobs.
restic copy --no-lock --from-repo "$SOURCE_REPOSITORY" --from-password-file "$SOURCE_PASSWORD_FILE" \
    --tag nwuicu-recovery-v1
restic check --read-data
# Immutable digest keys. A deletion or a replacement upstream never removes a NAS version.
rclone copy --immutable --checksum "$RCLONE_DATA_ROOT/blobs/v1" "$objects"
python3 - "$objects" <<'PY'
import hashlib
import json
import subprocess
import sys
from pathlib import Path

objects = Path(sys.argv[1])
verified = {}
for item in objects.iterdir():
    if item.is_symlink() or not item.is_file():
        sys.exit('Unexpected NAS object path')
    with item.open('rb') as source:
        if hashlib.file_digest(source, 'sha256').hexdigest() != item.name:
            sys.exit('NAS object checksum mismatch')
        verified[item.name] = item.stat().st_size
snapshots = json.loads(subprocess.check_output([
    'restic', 'snapshots', '--json', '--tag', 'nwuicu-recovery-v1',
]))
if not snapshots:
    sys.exit('No recovery point copied')
for point in snapshots:
    def read(filename):
        return json.loads(subprocess.check_output(['restic', 'dump', point['id'], '/' + filename]))
    if read('recovery.json')['mode'] == 'r2':
        for digest, size in read('objects.json').items():
            if verified.get(digest) != size:
                sys.exit('NAS missing a retained object version')
print('NAS file history verified')
PY
