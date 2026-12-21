"""Insert the streaming importer's scalar hit update into a Verus harness."""

from pathlib import Path
import re

source = Path("src/cobertura.rs").read_text()
# Accept only this entry API and a simple binary u64 method call. A change to
# the key, insertion, or closure shape needs a fresh review of the extraction.
pattern = r"""
    lines\s*\.entry\(number\)\s*
    \.and_modify\(\|current\|\s*
    (\*current\s*=\s*\(\*current\)\.\w+\(hits\))\)\s*
    \.or_insert\(hits\);
"""
updates = re.findall(pattern, source, re.VERBOSE)
if len(updates) != 1:
    raise SystemExit("expected one Cobertura line update; review extraction")
template = Path("verification/Hits.rs.in").read_text()
if template.count("@UPDATE@") != 1:
    raise SystemExit("missing or duplicate hit update placeholder")
print(template.replace("@UPDATE@", updates[0]))
