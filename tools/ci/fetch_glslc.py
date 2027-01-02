#!/usr/bin/env python3
"""Put the `glslc` and SPIR-V tools that tools/gpu_shaders.py compiles with into a folder (Linux x64).

    python3 tools/ci/fetch_glslc.py DIR && PATH="DIR/bin:$PATH" python3 tools/gpu_shaders.py --rebuild

Another version writes other bytes, and Ubuntu's is too old for the shaders. These are conda-forge's builds, pinned
by SHA-256; they find their libraries beside them. Needs the `zstd` command."""
import hashlib
import io
import subprocess
import sys
import tarfile
import urllib.request
import zipfile
from pathlib import Path

CHANNEL = "https://conda.anaconda.org/conda-forge/linux-64/"
PACKAGES = {
    "shaderc-2026.5-h4e7696a_0": "a32639a386bbaefc21326ab18e880ae714e606f6849c88a3b8d064c17e9829db",
    "glslang-16.7.0-h980caa0_1": "9e090c17b9747eebdbac5083dd52caaacc793e493fec36b70001655865f79c85",
    "spirv-tools-2026.5-h7148c6a_0": "2df656506e65e7c522a1eb9c8cc90649abf667b1bc363de49c6145947cd676d4",
}


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    out = Path(sys.argv[1])
    for name, expected in PACKAGES.items():
        with urllib.request.urlopen(f"{CHANNEL}{name}.conda", timeout=60) as reply:
            package = reply.read()
        found = hashlib.sha256(package).hexdigest()
        if found != expected:
            sys.exit(f"{name}: sha256 {found}, expected {expected}")
        packed = zipfile.ZipFile(io.BytesIO(package)).read(f"pkg-{name}.tar.zst")
        files = subprocess.run(["zstd", "-dc"], input=packed, stdout=subprocess.PIPE, check=True).stdout
        with tarfile.open(fileobj=io.BytesIO(files)) as archive:
            archive.extractall(out, filter="data")


if __name__ == "__main__":
    main()
