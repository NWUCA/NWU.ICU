"""Rotate verified native recovery points under the caller's site lock."""

from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
import shutil
import stat

import backup


POINT = re.compile(r"[0-9]{8}T[0-9]{6}Z-[0-9a-f]{12}")


def point_time(path: Path) -> datetime:
    """Return the UTC creation second encoded by a native recovery point name."""
    if not POINT.fullmatch(path.name):
        raise ValueError("Invalid native recovery point name")
    return datetime.strptime(path.name[:16], "%Y%m%dT%H%M%SZ").replace(tzinfo=timezone.utc)


def _identity(fd, name):
    entry = os.stat(name, dir_fd=fd, follow_symlinks=False)
    if not stat.S_ISDIR(entry.st_mode):
        raise ValueError("Expected a physical recovery point directory")
    return entry.st_dev, entry.st_ino, entry.st_ctime_ns


def _metadata(path, meta):
    try:
        db = meta["postgres"]
        owner = (backup.common.identifier(db["business"]), backup.common.identifier(db["user"]))
        created = datetime.fromisoformat(meta["created"])
        if (meta["format"] == backup.FORMAT and created.tzinfo == timezone.utc
                and created.isoformat() == meta["created"]
                and created.replace(microsecond=0) == point_time(path)):
            return owner, created
    except (KeyError, ValueError, TypeError):
        pass
    raise ValueError(f"Invalid native recovery metadata for {path.name}")


def prune_local(parent: Path, fresh: Path, keep: int, verify, *, dry_run=False,
                before_remove=None) -> list[Path]:
    """Validate the entire plan before deleting anything, oldest first.

    Call after successful remote verification. The source directory also
    contains manual and pre-upgrade points. Only native point names qualify.
    """
    if type(keep) is not int or keep < 1:
        raise ValueError("Keep at least one local recovery point")
    parent = backup._private(parent)
    if fresh.parent != parent or not POINT.fullmatch(fresh.name):
        raise ValueError("Fresh recovery point must belong to the site directory")
    fd = os.open(parent, os.O_DIRECTORY | os.O_RDONLY | os.O_NOFOLLOW)
    try:
        # Parse the manifest time, including microseconds. Two captures may
        # share a second and the random suffix doesn't encode their order.
        points = {parent / name for name in os.listdir(fd) if POINT.fullmatch(name)}
        if fresh not in points:
            raise ValueError("Fresh recovery point is missing")
        identities = {}
        by_time = {}
        for point in [fresh, *sorted(points - {fresh})]:
            identities[point] = _identity(fd, point.name)
            if point.is_mount():
                raise ValueError("Refusing to remove a mounted recovery point")
            owner, created = _metadata(point, verify(point))
            if point == fresh:
                site, newest = owner, created
            elif owner != site:
                raise ValueError("Mixed database identities in recovery directory")
            if created > newest or created in by_time:
                raise ValueError("Recovery point times conflict with the fresh backup")
            by_time[created] = point
        expired = [by_time[t] for t in sorted(by_time)[:-keep]]
        if not dry_run and before_remove:
            before_remove()
        if not os.path.samestat(os.fstat(fd), parent.lstat()) or any(
                _identity(fd, path.name) != original for path, original in identities.items()):
            raise ValueError("Recovery directory changed during retention checks")
        if not dry_run:
            for point in expired:
                shutil.rmtree(point.name, dir_fd=fd)
        return expired
    finally:
        os.close(fd)


def _published_points(parent):
    """Manage only this site's published points. Leave other restic tags alone."""
    points = {}
    for row in json.loads(backup._restic("snapshots", "--json", "--tag", backup.FORMAT)):
        sid, tags = row["id"], row["tags"]
        if backup.FORMAT not in tags or len(tags) != 2 or not any(
                re.fullmatch(r"native-[0-9a-f]{24}", tag) for tag in tags):
            continue
        (source,) = row["paths"]
        path = Path(source)
        if (not re.fullmatch(r"[0-9a-f]{64}", sid) or sid in points or
                path.parent != parent or str(path) != source or not POINT.fullmatch(path.name)):
            raise ValueError("Unexpected snapshot in this site's restic repository")
        points[sid] = path
    return points


def remote_expired(points, fresh):
    # Each source path is unique. Group by capture date in the host timezone,
    # not restic's default host/path or the time of a later upload retry.
    ordered = sorted(points, key=lambda sid: (point_time(points[sid]), sid == fresh, sid),
                     reverse=True)
    if not ordered or ordered[0] != fresh:
        raise ValueError("Expected the latest published snapshot")
    days, weeks, months = set(), set(), set()
    expired = []
    for sid in ordered:
        day = point_time(points[sid]).astimezone().date()
        keep = False
        for seen, limit, key in ((days, 7, day), (weeks, 4, day.isocalendar()[:2]),
                                 (months, 12, (day.year, day.month))):
            if len(seen) < limit and key not in seen:
                seen.add(key)
                keep = True
        if not keep:
            expired.append(sid)
    return expired


def rotate(parent, snapshot, *, pushed=None, dry_run=True):
    """Preview or apply one policy. A manual retry must reverify the published point."""
    parent = backup._private(parent)
    points = _published_points(parent)
    expired = remote_expired(points, snapshot)
    fresh = points[snapshot]
    if pushed is not None:
        if pushed != fresh:
            raise ValueError("Published snapshot source differs from the new local point")
    else:
        if backup.verify(fresh) != json.loads(backup._restic("dump", snapshot, "/" + backup.MANIFEST)):
            raise ValueError("Remote and local recovery manifests differ")
        if not dry_run:
            backup._restic("check")

    def clean_repository():
        # Use immutable IDs from the validated plan. A new snapshot from
        # another client can never join this deletion set.
        if expired:
            backup._restic("forget", *expired)
        # Also retry orphan cleanup after an interrupted forget/prune pair.
        backup._restic("prune", "--max-repack-size", "64M")
        backup._restic("check")
        remaining = _published_points(parent)
        if not (points.keys() - set(expired)) <= remaining.keys() or remaining.keys() & set(expired):
            raise ValueError("Unexpected snapshots after restic cleanup")

    local = prune_local(parent, fresh, 2, backup.verify, dry_run=dry_run,
                        before_remove=clean_repository)
    print("Retention preview" if dry_run else "Retention complete",
          "local expired", len(local), "remote expired", len(expired),
          "remote retained", len(points) - len(expired), flush=True)
    if dry_run:
        for path in local:
            print("Would remove local", path.name)
        for sid in expired:
            print("Would forget", sid, points[sid].name)
