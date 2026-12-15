"""Collect license evidence from locked TTS wheels without installing or importing them."""

import argparse
import hashlib
import json
import re
import tempfile
import tomllib
import zipfile
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from email.parser import BytesHeaderParser
from email.policy import default
from pathlib import Path
from urllib.request import HTTPRedirectHandler, ProxyHandler, build_opener

NATIVE = Path(__file__).resolve().parents[1]
LOCKS = NATIVE / "crates/app/tts"
MODELS = ("espeak", "kokoro", "omnivoice", "supertonic", "vieneu")
MAX_TEXT = 8 << 20


@dataclass
class Wheel:
    name: str
    version: str
    url: str
    size: int
    digest: str
    models: set[str] = field(default_factory=set, compare=False)

    def __post_init__(self):
        if not re.fullmatch(
            r"https://files\.pythonhosted\.org/packages/(?:[0-9a-f]+/){3}[\w.+-]+\.whl",
            self.url,
            re.ASCII,
        ):
            raise ValueError("Expected a direct PyPI wheel URL")
        if not (
            0 < self.size <= 512 << 20 and re.fullmatch("[a-f0-9]{64}", self.digest)
        ):
            raise ValueError("Invalid wheel size or SHA-256")


def catalog():
    wheels = {}
    locks = {}
    for model in MODELS:
        path = LOCKS / f"pylock.{model}.toml"
        data = path.read_bytes()
        locks[path.name] = hashlib.sha256(data).hexdigest()
        for package in tomllib.loads(data.decode())["packages"]:
            if not package.get("wheels") or "sdist" in package:
                raise ValueError(f"Expected wheels only in {path.name}")
            for item in package["wheels"]:
                candidate = Wheel(
                    package["name"],
                    package["version"],
                    item["url"],
                    item["size"],
                    item["hashes"]["sha256"],
                )
                wheel = wheels.setdefault(candidate.digest, candidate)
                if candidate != wheel:
                    raise ValueError("Conflicting metadata for the same digest")
                wheel.models.add(model)
    return locks, sorted(wheels.values(), key=lambda w: (w.name, w.version, w.url))


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def verify(path, wheel):
    with path.open("rb") as f:
        if (
            path.stat().st_size != wheel.size
            or hashlib.file_digest(f, "sha256").hexdigest() != wheel.digest
        ):
            raise ValueError(f"Wheel integrity failure for {wheel.name}")


def acquire(cache, wheel, download):
    path = cache / (wheel.digest + ".whl")
    if path.exists() or not download:
        verify(path, wheel)
        return path
    opener = build_opener(ProxyHandler({}), NoRedirect())
    with tempfile.TemporaryDirectory(dir=cache) as tmp:
        staged = Path(tmp) / "download"
        with opener.open(wheel.url, timeout=60) as response, staged.open("xb") as out:
            while chunk := response.read(256 * 1024):
                if out.tell() + len(chunk) > wheel.size:
                    raise ValueError("Oversized wheel")
                out.write(chunk)
        verify(staged, wheel)
        staged.replace(path)
    return path


def normalize(name):
    return re.sub("[-_.]+", "-", name).lower()


def inspect(path, wheel, output):
    with zipfile.ZipFile(path) as archive:
        names = archive.namelist()
        (metadata,) = [
            name for name in names if re.fullmatch("[^/]+[.]dist-info/METADATA", name)
        ]
        if (
            len(names) != len(set(names))
            or archive.getinfo(metadata).file_size > MAX_TEXT
        ):
            raise ValueError("Ambiguous entries or oversized metadata")
        headers = BytesHeaderParser(policy=default).parsebytes(archive.read(metadata))
        if (
            len(headers.get_all("Name", [])) != 1
            or len(headers.get_all("Version", [])) != 1
            or normalize(headers["Name"]) != normalize(wheel.name)
            or headers["Version"] != wheel.version
        ):
            raise ValueError(f"Wheel identity mismatch for {wheel.name}")
        base = metadata.rsplit("/", 1)[0] + "/"
        declared = headers.get_all("License-File", [])
        files = [
            name
            for name in names
            if not name.endswith("/")
            and (
                name.startswith(base + "licenses/")
                or re.search(
                    r"(^|/)(licen[cs]es?|copying|notice|copyright|authors|third[_-]?party)([._-]|$)",
                    name,
                    re.I,
                )
                or (name.startswith(base) and name[len(base) :] in declared)
            )
        ]
        if (
            len(files) > 2048
            or sum(archive.getinfo(name).file_size for name in files) > 64 << 20
        ):
            raise ValueError("Excessive notice content")
        notices = []
        for name in sorted(files):
            content = archive.read(name)
            digest = hashlib.sha256(content).hexdigest()
            # Never turn a wheel member name into an output path.
            (output / (digest + ".txt")).write_bytes(content)
            notices.append({"member": name, "sha256": digest})
        return {
            "name": wheel.name,
            "version": wheel.version,
            "models": sorted(wheel.models),
            "url": wheel.url,
            "sha256": wheel.digest,
            "size": wheel.size,
            "expression": headers.get("License-Expression"),
            "license": headers.get("License"),
            "classifiers": [
                c
                for c in headers.get_all("Classifier", [])
                if c.startswith("License ::")
            ],
            "missingDeclaredFiles": [
                n
                for n in declared
                if base + n not in files and base + "licenses/" + n not in files
            ],
            "notices": notices,
        }


def binary_members(path):
    """Hash potential Windows payloads as data, without loading or extracting them."""
    with zipfile.ZipFile(path) as archive:
        members = [
            m for m in archive.infolist()
            if m.filename.lower().endswith((".dll", ".pyd", ".exe", ".lib", ".a"))
        ]
        if (len(members) > 4096 or sum(m.file_size for m in members) > 2 << 30
                or len({m.filename.casefold() for m in members}) != len(members)):
            raise ValueError("Excessive or ambiguous binary payload")
        rows = []
        for member in sorted(members, key=lambda m: m.filename):
            with archive.open(member) as stream:
                digest = hashlib.file_digest(stream, "sha256").hexdigest()
            rows.append({"member": member.filename, "size": member.file_size, "sha256": digest})
        return rows


def audit(root, download, binaries=False):
    locks, wheels = catalog()
    cache = root / "cache"
    cache.mkdir(parents=True, exist_ok=True)
    destination = (
        root / hashlib.sha256(json.dumps(locks, sort_keys=True).encode()).hexdigest()
    )
    if binaries:
        destination = root / (destination.name + "-binaries-v1")
    with tempfile.TemporaryDirectory(dir=root) as tmp:
        stage = Path(tmp) / "report"
        notices = stage / "notices"
        notices.mkdir(parents=True)
        rows = []
        with ThreadPoolExecutor(max_workers=4) as pool:
            paths = pool.map(lambda w: acquire(cache, w, download), wheels)
            for i, (wheel, path) in enumerate(zip(wheels, paths, strict=True), start=1):
                row = inspect(path, wheel, notices)
                if binaries:
                    row["binaryMembers"] = binary_members(path)
                rows.append(row)
                print(f"{i}/{len(wheels)} {wheel.name} {wheel.version}", flush=True)
        report = {"publicReleaseAllowed": False, "locks": locks, "wheels": rows}
        result = (
            json.dumps(report, sort_keys=True, ensure_ascii=False, indent=2).encode()
            + b"\n"
        )
        (stage / "inventory.json").write_bytes(result)
        if destination.exists():
            for p in stage.rglob("*"):
                if (
                    p.is_file()
                    and p.read_bytes()
                    != (destination / p.relative_to(stage)).read_bytes()
                ):
                    raise ValueError(
                        "Evidence changed. Choose a fresh output directory."
                    )
        else:
            stage.rename(destination)
    print(
        f"{len(rows)} wheels. Missing notices: {sum(not r['notices'] for r in rows)}. Report: {destination.name}"
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--download", action="store_true", help="Fetch missing pinned wheels from PyPI"
    )
    parser.add_argument("--output", type=Path, default=NATIVE / "target/tts-audit")
    parser.add_argument("--binaries", action="store_true", help="Include Windows library and executable hashes in a separate report")
    args = parser.parse_args()
    audit(args.output, args.download, args.binaries)
