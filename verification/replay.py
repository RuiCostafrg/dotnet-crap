"""Replay Lean's exact examples through the built CLI, including its exit policy."""

import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile


def scan(binary, root, cc, hits, total, threshold):
    # One evidence point per statement. Only the first cc - 1 statements branch.
    lines = ["class C {", "int F(int x) {"]
    lines += ["if (x == 0) x++;" if i < cc - 1 else "x++;" for i in range(total - 1)]
    lines += ["return x;", "}", "}"]
    source = "\n".join(lines).encode()
    (root / "a.cs").write_bytes(source)
    evidence = {
        "sha256": hashlib.sha256(source).hexdigest(),
        "lines": {str(i + 3): int(i < hits) for i in range(total)},
    }
    coverage = root / "coverage.json"
    coverage.write_text(json.dumps({"version": 1, "files": {"a.cs": evidence}}))
    result = subprocess.run(
        [binary, "--root", root, "--coverage", coverage, "--format", "json",
         "--threshold", str(threshold), "--fail-on-score"],
        stdout=subprocess.PIPE, check=False,
    )
    report = json.loads(result.stdout)
    item, = report["functions"]
    return (item["complexity"], item["coverage"], item["crap"],
            report["failed"], result.returncode)


def replay(binary, root, rows):
    seen = set()
    for row in rows:
        cc, hits, n, t, fails = row.split()
        cc, hits, n, t = map(int, (cc, hits, n, t))
        failed = {"true": True, "false": False}[fails]
        expected = (cc, hits / 8, n / 512, failed, int(failed))
        actual = scan(binary, root, cc, hits, 8, t / 512)
        if actual != expected:
            raise SystemExit(f"{row.strip()}: expected {expected}, got {actual}")
        seen.add((cc, hits, t - n))
    if seen != {(c, h, d) for c in range(1, 9) for h in range(9) for d in (-1, 0, 1)}:
        raise SystemExit("incomplete Lean grid")

    # Off the exact grid, a displayed 6.60 can exceed 6.6 in binary64.
    actual = scan(binary, root, 5, 3, 5, 6.6)
    if actual != (5, 0.6, 6.6000000000000005, True, 1):
        raise SystemExit(f"raw score regression: {actual}")
    print(f"{len(seen)} exact cases and the binary64 rounding case passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        replay(sys.argv[1], Path(work), sys.stdin)
