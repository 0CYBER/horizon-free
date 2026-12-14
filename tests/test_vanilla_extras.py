import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock

from tools.ci import prepare_vanilla_extras


def digest(data: bytes) -> str:
    return hashlib.sha1(data).hexdigest()


class VanillaExtrasTest(unittest.TestCase):
    def test_selected_objects_are_verified_and_cached(self):
        sound = b"sound"
        language = b"language"
        pack = b"pack"
        ignored = b"ignored"
        objects = {
            "minecraft/sounds.json": {"hash": digest(sound)},
            "minecraft/sounds/ui/click.ogg": {"hash": digest(sound)},
            "minecraft/lang/fr_fr.json": {"hash": digest(language)},
            "pack.mcmeta": {"hash": digest(pack)},
            "minecraft/textures/gui/title/background/panorama_0.png": {"hash": digest(ignored)},
        }
        index = json.dumps({"objects": objects}).encode()
        manifest = {
            "id": "26.3",
            "assetIndex": {
                "id": "34",
                "sha1": digest(index),
                "url": "https://example.invalid/index.json",
            },
        }
        responses = {
            "https://example.invalid/index.json": index,
            prepare_vanilla_extras.RESOURCES_URL + f"/{digest(sound)[:2]}/{digest(sound)}": sound,
            prepare_vanilla_extras.RESOURCES_URL + f"/{digest(language)[:2]}/{digest(language)}": language,
            prepare_vanilla_extras.RESOURCES_URL + f"/{digest(pack)[:2]}/{digest(pack)}": pack,
        }

        class Response:
            def __init__(self, value):
                self.value = value

            def __enter__(self):
                return self

            def __exit__(self, *_):
                return False

            def read(self, size):
                value, self.value = self.value, b""
                return value

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            version = root / "manifest.json"
            assets = root / "assets"
            version.write_text(json.dumps(manifest))

            def open_url(url, timeout):
                return Response(responses[url])

            with mock.patch.object(prepare_vanilla_extras.urllib.request, "urlopen", open_url):
                self.assertEqual(prepare_vanilla_extras.prepare(version, assets), 4)
                self.assertEqual(prepare_vanilla_extras.prepare(version, assets), 4)

            self.assertEqual((assets / "indexes/34.json").read_bytes(), index)
            self.assertEqual((assets / "objects" / digest(language)[:2] / digest(language)).read_bytes(), language)
            self.assertFalse(any(assets.glob("objects/*/" + digest(ignored))))

    def test_bad_object_checksum_fails_before_writing_it(self):
        index = json.dumps({
            "objects": {"minecraft/sounds.json": {"hash": "0" * 40}},
        }).encode()
        manifest = {"assetIndex": {"id": "34", "sha1": digest(index), "url": "https://example.invalid/index"}}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            version = root / "manifest.json"
            assets = root / "assets"
            version.write_text(json.dumps(manifest))

            class Response:
                def __init__(self):
                    self.remaining = index

                def __enter__(self):
                    return self

                def __exit__(self, *_):
                    return False

                def read(self, size):
                    value, self.remaining = self.remaining, b""
                    return value

            with mock.patch.object(prepare_vanilla_extras.urllib.request, "urlopen", return_value=Response()):
                with self.assertRaises(RuntimeError):
                    prepare_vanilla_extras.prepare(version, assets)

            self.assertFalse((assets / "objects" / ("0" * 2) / ("0" * 40)).exists())


if __name__ == "__main__":
    unittest.main()
