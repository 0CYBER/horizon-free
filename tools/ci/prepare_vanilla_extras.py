"""Download the launcher assets needed by the parity resource supplements.

The asset index and each object are checked by SHA-1 before they enter the
runner's private cache.  The script deliberately builds only the launcher
asset store.  ``horizon-prepare`` remains the owner of copying those assets
into a prepared resource tree.
"""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import tempfile
import threading
import urllib.parse
import urllib.request


RESOURCES_URL = "https://resources.download.minecraft.net"
HASH = re.compile(r"^[0-9a-fA-F]{40}$")
# The asset index selects ~5100 mostly small objects; a fresh connection per
# object (TCP+TLS handshake each) dominates the download, so each worker keeps
# one connection per host and reuses it. 32 workers measured ~9s for the full
# set on a testbox against the real CDN, against ~132s for 8 fresh-connection
# workers (2026-12-15).
DOWNLOAD_WORKERS = 32
_connections = threading.local()


@contextmanager
def _body(url: str):
    """Yield the response body stream for one download.

    Direct downloads reuse a per-thread persistent connection (stored on
    success, dropped on any failure; a connection the server closed while
    idle is retried once). Anything else keeps the previous behaviour:
    proxied environments (urllib honours the *_proxy variables, http.client
    does not) and non-200 answers go through urllib.request.urlopen, which
    also follows redirects. The caller must read the stream to EOF for the
    connection to be reusable.
    """
    if urllib.request.getproxies():
        with urllib.request.urlopen(url, timeout=120) as response:
            yield response
        return
    parsed = urllib.parse.urlparse(url)
    key = (parsed.scheme, parsed.hostname, parsed.port)
    pooled = getattr(_connections, "pooled", None)
    if pooled is None:
        pooled = _connections.pooled = {}
    connection = pooled.get(key)
    reused = connection is not None
    response = None
    for attempt in range(2):
        try:
            if connection is None:
                if parsed.scheme == "https":
                    connection = http.client.HTTPSConnection(parsed.hostname, parsed.port or 443, timeout=120)
                else:
                    connection = http.client.HTTPConnection(parsed.hostname, parsed.port or 80, timeout=120)
            path = parsed.path or "/"
            if parsed.query:
                path = f"{path}?{parsed.query}"
            connection.request("GET", path, headers={"User-Agent": "horizon-prepare"})
            candidate = connection.getresponse()
            if candidate.status == 200:
                response = candidate
                break
            candidate.close()
            connection.close()
            connection = None
            break
        except (http.client.HTTPException, OSError):
            if connection is not None:
                connection.close()
            connection = None
            if not reused or attempt == 1:
                break
    if response is None:
        with urllib.request.urlopen(url, timeout=120) as fallback:
            yield fallback
        return
    try:
        yield response
    except BaseException:
        connection.close()
        pooled.pop(key, None)
        raise
    pooled[key] = connection


def sha1(path: Path) -> str:
    digest = hashlib.sha1()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def download(url: str, destination: Path, expected: str) -> None:
    """Fetch one verified file, replacing an existing file only atomically."""
    if destination.is_file() and sha1(destination) == expected:
        return
    destination.parent.mkdir(parents=True, exist_ok=True)
    fd, temporary = tempfile.mkstemp(prefix=".download-", dir=destination.parent)
    os.close(fd)
    temporary_path = Path(temporary)
    try:
        digest = hashlib.sha1()
        with _body(url) as response, temporary_path.open("wb") as stream:
            for chunk in iter(lambda: response.read(1 << 20), b""):
                digest.update(chunk)
                stream.write(chunk)
        if digest.hexdigest() != expected:
            raise RuntimeError(f"checksum mismatch for downloaded asset: {expected}")
        os.replace(temporary_path, destination)
    finally:
        temporary_path.unlink(missing_ok=True)


def read_json(path: Path) -> dict:
    try:
        value = json.loads(path.read_text())
    except (OSError, ValueError) as error:
        raise RuntimeError(f"cannot read version metadata: {error}") from error
    if not isinstance(value, dict):
        raise RuntimeError("version metadata is not an object")
    return value


def wanted(name: str) -> bool:
    return name == "pack.mcmeta" or name == "minecraft/sounds.json" \
        or name.startswith("minecraft/sounds/") or name.startswith("minecraft/lang/")


def prepare(version_json: Path, assets: Path) -> int:
    manifest = read_json(version_json)
    index_info = manifest.get("assetIndex")
    if not isinstance(index_info, dict):
        raise RuntimeError("version metadata has no asset index")
    asset_id = index_info.get("id")
    index_hash = index_info.get("sha1")
    index_url = index_info.get("url")
    if not isinstance(asset_id, str) or asset_id in (".", "..") or "/" in asset_id or "\\" in asset_id or not asset_id:
        raise RuntimeError("asset index has an unsafe id")
    if not isinstance(index_hash, str) or not HASH.fullmatch(index_hash):
        raise RuntimeError("asset index has an invalid checksum")
    if not isinstance(index_url, str) or not index_url:
        raise RuntimeError("asset index has no download URL")

    index = assets / "indexes" / f"{asset_id}.json"
    download(index_url, index, index_hash.lower())
    index_data = read_json(index)
    objects = index_data.get("objects")
    if not isinstance(objects, dict):
        raise RuntimeError("asset index has no objects")

    selected = []
    for name, entry in objects.items():
        if not isinstance(name, str) or not wanted(name) or not isinstance(entry, dict):
            continue
        checksum = entry.get("hash")
        if not isinstance(name, str) or not isinstance(checksum, str) or not HASH.fullmatch(checksum):
            raise RuntimeError("asset index contains an invalid selected object")
        selected.append((name, checksum.lower()))
    if not selected:
        raise RuntimeError("asset index has no sound or language assets")

    checksums = sorted({checksum for _, checksum in selected})

    def fetch(checksum: str) -> None:
        destination = assets / "objects" / checksum[:2] / checksum
        download(f"{RESOURCES_URL}/{checksum[:2]}/{checksum}", destination, checksum)

    with ThreadPoolExecutor(max_workers=DOWNLOAD_WORKERS) as pool:
        list(pool.map(fetch, checksums))
    return len(selected)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version-json", type=Path, required=True)
    parser.add_argument("--assets-dir", type=Path, required=True)
    args = parser.parse_args()
    count = prepare(args.version_json, args.assets_dir)
    print(f"verified {count} vanilla parity assets")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
