"""Compare trusted and proposed Cargo.lock data without invoking Cargo or Git.

This is a structural policy. Cargo's locked build must still verify downloaded
archives against their checksums. A patch number does not prove code safety.
"""

from collections import defaultdict
from pathlib import Path
import re
import sys
import tomllib


REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
LOCAL = "oxigindb"
LIMIT = 2 * 1024 * 1024
NUMBER = r"(0|[1-9][0-9]{0,19})"
BASE = rf"{NUMBER}\.{NUMBER}\.{NUMBER}"
LABELS = r"[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*"
STABLE = re.compile(rf"{BASE}(?:\+{LABELS})?")
PROJECT = re.compile(rf"{BASE}(?:-{LABELS})?(?:\+{LABELS})?")


class Rejected(ValueError):
    """Only fixed messages may be printed to workflow logs."""


def require(condition, reason):
    if not condition:
        raise Rejected(reason)


def load_lock(path):
    require(path.is_file() and not path.is_symlink(), "Expected a regular lockfile.")
    with path.open("rb") as stream:
        data = stream.read(LIMIT + 1)
    require(len(data) <= LIMIT, "Lockfile too large.")
    doc = tomllib.loads(data.decode("utf-8"))
    require(set(doc) == {"version", "package"} and type(doc["version"]) is int
            and doc["version"] == 4 and isinstance(doc["package"], list),
            "Expected Cargo.lock format 4.")
    packages = {}
    by_name = defaultdict(list)
    for pkg in doc["package"]:
        require(isinstance(pkg, dict), "Invalid package.")
        name, version = pkg.get("name"), pkg.get("version")
        require(isinstance(name, str) and re.fullmatch(r"[a-zA-Z0-9_-]{1,64}", name)
                and isinstance(version, str) and len(version) <= 160, "Invalid package ID.")
        fields = {"name", "version", "dependencies"}
        if name == LOCAL:
            require(not by_name[name] and PROJECT.fullmatch(version), "Invalid local package.")
        else:
            fields.update(("source", "checksum"))
            require(pkg.get("source") == REGISTRY, "Only the crates.io registry is allowed.")
            checksum = pkg.get("checksum")
            require(isinstance(checksum, str) and re.fullmatch(r"[0-9a-f]{64}", checksum),
                    "Missing or malformed checksum.")
            match = STABLE.fullmatch(version)
            require(match and all(int(n) < 2**64 for n in match.groups()),
                    "Expected a stable crate version.")
        key = (name, version)
        require(key not in packages and not (set(pkg) - fields)
                and isinstance(pkg.get("dependencies", []), list),
                "Duplicate or unsupported package record.")
        packages[key] = pkg
        by_name[name].append(key)
    require(LOCAL in by_name, "Missing local package.")

    # Cargo omits version qualifiers for unambiguous edges. Resolve references
    # in their own file before comparing, including multiple versions of a crate.
    edges = {}
    for key, pkg in packages.items():
        deps = set()
        for ref in pkg.get("dependencies", []):
            require(isinstance(ref, str) and len(ref) <= 320, "Invalid dependency reference.")
            parts = ref.removesuffix(f" ({REGISTRY})").split(" ")
            if len(parts) == 1 and len(by_name.get(parts[0], ())) == 1:
                target = by_name[parts[0]][0]
            else:
                require(len(parts) == 2, "Ambiguous dependency reference.")
                target = tuple(parts)
            require(target in packages and target not in deps and target[0] != LOCAL,
                    "Unknown or duplicate dependency.")
            deps.add(target)
        edges[key] = deps
    return packages, edges


def versions(keys):
    groups = defaultdict(list)
    for name, version in keys:
        require(name != LOCAL, "The local package must be unchanged.")
        major, minor, patch = map(int, STABLE.fullmatch(version).groups())
        # Cargo treats each 0.0.x as a separate compatibility range.
        require((major, minor) != (0, 0), "Changes to 0.0.x require manual review.")
        groups[name, major, minor].append((patch, version))
    return groups


def validate(before, after):
    old, old_edges = load_lock(Path(before))
    new, new_edges = load_lock(Path(after))
    mapping = {}
    for key in old.keys() & new.keys():
        require(old[key].get("checksum") == new[key].get("checksum"),
                "Checksum changed at an unchanged version.")
        mapping[key] = key

    # Match identical versions first. Pair only the unmatched patches within
    # each compatibility range, never across different major or minor versions.
    removed = versions(old.keys() - new.keys())
    added = versions(new.keys() - old.keys())
    require(removed and removed.keys() == added.keys(), "Expected patch updates only.")
    changes = 0
    for group, previous in removed.items():
        current = added[group]
        require(len(previous) == len(current), "Package added or removed.")
        for (a, v), (b, w) in zip(sorted(previous), sorted(current)):
            require(b > a, "Downgrade or non-patch change.")
            mapping[group[0], v] = (group[0], w)
            changes += 1
    for key, deps in old_edges.items():
        require({mapping[d] for d in deps} == new_edges[mapping[key]],
                "Dependency graph changed.")
    return changes


def main(args):
    if len(args) != 2:
        print("Usage: dependabot_patch.py BEFORE.lock AFTER.lock", file=sys.stderr)
        return 2
    try:
        count = validate(*args)
    except Rejected as exc:
        print(f"Manual review required. {exc}", file=sys.stderr)
        return 1
    except (OSError, ValueError, RecursionError, OverflowError):
        # Do not echo paths, TOML excerpts or other data from the PR.
        print("Manual review required. Cannot read lockfiles.", file=sys.stderr)
        return 1
    print(f"Patch-only lockfile changes verified for {count} package(s).")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
