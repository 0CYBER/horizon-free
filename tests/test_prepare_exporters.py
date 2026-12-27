"""The release comparison must tolerate only known variation and still catch regressions."""
import contextlib
import hashlib
import io
import json
from pathlib import Path
import tempfile
import unittest

from tools.check_prepare_exporters import verify


class PrepareExportersTests(unittest.TestCase):
    def test_known_noise_does_not_mask_changed_resources(self):
        with tempfile.TemporaryDirectory() as temporary:
            # Two isolated runs, then two batched ones (with and without the second server JVM).
            folders = [Path(temporary) / str(i) for i in range(4)]
            for i, folder in enumerate(folders):
                folder.mkdir()
                (folder / 'stable.nbt').write_bytes(b'unchanged')
                (folder / 'horizon-resources.json').write_text('{"schema":7}')
                (folder / 'block-behaviours.json').write_text(json.dumps({
                    'fields': {'shape': f'<Block$$Lambda/0x{i:08x}>', 'solid': True}}))
                (folder / 'creative-inventory.json').write_text(json.dumps({
                    'tabs': [{}, {'tags': [['a', 'b'] if i < 2 else ['b', 'a']], 'items': ['stone']}]}))
            with contextlib.redirect_stdout(io.StringIO()):
                verify(folders)
                for name, changed in [
                    ('stable.nbt', b'changed'),
                    ('block-behaviours.json', b'{"fields":{"shape":"<Block$$Lambda/0x1234>","solid":false}}'),
                    ('creative-inventory.json', b'{"tabs":[{},{"tags":[["a","b"]],"items":["dirt"]}]}'),
                    ('horizon-resources.json', b'{"schema":8}'),
                ]:
                    for folder in folders[2:]:
                        path = folder / name
                        original = path.read_bytes()
                        path.write_bytes(changed)
                        with self.subTest(resource=name, run=folder.name), self.assertRaises(SystemExit):
                            verify(folders)
                        path.write_bytes(original)

    def test_files_named_like_the_exporters_own_are_compared_below_the_top(self):
        with tempfile.TemporaryDirectory() as temporary:
            folders = [Path(temporary) / str(i) for i in range(4)]
            for i, folder in enumerate(folders):
                (folder / 'classes/nested').mkdir(parents=True)
                (folder / 'horizon-resources.json').write_text('{"schema":7}')
                (folder / 'export.log').write_text(str(i))
                (folder / 'classes/nested/A.class').write_text(str(i))
            with contextlib.redirect_stdout(io.StringIO()):
                verify(folders)
                for name in ('sub/classes/x.bin', 'sub/client-classes/x.bin', 'sub/horizon-resources.json', 'sub/y.log'):
                    for i, folder in enumerate(folders):
                        (folder / name).parent.mkdir(parents=True, exist_ok=True)
                        (folder / name).write_text(str(i))
                    with self.subTest(name=name), self.assertRaises(SystemExit):
                        verify(folders)
                    for folder in folders:
                        (folder / name).unlink()

    def test_only_a_noisy_files_own_manifest_entry_may_vary(self):
        with tempfile.TemporaryDirectory() as temporary:
            folders = [Path(temporary) / str(i) for i in range(4)]

            def write_runs(stable=None):
                for i, folder in enumerate(folders):
                    folder.mkdir(exist_ok=True)
                    (folder / 'stable.nbt').write_bytes(b'unchanged')
                    noisy = json.dumps({'shape': f'<Block$$Lambda/0x{i:08x}>'}).encode()
                    (folder / 'block-behaviours.json').write_bytes(noisy)
                    noisy = hashlib.sha256(noisy).hexdigest()
                    files = {'block-behaviours.json': noisy,
                             'stable.nbt': noisy if stable == 'noisy' else hashlib.sha256(b'unchanged').hexdigest()}
                    if stable == 'stale' and i > 1:
                        files['block-behaviours.json'] = '0' * 64
                    (folder / 'horizon-resources.json').write_text(json.dumps({'files': files}))

            with contextlib.redirect_stdout(io.StringIO()):
                write_runs()
                verify(folders)
                for wrong in ('noisy', 'stale'):  # another file's hash, or one of no file of this run
                    write_runs(wrong)
                    with self.subTest(wrong=wrong), self.assertRaises(SystemExit):
                        verify(folders)

    def test_normalized_json_keeps_resource_value_types(self):
        with tempfile.TemporaryDirectory() as temporary:
            folders = [Path(temporary) / str(i) for i in range(4)]
            for folder in folders:
                folder.mkdir()

            def write_runs(column=1, solid=True, schema=7):
                for i, folder in enumerate(folders):
                    # Object field order and tag order can vary without
                    # changing the exported resource.
                    tab = {"column": 1 if i < 2 else column,
                           "tags": [["a", "b"] if i < 2 else ["b", "a"]]}
                    if i >= 2:
                        tab = dict(reversed(list(tab.items())))
                    resources = {
                        "creative-inventory.json": {"tabs": [tab]},
                        "block-behaviours.json": {
                            "fields": {"shape": f"<Block$$Lambda/0x{i:08x}>",
                                       "nested": [{"solid": True if i < 2 else solid}]}}
                    }
                    hashes = {}
                    for name, value in resources.items():
                        raw = json.dumps(value).encode("utf-8")
                        (folder / name).write_bytes(raw)
                        hashes[name] = hashlib.sha256(raw).hexdigest()
                    (folder / "horizon-resources.json").write_text(json.dumps({
                        "schema": 7 if i < 2 else schema, "files": hashes}))

            with contextlib.redirect_stdout(io.StringIO()):
                write_runs()
                verify(folders)
                for column, solid, schema in (
                    (True, True, 7),
                    (1.0, True, 7),
                    (1, 1, 7),
                    (1, 1.0, 7),
                    (2, True, 7),
                    (1, False, 7),
                    (1, True, 7.0),
                ):
                    write_runs(column, solid, schema)
                    with self.subTest(column=column, solid=solid, schema=schema):
                        with self.assertRaises(SystemExit):
                            verify(folders)
