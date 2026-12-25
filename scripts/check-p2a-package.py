"""Offline integrity check for the isolated P2-A exports. No API calls."""
import argparse
import hashlib
import io
import json
import re
import zipfile
from pathlib import Path, PurePosixPath

EXPORTS = {
    "shanhe-p2a-wire-v1": ("P2A_TASKS_CONTRACT_v1.md", 22),
    "shanhe-p2a-wire-v1.1": ("P2A_TASKS_CONTRACT_v1.1.md", 27),
}
STEP = re.compile(r"([0-9]{2})_[A-Za-z0-9_.-]+\.json")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "Duplicate JSON key")
        result[key] = value
    return result


def reject_constant(_):
    raise ValueError("Invalid JSON number")


def check_export(raw):
    files, seen = {}, set()
    with zipfile.ZipFile(io.BytesIO(raw)) as z:
        entries = [entry for entry in z.infolist() if not entry.is_dir()]
        require(len(entries) in (24, 29), "Unexpected file count")
        require(sum(entry.file_size for entry in entries) <= 8 * 1024**2, "Export too large")
        for entry in entries:
            path = PurePosixPath(entry.filename)
            require(not path.is_absolute() and ".." not in path.parts
                    and not any(c in entry.filename for c in "\\:"), "Unexpected path")
            name = path.name
            require(name not in files, "Duplicate filename")
            data = z.read(entry)
            files[name] = data
            if name in {v[0] for v in EXPORTS.values()}:
                require(entry.filename == "docs/" + name, "Wrong contract path")
                require(data.decode("utf-8-sig").strip(), "Empty contract")
                continue
            require(entry.filename == name, "Unexpected JSON path")
            value = json.loads(data.decode("utf-8-sig"), object_pairs_hook=unique,
                               parse_constant=reject_constant)
            require(isinstance(value, dict), "Expected a JSON object")
            if name == "manifest.json":
                manifest = value
                continue
            match = STEP.fullmatch(name)
            require(match, "Unexpected filename")
            seen.add(int(match[1]))
    require("manifest.json" in files and manifest.get("format") in EXPORTS, "Unknown manifest")
    contract, count = EXPORTS[manifest["format"]]
    require(contract in files and manifest.get("contract_doc") == "docs/" + contract,
            "Missing or mismatched contract")
    require(len(files) == count + 2 and seen == set(range(1, count + 1)),
            "Unexpected response sequence")
    steps = manifest.get("steps")
    require(isinstance(steps, list) and len(steps) == count, "Invalid step count")
    for n, step in enumerate(steps, 1):
        require(step["step"] == n and step["file"] in files
                and step["file"].startswith(f"{n:02}_"), "Mismatched step")
    return files


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("zip", type=Path)
    parser.add_argument("--stage", action="store_true", help="Write a new local test folder in out/")
    args = parser.parse_args()
    require(args.zip.stat().st_size <= 8 * 1024**2, "Archive too large")
    raw = args.zip.read_bytes()
    digest = hashlib.sha256(raw).hexdigest()
    files = check_export(raw)
    print(f"{len(raw)} bytes, {len(files)} files, SHA-256 {digest}")
    print(f"{len(files)-2} responses")
    print("Package structure only. No responses replayed.")
    if args.stage:
        root = Path(__file__).resolve().parents[1] / "out" / "p2a" / digest
        root.mkdir(parents=True, exist_ok=False)
        for name, data in files.items():
            with (root / name).open("xb") as f:
                f.write(data)
        print(root)


if __name__ == "__main__":
    main()
