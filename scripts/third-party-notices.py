"""Collect the license documents for the locked Cargo graph of one release target."""

import gzip
import json
from pathlib import Path
import re
import subprocess
import sys


REPOSITORY = Path(__file__).resolve().parent.parent
DOCUMENT = re.compile(
    r"^(?:licen[cs]es?|notices?|copying|copyrights?|attributions?|patents|ofl|"
    r"third[-_ ]party[-_ ](?:notices?|licen[cs]es?))(?:$|[-._ ])", re.I
)
SOURCE_SUFFIXES = {".rs", ".c", ".h", ".cpp", ".m", ".swift", ".py", ".js"}


def bundled_documents(package):
    root = Path(package["manifest_path"]).parent
    documents = {}
    for path in sorted(root.rglob("*")):
        relative = path.relative_to(root)
        in_licenses = any(part.lower() in {"licenses", "licences"} for part in relative.parts[:-1])
        if (in_licenses or DOCUMENT.match(path.name)) and path.suffix.lower() not in SOURCE_SUFFIXES:
            if path.is_file():
                documents[relative.as_posix()] = path
    if package["license_file"]:
        path = root / package["license_file"]
        documents[path.name] = path
    return documents


def write_notices(target, output):
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--locked", "--filter-platform", target, "--format-version", "1"
    ], cwd=REPOSITORY))
    resolved = {node["id"] for node in metadata["resolve"]["nodes"]}
    resolved.discard(metadata["resolve"]["root"])
    packages = sorted((p for p in metadata["packages"] if p["id"] in resolved),
                      key=lambda p: (p["name"], p["version"]))

    index = []
    documents = {}
    for package in packages:
        name, version = package["name"], package["version"]
        texts = bundled_documents(package)
        texts.update(upstream_documents(package, texts))
        if not texts:
            raise SystemExit(f"No license text for {name} {version}")
        index.append(f'{name} {version} — {package["license"] or "see license file"}')
        index.append(f"  https://crates.io/crates/{name}/{version}")
        for label, path in sorted(texts.items()):
            body = path.read_text(encoding="utf-8")
            if not body.strip():
                raise SystemExit(f"Empty license document for {name} {version}: {label}")
            reference = documents.setdefault(body, len(documents) + 1)
            index.append(f"  [{reference}] {label}")
        index.append("")

    with output.open("w", encoding="utf-8") as out:
        out.write("Sweeper third-party notices\n\n")
        out.write("Rust Standard Library — https://www.rust-lang.org/policies/licenses\n")
        sysroot = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip())
        rust_notice = sysroot / "share/doc/rust/COPYRIGHT-library.html"
        if rust_notice.is_file():
            filename = "RustLibraryCopyright.html.gz"
            (output.parent / filename).write_bytes(gzip.compress(rust_notice.read_bytes(), mtime=0))
            out.write(f"  Full toolchain copyright notices: {filename}\n")
        out.write("\n")
        out.write("Components and source distributions\n\n")
        out.write("\n".join(index))
        out.write("\nLicense and attribution texts\n")
        for body, reference in documents.items():
            out.write(f"\n[{reference}]\n\n")
            out.write(body)
            if not body.endswith("\n"):
                out.write("\n")


def upstream_documents(package, bundled):
    # Some crates are published from a workspace that keeps its licenses at the repository root.
    supplements = []
    repo = package["repository"]
    name = package["name"]
    if repo == "https://github.com/AccessKit/accesskit":
        supplements = ["accesskit/LICENSE-APACHE", f"accesskit/NOTICE-{name}.txt"]
        if name != "accesskit_winit":
            supplements.extend(["accesskit/LICENSE-MIT", "accesskit/LICENSE.chromium"])
        if name == "accesskit_macos":
            supplements.extend(["objc2/LICENSE.md", "objc2/LICENSE-MIT.txt"])
    elif repo == "https://github.com/madsmtm/objc2" and not bundled:
        supplements = ["objc2/LICENSE.md", "objc2/LICENSE-MIT.txt"]
    elif repo == "http://github.com/SSheldon/rust-dispatch" and not bundled:
        supplements = ["dispatch/NOTICE.txt"]
    return {f"upstream/{f}": REPOSITORY / "assets/licenses" / f for f in supplements}


if __name__ == "__main__":
    write_notices(sys.argv[1], Path(sys.argv[2]))
