#!/usr/bin/env python3
"""Print a standalone Caddyfile for a new native site without legacy hosts."""

import argparse
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import backup
from recovery import require

TEMPLATE = HERE.parent / "single/Caddyfile"


def render(site, *, internal_tls=False, admin_port=18443):
    require(re.fullmatch("[a-z][a-z0-9]{0,15}", site), "invalid site")
    cfg = backup._environment(Path("/etc/nwuicu") / (site + ".env"))
    host = cfg["SITE_HOST"]
    upstream = cfg["LISTEN_ADDR"]
    label = r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?"
    require(len(host) <= 253 and re.fullmatch(rf"(?:{label}\.)+[a-z]{{2,63}}", host)
            and cfg["SITE_ORIGIN"] == "https://" + host, "use a bare DNS name and matching HTTPS origin")
    require(internal_tls or not host.endswith((".test", ".invalid", ".localhost")),
            "use --internal-tls for isolated test domains")
    require(re.fullmatch(r"127\.0\.0\.1:[1-9][0-9]{3,4}", upstream), "invalid loopback upstream")
    require(re.fullmatch(r"[1-9][0-9]{4}", cfg["DB_PORT"]), "invalid database port")
    ports = {int(upstream.split(":")[1]), int(cfg["DB_PORT"]), admin_port, 2019}
    require(len(ports) == 4 and min(ports) >= 1024 and max(ports) <= 65535,
            "invalid or conflicting service ports")

    # Share routing, security headers, size limits and maintenance rules with the
    # single-host deployment. Supply only public values, never Caddy's environment.
    template, legacy, _ = TEMPLATE.read_text().partition("\n{$LEGACY_HOST} {")
    require(legacy and template.count("# SINGLE_TLS") == 1, "unexpected Caddyfile layout")
    root = "/srv/nwuicu-" + site
    values = {
        "{$SITE_HOST}": host,
        "{$MAINTENANCE_ROOT:/srv/nwuicu}": root,
        "{$SITE_ROOT:/srv/nwuicu/current/dist}": root + "/current/dist",
        "{$WEB_UPSTREAM:127.0.0.1:18000}": upstream,
        "{$ADMIN_PORT:18443}": str(admin_port),
    }
    for placeholder, value in values.items():
        require(placeholder in template, "missing Caddyfile placeholder")
        template = template.replace(placeholder, value)
    require("{$" not in template, "unknown Caddyfile placeholder")
    body = template[template.index("(nwuicu_tls) {"):]
    if internal_tls:
        return "{\n\tskip_install_trust\n}\n\n" + body.replace("# SINGLE_TLS", "tls internal")
    return body.replace("\t# SINGLE_TLS\n", "")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--site", required=True)
    parser.add_argument("--internal-tls", action="store_true", help="isolated test with Caddy's local CA")
    parser.add_argument("--admin-port", type=int, default=18443, help="loopback TLS port")
    args = parser.parse_args()
    try:
        print(render(**vars(args)), end="")
    except (ValueError, KeyError, OSError) as exc:
        raise SystemExit(f"Caddyfile generation stopped: {exc}") from None


if __name__ == "__main__":
    main()
