"""The pure parts of the shader scene suite: scene files, the camera check, comparing."""
import json
import struct
import tempfile
import unittest
import zlib
from pathlib import Path

from tools import lab
from tools.shader_scenes import compare, scenes


def minimal(**scene):
    entry = {"name": "a", "dimension": "minecraft:overworld", "pos": [0.5, 72.0, 0.5],
             "yaw": 0.0, "pitch": 0.0, "time": 6000}
    entry.update(scene)
    return {"seed": "5", "scenes": [entry]}


def image(width, height, color):
    return compare.Image(width, height, bytes(color) * (width * height))


def png(width, height, color_type, rows):
    """A minimal 8-bit PNG of `color_type`, to check the decoder's paths."""
    raw = b"".join(b"\x00" + row for row in rows)

    def chunk(kind, body):
        return (len(body).to_bytes(4, "big") + kind + body
                + zlib.crc32(kind + body).to_bytes(4, "big"))

    header = struct.pack(">IIBBBBB", width, height, 8, color_type, 0, 0, 0)
    return (compare.SIGNATURE + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))


def rgba_png(width, height, rows):
    return png(width, height, 6, rows)


class SpecTests(unittest.TestCase):
    def test_fills_defaults(self):
        spec = scenes.validate_spec(minimal())
        self.assertEqual(spec["resolution"], [1280, 720])
        self.assertEqual(spec["scenes"][0]["weather"], "clear")
        self.assertEqual(spec["scenes"][0]["settle_seconds"], 3)
        self.assertEqual(spec["seed"], "5")

    def test_rejects_duplicate_names(self):
        data = minimal()
        data["scenes"].append(dict(data["scenes"][0]))
        with self.assertRaisesRegex(scenes.SpecError, "duplicate scene name"):
            scenes.validate_spec(data)

    def test_rejects_unsafe_scene_names(self):
        for bad in ("../sentinel", "a/b", "a\\b", ".", "..", "a..b"):
            with self.subTest(bad=bad):
                with self.assertRaisesRegex(scenes.SpecError, "safe filename"):
                    scenes.validate_spec(minimal(name=bad))

    def test_rejects_unknown_weather(self):
        with self.assertRaisesRegex(scenes.SpecError, "weather"):
            scenes.validate_spec(minimal(weather="snow"))

    def test_rejects_bad_position(self):
        with self.assertRaisesRegex(scenes.SpecError, "pos"):
            scenes.validate_spec(minimal(pos=[0, 1]))

    def test_rejects_a_fractional_time(self):
        with self.assertRaisesRegex(scenes.SpecError, "time"):
            scenes.validate_spec(minimal(time=0.5))

    def test_rejects_an_empty_scene_list(self):
        with self.assertRaisesRegex(scenes.SpecError, "non-empty"):
            scenes.validate_spec({"seed": "5", "scenes": []})

    def test_load_spec_reports_bad_json(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "bad.json"
            path.write_text("{")
            with self.assertRaisesRegex(scenes.SpecError, "not valid JSON"):
                scenes.load_spec(path)

    def test_displays(self):
        self.assertEqual(list(scenes.parse_displays("96-99")), [96, 97, 98, 99])
        self.assertEqual(list(scenes.parse_displays(":96")), [96])
        with self.assertRaises(SystemExit):
            scenes.parse_displays("99-96")
        with self.assertRaises(SystemExit):
            scenes.parse_displays("x-y")

    def test_world_beside_the_spec_or_the_one_it_names(self):
        self.assertEqual(scenes.world_for("a/scenes.json"), Path("a/scenes.world"))
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "small.json"
            path.write_text(json.dumps({"world_from": "scenes.json"}))
            self.assertEqual(scenes.world_for(path), Path(temp) / "scenes.world")

    def test_option_text(self):
        self.assertEqual(scenes.option_text(True), "true")
        self.assertEqual(scenes.option_text(12), "12")
        self.assertEqual(scenes.option_text('"true"'), '"true"')


class ResourcesTests(unittest.TestCase):
    def test_finds_the_prepared_resources_beside_the_game(self):
        with tempfile.TemporaryDirectory() as temp:
            install = Path(temp).resolve()
            (install / "research-lock.json").write_text(
                json.dumps({"minecraft": {"version": lab.VERSION}}))
            prepared = install / ".local" / "horizon-client" / lab.VERSION
            prepared.mkdir(parents=True)
            (prepared / "horizon-resources.json").write_text("{}")
            self.assertEqual(scenes.prepared_resources(install / "horizon-client"), prepared)
            (prepared / "horizon-resources.json").unlink()
            self.assertIsNone(scenes.prepared_resources(install / "horizon-client"))

    def test_falls_back_to_the_only_prepared_version(self):
        with tempfile.TemporaryDirectory() as temp:
            install = Path(temp).resolve()
            prepared = install / ".local" / "horizon-client" / lab.VERSION
            prepared.mkdir(parents=True)
            (prepared / "horizon-resources.json").write_text("{}")
            self.assertEqual(scenes.prepared_resources(install / "horizon-client"), prepared)


class CameraTests(unittest.TestCase):
    scene = {"dimension": "minecraft:overworld", "pos": [1.0, 2.0, 3.0], "yaw": 90.0, "pitch": 10.0}

    def state(self, **player):
        base = {"position": [1.0, 2.0, 3.0], "yaw": 90.0, "pitch": 10.0}
        base.update(player)
        return {"player": base, "screen": "playing", "dimension": "minecraft:overworld"}

    def test_exact_camera_matches(self):
        ok, detail = scenes.camera_matches(self.scene, self.state())
        self.assertTrue(ok)
        self.assertTrue(detail["ok"])

    def test_yaw_wraps_around(self):
        self.assertTrue(scenes.camera_matches(self.scene, self.state(yaw=-270.0))[0])

    def test_position_angle_dimension_and_screen_must_match(self):
        self.assertFalse(scenes.camera_matches(self.scene, self.state(position=[1.5, 2.0, 3.0]))[0])
        self.assertFalse(scenes.camera_matches(self.scene, self.state(pitch=11.0))[0])
        self.assertFalse(scenes.camera_matches(self.scene, {**self.state(), "screen": "pause"})[0])
        self.assertFalse(
            scenes.camera_matches(self.scene, {**self.state(), "dimension": "minecraft:the_nether"})[0])

    def test_weather_words(self):
        self.assertEqual(scenes.weather_of({"weather": {"raining": True, "thundering": False}}), "rain")
        self.assertEqual(scenes.weather_of({"weather": {"raining": True, "thundering": True}}), "thunder")
        self.assertEqual(scenes.weather_of({"weather": {"raining": False, "thundering": False}}), "clear")
        self.assertIsNone(scenes.weather_of({}))


class RunnerTests(unittest.TestCase):
    def test_launch_details_reads_nested_wait_reply(self):
        reply = {
            "screen": "playing",
            "launch": {"ok": True, "pid": 4321, "socket": "/tmp/ctl.sock", "log": "/tmp/ctl.log"},
        }
        self.assertEqual(scenes.launch_details(reply), (4321, "/tmp/ctl.sock", "/tmp/ctl.log"))
        flat = {"ok": True, "pid": 99, "socket": "/tmp/a.sock", "log": "/tmp/a.log"}
        self.assertEqual(scenes.launch_details(flat), (99, "/tmp/a.sock", "/tmp/a.log"))
        self.assertEqual(scenes.launch_details({"error": "boom", "log": "/tmp/e.log"}),
                         (None, None, "/tmp/e.log"))

    def test_command_failure_catches_transport_and_chat_errors(self):
        self.assertIsNone(scenes.command_failure({"ok": True, "chat": ["Changed the block at 10, 67, -16"]}))
        self.assertIsNotNone(scenes.command_failure({"error": "timeout"}))
        self.assertIsNotNone(scenes.command_failure({"ok": False}))
        self.assertIsNotNone(scenes.command_failure({
            "ok": True, "chat": ["Unknown block 'minecraft:not_a_block'"]
        }))
        self.assertIsNotNone(scenes.command_failure({
            "ok": True, "chat": ["...tblock 0 0 0 bad<--[HERE]"]
        }))

    def test_place_scene_fails_on_bad_setup_command(self):
        class FakeSession:
            def command(self, text):
                return {"ok": True, "chat": ["Could not set the block"]}

        scene = scenes.validate_spec(minimal(setup=["setblock 0 0 0 minecraft:torch"]))["scenes"][0]
        with self.assertRaisesRegex(SystemExit, "Could not set the block"):
            scenes.place_scene(FakeSession(), scene, hidden=True)

    def test_run_rejects_unknown_only_before_launching(self):
        with tempfile.TemporaryDirectory() as temp:
            spec_path = Path(temp) / "spec.json"
            spec_path.write_text(json.dumps(minimal(name="ow_ground_noon")))
            with self.assertRaisesRegex(SystemExit, "unknown --only.*ow_ground_noo"):
                scenes.run(spec_path, Path(temp) / "out", only={"ow_ground_noo"})


class PngTests(unittest.TestCase):
    def test_round_trips_rgb(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "a.png"
            original = compare.Image(3, 2, bytes(range(18)))
            compare.write_png(path, original)
            self.assertEqual(compare.read_png(path), original)

    def test_reads_rgba_over_black(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "a.png"
            path.write_bytes(rgba_png(2, 1, [bytes([255, 0, 0, 255, 128, 64, 32, 0])]))
            self.assertEqual(compare.read_png(path), compare.Image(2, 1, bytes([255, 0, 0, 0, 0, 0])))

    def test_reads_gray_alpha_over_black(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "a.png"
            path.write_bytes(png(2, 1, 4, [bytes([255, 0, 255, 255])]))
            self.assertEqual(compare.read_png(path),
                             compare.Image(2, 1, bytes([0, 0, 0, 255, 255, 255])))

    def test_refuses_what_it_cannot_read(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "a.png"
            path.write_bytes(b"not a png")
            with self.assertRaisesRegex(compare.PngError, "not a PNG"):
                compare.read_png(path)


class CompareTests(unittest.TestCase):
    def test_uniform_downscale_and_identical_difference(self):
        picture = compare.downscale(image(8, 8, (10, 20, 30)))
        self.assertEqual((picture.width, picture.height), (64, 36))
        for pixel in picture.pixels:
            self.assertEqual(pixel, (10.0, 20.0, 30.0))
        self.assertEqual(compare.mean_difference(picture, picture), 0.0)

    def test_black_against_white(self):
        black = compare.downscale(image(4, 4, (0, 0, 0)))
        white = compare.downscale(image(4, 4, (255, 255, 255)))
        self.assertEqual(compare.mean_difference(black, white), 255.0)

    def test_flags(self):
        self.assertEqual(compare.flags(compare.downscale(image(4, 4, (0, 0, 0)))), ["black", "flat"])
        self.assertEqual(compare.flags(compare.downscale(image(4, 4, (255, 255, 255)))),
                         ["washed-out", "flat"])
        checker = compare.Image(2, 1, bytes([0, 0, 0, 255, 255, 255]))
        self.assertEqual(compare.flags(compare.downscale(checker)), [])

    def test_report_finds_missing_and_ranks(self):
        with tempfile.TemporaryDirectory() as temp:
            horizon, reference = Path(temp) / "hz", Path(temp) / "ref"
            horizon.mkdir()
            reference.mkdir()
            compare.write_png(horizon / "same.png", image(4, 4, (50, 50, 50)))
            compare.write_png(reference / "same.png", image(4, 4, (50, 50, 50)))
            compare.write_png(horizon / "far.png", image(4, 4, (0, 0, 0)))
            compare.write_png(reference / "far.png", image(4, 4, (255, 255, 255)))
            compare.write_png(horizon / "lonely.png", image(4, 4, (0, 0, 0)))
            compare.write_png(reference / "orphan.png", image(4, 4, (255, 255, 255)))
            report = compare.compare_dirs(horizon, reference)
            self.assertEqual(report["ranked"], ["far", "same"])
            by_name = {entry["scene"]: entry for entry in report["scenes"]}
            self.assertEqual(by_name["same"]["difference"], 0.0)
            self.assertEqual(by_name["lonely"]["missing"], "reference")
            # A picture is flagged on its own, with or without the other side.
            self.assertEqual(by_name["lonely"]["horizon_flags"], ["black", "flat"])
            self.assertEqual(by_name["orphan"]["reference_flags"], ["washed-out", "flat"])
            text = compare.markdown(report)
            self.assertIn("far | 255.00", text)
            self.assertIn("| lonely | no reference | black, flat | missing |", text)
            self.assertIn("| orphan | no horizon | missing | washed-out, flat |", text)
            self.assertIn("Missing a picture: lonely, orphan", text)

    def test_scene_names_reads_a_spec(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "scenes.json"
            path.write_text(json.dumps({"scenes": [{"name": "a"}, {"name": "b"}]}))
            self.assertEqual(compare.scene_names(path), ["a", "b"])

    def test_side_by_side_is_the_two_pictures_at_one_height(self):
        sheet = compare.side_by_side(compare.Image(2, 2, bytes([1, 2, 3] * 4)),
                                    compare.Image(4, 4, bytes([4, 5, 6] * 16)), gap=2)
        self.assertEqual((sheet.width, sheet.height), (10, 4))
        self.assertEqual(sheet.pixels[0:3], bytes([1, 2, 3]))
        self.assertEqual(sheet.pixels[(4 + 1) * 3:(4 + 1) * 3 + 3], bytes([0, 0, 0]))
        self.assertEqual(sheet.pixels[(4 + 2) * 3:(4 + 2) * 3 + 3], bytes([4, 5, 6]))


if __name__ == "__main__":
    unittest.main()