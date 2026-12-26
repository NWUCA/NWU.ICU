"""The audit must fail closed when an optional dependency becomes enabled."""

import importlib.util
import unittest
from pathlib import Path

script = Path(__file__).resolve().parents[2] / "scripts" / "audit.py"
spec = importlib.util.spec_from_file_location("rust_audit", script)
audit = importlib.util.module_from_spec(spec)
spec.loader.exec_module(audit)


class AuditTests(unittest.TestCase):
    def setUp(self):
        self.tree = "nwuicu v0.1.0 (/src)\ndriver v2.0.0 (*)\n"
        self.report = {
            "database": {"advisory-count": 1},
            "vulnerabilities": {
                "count": 1,
                "list": [{"package": {"name": "driver", "version": "1.2.3"}}],
            },
            "warnings": {},
        }

    def test_gate_tracks_exact_versions_including_build_dependencies(self):
        self.assertTrue(audit.check(self.report, 1, audit.enabled_packages(self.tree)))
        active = audit.enabled_packages(self.tree + "driver v1.2.3 (proc-macro)\n")
        self.assertFalse(audit.check(self.report, 1, active))

    def test_missing_graph_invalid_output_or_failed_audit_never_pass(self):
        for tree in ("", "nwuicu v0.1.0", self.tree + "unknown format"):
            with self.assertRaises(ValueError):
                audit.enabled_packages(tree)
        enabled = audit.enabled_packages(self.tree)
        for code in (0, 2):
            with self.assertRaises(ValueError):
                audit.check(self.report, code, enabled)
        self.report["vulnerabilities"] = {"list": [], "count": 0}
        with self.assertRaises(ValueError):
            audit.check(self.report, 1, enabled)
        self.assertTrue(audit.check(self.report, 0, enabled))
