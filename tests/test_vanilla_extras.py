from contextlib import contextmanager
import hashlib
import http.client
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

            @contextmanager
            def open_body(url):
                yield Response(responses[url])

            with mock.patch.object(prepare_vanilla_extras, "_body", open_body):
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

            @contextmanager
            def open_body(url):
                yield Response()

            with mock.patch.object(prepare_vanilla_extras, "_body", open_body):
                with self.assertRaises(RuntimeError):
                    prepare_vanilla_extras.prepare(version, assets)

            self.assertFalse((assets / "objects" / ("0" * 2) / ("0" * 40)).exists())

    def test_a_wanted_entry_that_is_not_an_object_fails(self):
        good = {"hash": digest(b"sound")}
        for bad in ("not an object", 42, None, [], {}):
            index = json.dumps({"objects": {
                "minecraft/sounds.json": good,
                "minecraft/lang/fr_fr.json": bad,
            }}).encode()
            manifest = {"assetIndex": {"id": "34", "sha1": digest(index), "url": "https://example.invalid/index"}}
            with self.subTest(entry=bad), tempfile.TemporaryDirectory() as directory:
                version = Path(directory) / "manifest.json"
                version.write_text(json.dumps(manifest))

                def download(url, destination, checksum):
                    destination.parent.mkdir(parents=True, exist_ok=True)
                    destination.write_bytes(index)

                with mock.patch.object(prepare_vanilla_extras, "download", download):
                    with self.assertRaisesRegex(RuntimeError, "minecraft/lang/fr_fr.json"):
                        prepare_vanilla_extras.prepare(version, Path(directory) / "assets")

    def test_a_pooled_connection_closed_while_idle_is_retried_once(self):
        """A connection the server closed between downloads must not fail the next one."""
        class FakeResponse:
            status = 200

            def __init__(self, body):
                self.body = body

            def read(self, size=-1):
                body, self.body = self.body, b""
                return body

            def close(self):
                pass

        class FakeConnection:
            def __init__(self, body=b"payload", fail=False):
                self.body, self.fail, self.closed = body, fail, False

            def request(self, method, path, headers=None):
                pass

            def getresponse(self):
                if self.fail:
                    raise http.client.RemoteDisconnected("closed while idle")
                return FakeResponse(self.body)

            def close(self):
                self.closed = True

        stale = FakeConnection(fail=True)
        fresh = FakeConnection()

        def connect(host, port, timeout=None):
            return fresh

        key = ("https", "resources.download.minecraft.net", None)
        prepare_vanilla_extras._connections.pooled = {key: stale}
        try:
            with mock.patch.object(prepare_vanilla_extras.urllib.request, "getproxies", return_value={}), \
                    mock.patch.object(prepare_vanilla_extras.http.client, "HTTPSConnection", connect):
                with prepare_vanilla_extras._body("https://resources.download.minecraft.net/ab/cd") as response:
                    self.assertEqual(response.read(), b"payload")
        finally:
            prepare_vanilla_extras._connections.pooled = {}


if __name__ == "__main__":
    unittest.main()
