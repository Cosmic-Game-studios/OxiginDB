"""Rebuild the Windows distribution notices from the locked Cargo registry.

Run with Python 3.11+ from a checkout. If the registry cache is incomplete,
first run cargo fetch --locked --target x86_64-pc-windows-msvc in the project.
Use --check to verify the committed notice file without modifying it.
"""

import argparse
import json
from pathlib import Path
import re
import subprocess


ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "docs" / "THIRD_PARTY.txt"
TARGET = "x86_64-pc-windows-msvc"
NOTICE = re.compile(
    r"^(?:unlicen[cs]e|licen[cs]e|copying|copyright|notices?|patents|authors)(?:\b|_)", re.I
)

# Packages omitting license files are handled explicitly. Fail on any new
# omissions so they can be reviewed before a new release is packaged.
APACHE_FALLBACK = {
    "ecolor", "eframe", "egui", "egui-wgpu", "egui-winit", "egui_glow",
    "emath", "epaint", "epaint_default_fonts", "gl_generator", "khronos_api",
    "profiling",
}


def read(path: Path) -> str:
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"Expected a local notice file at {path}")
    text = path.read_text(encoding="utf-8-sig")
    return "\n".join(line.rstrip() for line in text.splitlines()).strip()


def standard(roots: dict, crate: str, filename: str) -> str:
    """Use a full copy already supplied by a locked dependency."""
    for (name, _), source in roots.items():
        if name == crate:
            return read(source / filename)
    raise ValueError(f"Missing standard license source {crate}/{filename}")


def notices(package: dict, roots: dict) -> list[str]:
    name = package["name"]
    version = package["version"]
    source = roots[name, version]
    paths = [
        path for path in source.iterdir()
        if path.is_file() and NOTICE.match(path.name)
    ]
    for folder in ("src", "third_party", "LICENSES"):
        for path in (source / folder).rglob("*"):
            if path.is_file() and (folder == "LICENSES" or NOTICE.match(path.name)):
                paths.append(path)
    if name == "epaint_default_fonts":
        paths.extend((source / "fonts").glob("*.txt"))

    texts = []
    for path in sorted(paths, key=lambda p: p.relative_to(source).as_posix()):
        text = read(path)
        # SQLx subcrates contain one-line references to the workspace licenses.
        if name.startswith("sqlx-") and text in {"../LICENSE-MIT", "../LICENSE-APACHE"}:
            text = read(roots["sqlx", version] / path.name)
        if not text or text.startswith("../"):
            raise ValueError(f"Unresolved notice in {name} {version}: {path.name}")
        texts.append(text)

    license_id = package["license"]
    if name in APACHE_FALLBACK:
        if "Apache-2.0" not in license_id:
            raise ValueError(f"Recheck license for {name} {version}")
        texts.append(standard(roots, "ahash", "LICENSE-APACHE"))
        if name in {"gl_generator", "khronos_api"}:
            lib = source / ("lib.rs" if name == "gl_generator" else "src/lib.rs")
            line = next(line for line in read(lib).splitlines() if line.startswith("// Copyright"))
            texts.append(line.removeprefix("// "))
    elif name == "clipboard-win" and license_id == "BSL-1.0":
        texts.append(standard(roots, "ryu", "LICENSE-BOOST"))
    elif name == "hexf-parse" and license_id == "CC0-1.0":
        texts.append(read(ROOT / "tools" / "licenses" / "CC0-1.0.txt"))
    if not license_id or not any(len(text) >= 300 for text in texts):
        raise ValueError(f"Review missing licenses for {name} {version}")
    return texts


def generate() -> bytes:
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--offline", "--locked", "--format-version", "1",
        "--filter-platform", TARGET, "--all-features",
    ], cwd=ROOT))
    project = metadata["resolve"]["root"]
    packages = {p["id"]: p for p in metadata["packages"]}
    version = packages[project]["version"]
    deps = sorted(
        (packages[node["id"]] for node in metadata["resolve"]["nodes"] if node["id"] != project),
        key=lambda p: (p["name"], p["version"]),
    )
    roots = {(p["name"], p["version"]): Path(p["manifest_path"]).parent for p in deps}
    if len(roots) != len(deps):
        raise ValueError("Check dependencies with duplicate names and versions across registries")

    numbers = {}
    entries = []
    for package in deps:
        name, release = package["name"], package["version"]
        if package["source"] != "registry+https://github.com/rust-lang/crates.io-index":
            raise ValueError(f"Check source URL for {name} {release}")
        texts = notices(package, roots)
        refs = [str(numbers.setdefault(text, len(numbers) + 1)) for text in dict.fromkeys(texts)]
        entries.append(f"{name} {release}   {package['license']}   {', '.join(refs)}")
        entries.append(f"https://crates.io/crates/{name}/{release}")

    header = f"""OxiginDB {version} | Third-party notices for Windows x64

This list covers {len(deps)} Rust packages resolved from Cargo.lock for
{TARGET} with all features, including build tools and
optional components. Individual executables may use only a subset.

Each package lists its declared license expression, the numbers of the
applicable notices below and its source on crates.io. Identical texts share
a number. SQLx subcrates refer to their matching workspace licenses.
Where a crate omits a license file, the corresponding standard text is
included for its declared license or a permitted alternative. The bundled
font notices appear under epaint_default_fonts.

The optional SQLite exporter uses a separately installed Python interpreter
and its standard library. No Python or SQLite runtime ships with this tool.

Regenerate with python tools/third_party.py from the project directory.
"""
    sections = [header.rstrip(), "\n".join(entries)]
    for text, number in numbers.items():
        sections.append(f"{'=' * 34}  {number}  {'=' * 34}\n\n{text}")
    return ("\n\n".join(sections) + "\n").encode("utf-8")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="fail if notices differ")
    args = parser.parse_args()
    content = generate()
    if args.check:
        if not OUTPUT.exists() or OUTPUT.read_bytes() != content:
            raise SystemExit("Third-party notices differ. Run python tools/third_party.py")
        print("Verified docs/THIRD_PARTY.txt")
    else:
        OUTPUT.write_bytes(content)
        print("Wrote docs/THIRD_PARTY.txt")


if __name__ == "__main__":
    main()
