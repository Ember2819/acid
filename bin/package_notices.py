"""Collect the notices for the dependencies linked into one Acid package."""
import json
from pathlib import Path
import subprocess
import sys


def notices(triple, output, package="acid-backend"):
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--locked", "--format-version=1", "--filter-platform", triple,
    ]))
    tree = subprocess.check_output([
        "cargo", "tree", "--locked", "-p", package, "--target", triple,
        "--edges", "normal", "--prefix", "none", "--no-dedupe", "--format", "{p}",
    ], text=True)
    deps = {tuple(line.split()[:2]) for line in tree.splitlines()}
    version = next(pkg["version"] for pkg in metadata["packages"] if pkg["name"] == package)
    for name in ("acid", "acid-backend"):
        deps.discard((name, "v" + version))
    with output.open("w", encoding="utf8") as out:
        print(package, version, triple, file=out)
        print("Vendored Alacritty, VTE and GPUI Linux sources include Acid changes.", file=out)
        print("SQLite is bundled by libsqlite3-sys. See https://sqlite.org/copyright.html", file=out)
        print("See RUST-LICENSES.html for Rust runtime notices.", file=out)
        for pkg in sorted(metadata["packages"], key=lambda p: p["id"]):
            pair = pkg["name"], "v" + pkg["version"]
            if pair not in deps:
                continue
            root = Path(pkg["manifest_path"]).parent
            files = [p for p in root.iterdir() if p.is_file() and p.name.lower().startswith(
                ("license", "licence", "unlicense", "copyright", "notice", "copying")
            )]
            if not files and "Apache-2.0" in (pkg["license"] or ""):
                files = [Path("vendor/alacritty_terminal/LICENSE-APACHE")]
            if not files and pkg["repository"] == "https://github.com/madsmtm/objc2" and pkg["license"] == "MIT":
                files = [Path("assets/licenses/objc2-MIT"), Path("assets/licenses/objc2-NOTICE.md")]
            if not files:
                name = "zed-xim" if pair[0].startswith("zed-xim-") else pair[0]
                notice = Path(f"assets/licenses/{name}-MIT")
                if notice.is_file() and pkg["license"] == "MIT":
                    files = [notice]
            if not files:
                raise SystemExit(f"Missing license for {pair}")
            print("\n", "=" * 70, "\n", *pair, pkg["license"], file=out)
            for path in sorted(files):
                print("\n" + path.name + "\n" + path.read_text(), file=out)
            deps.remove(pair)
    if deps:
        raise SystemExit(f"Missing dependency metadata: {deps}")


if __name__ == "__main__":
    notices(sys.argv[1], Path(sys.argv[2]), "acid")
