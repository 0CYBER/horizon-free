import contextlib
import io
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from tools import prepare_output


class PrepareOutputTests(unittest.TestCase):
    def preparation(self, root: Path, files: dict[str, bytes]) -> Path:
        for rel, data in files.items():
            path = root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        return root

    def test_what_varies_between_runs_does_not_count(self):
        manifest = {'schema': 7, 'data_version': 5023, 'render_files_sha256': {'a.json': 'x'}}
        a = {
            'horizon-resources.json': json.dumps(manifest).encode(),
            'render-definitions.json': b'{"a": 1, "b": [1, 2]}',
            'creative-inventory.json': b'{"tags": [["b", "a"]]}',
            'block-behaviours.json': b'{"c": "Foo$$Lambda/0x0000012a"}',
            'export.log': b'run 1',
            'assets/minecraft/sounds/a.ogg': b'one',
        }
        manifest['render_files_sha256'] = {'a.json': 'y'}
        b = {
            'horizon-resources.json': json.dumps(manifest).encode(),
            'render-definitions.json': b'{"b": [1, 2], "a": 1}',
            'creative-inventory.json': b'{"tags": [["a", "b"]]}',
            'block-behaviours.json': b'{"c": "Foo$$Lambda/0x00000ff0"}',
            'export.log': b'run 2',
            'assets/minecraft/sounds/a.ogg': b'two',
            # From the launcher's asset store (CI clones the languages in later), not the preparer's export.
            'assets/pack.mcmeta': b'{"language": {"fr_fr": {}}}',
            'assets/minecraft/lang/fr_fr.json': b'{"a": "b"}',
            'asset-index.json': b'{"objects": {}}',
            # The game's run-time caches, there once a harness ran the game on this preparation.
            'horizon-sprites.cache': b'sprites',
            'horizon-data.bin': b'data',
            'horizon-data.bin.123.tmp': b'half',
            'horizon-prepare.json': b'{"output_version": 1}',
            '.horizon-prepare.lock': b'',
        }
        with tempfile.TemporaryDirectory() as tmp:
            first = prepare_output.digest(self.preparation(Path(tmp) / 'a', a))
            second = prepare_output.digest(self.preparation(Path(tmp) / 'b', b))
            self.assertEqual(first, second)
            # The data does, and so do the manifest's schema and the files there are.
            (Path(tmp) / 'b/render-definitions.json').write_bytes(b'{"b": [2, 1], "a": 1}')
            self.assertNotEqual(first, prepare_output.digest(Path(tmp) / 'b'))
            (Path(tmp) / 'b/render-definitions.json').write_bytes(b'{"b": [1, 2], "a": 1}')
            (Path(tmp) / 'b/horizon-resources.json').write_text(json.dumps({**manifest, 'schema': 8}))
            self.assertNotEqual(first, prepare_output.digest(Path(tmp) / 'b'))
            (Path(tmp) / 'b/horizon-resources.json').write_text(json.dumps(manifest))
            (Path(tmp) / 'b/new.nbt').write_bytes(b'')
            self.assertNotEqual(first, prepare_output.digest(Path(tmp) / 'b'))
            # en_us and deprecated are the JAR's, made by the preparer: they count.
            (Path(tmp) / 'b/new.nbt').unlink()
            self.assertEqual(first, prepare_output.digest(Path(tmp) / 'b'))
            (Path(tmp) / 'b/assets/minecraft/lang/en_us.json').write_bytes(b'{}')
            self.assertNotEqual(first, prepare_output.digest(Path(tmp) / 'b'))

    def test_links_and_empty_folders_count(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = self.preparation(Path(tmp) / 'a', {
                prepare_output.MANIFEST: b'{"schema": 7}', 'a.txt': b'a', 'assets/minecraft/b.txt': b'b'})
            seen = [prepare_output.digest(root)]
            # The exporters' emptied compile folders, and the launcher's own, stay out.
            for name in ('classes/dev/horizonlab', 'client-classes/dev', 'assets/minecraft/sounds/empty'):
                (root / name).mkdir(parents=True)
            self.assertEqual(seen[0], prepare_output.digest(root))
            (root / 'data').mkdir()
            seen.append(prepare_output.digest(root))
            self.assertNotEqual(seen[0], seen[1])
            # A file that doesn't count leaves its folder empty.
            (root / 'data/export.log').write_bytes(b'log')
            self.assertEqual(seen[1], prepare_output.digest(root))
            try:
                (root / 'link').symlink_to('a.txt')
            except OSError as error:
                self.skipTest(f'no links here: {error}')
            seen.append(prepare_output.digest(root))
            (root / 'link').unlink()
            (root / 'link').symlink_to('b.txt')
            seen.append(prepare_output.digest(root))
            (root / 'link').unlink()
            (root / 'link').symlink_to('assets', target_is_directory=True)
            seen.append(prepare_output.digest(root))
            self.assertEqual(len({value for value, _ in seen}), len(seen))
            # The manifest, two files, the empty folder and the link, but nothing behind it.
            self.assertEqual(seen[-1][1], 5)

    def test_the_versions_file_ends_at_the_constant(self):
        versions = prepare_output.parse_versions('# comment\n1 aa\n2 bb\n')
        self.assertEqual(versions, [(1, 'aa'), (2, 'bb')])
        self.assertEqual(prepare_output.problems(versions, 2), [])
        self.assertTrue(prepare_output.problems(versions, 1))
        self.assertTrue(prepare_output.problems([(1, 'aa'), (3, 'bb')], 3))
        self.assertTrue(prepare_output.problems([(1, 'aa'), (2, 'aa')], 2))
        root = Path(prepare_output.__file__).resolve().parent.parent
        current = prepare_output.parse_versions((root / prepare_output.VERSIONS).read_text())
        constant = prepare_output.CONSTANT.search((root / prepare_output.LIB).read_text())
        self.assertEqual(prepare_output.problems(current, int(constant.group(1))), [])

    def test_check_distinguishes_an_unavailable_base_from_a_pre_ledger_commit(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            resources = self.preparation(root / 'resources', {prepare_output.MANIFEST: b'{"schema": 7}'})
            value, _ = prepare_output.digest(resources)
            git = ['git', '-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid']
            subprocess.run([*git, 'init', '-q'], cwd=root, check=True, capture_output=True)
            subprocess.run([*git, 'commit', '-q', '--allow-empty', '--no-verify', '-m', 'before ledger'],
                           cwd=root, check=True, capture_output=True)
            ledger, lib = root / prepare_output.VERSIONS, root / prepare_output.LIB
            ledger.parent.mkdir(parents=True, exist_ok=True)
            lib.parent.mkdir(parents=True, exist_ok=True)
            lib.write_text('pub const OUTPUT_VERSION: u32 = 1;\n', encoding='utf-8')
            ledger.write_text('1 ' + '0' * 64 + '\n', encoding='utf-8')
            subprocess.run([*git, 'add', '--', prepare_output.VERSIONS, prepare_output.LIB],
                           cwd=root, check=True, capture_output=True)
            subprocess.run([*git, 'commit', '-q', '--no-verify', '-m', 'initial ledger'],
                           cwd=root, check=True, capture_output=True)
            ledger.write_text(f'1 {value}\n', encoding='utf-8')

            for base, expected, message in (
                ('HEAD', 1, 'changed lines it already had'),
                ('missing-review-base', 1, 'cannot resolve base commit'),
                ('HEAD^', 0, 'prepared output: OUTPUT_VERSION 1'),
            ):
                with (
                    self.subTest(base=base),
                    patch.object(prepare_output, 'ROOT', root),
                    patch.object(sys, 'argv', ['prepare_output.py', 'check', str(resources), '--base', base]),
                    contextlib.redirect_stdout(io.StringIO()) as out,
                    contextlib.redirect_stderr(io.StringIO()) as err,
                ):
                    self.assertEqual(prepare_output.main(), expected)
                    self.assertIn(message, out.getvalue() + err.getvalue())

            # The base has the ledger, but git cannot read it: not the same as not having it.
            blob = subprocess.run([*git, 'rev-parse', f'HEAD:{prepare_output.VERSIONS}'],
                                  cwd=root, check=True, capture_output=True, text=True).stdout.strip()
            blob_path = root / '.git' / 'objects' / blob[:2] / blob[2:]
            blob_path.chmod(0o600)  # Git objects are read-only, which prevents unlinking on Windows.
            blob_path.unlink()
            with (
                patch.object(prepare_output, 'ROOT', root),
                patch.object(sys, 'argv', ['prepare_output.py', 'check', str(resources), '--base', 'HEAD']),
                contextlib.redirect_stdout(io.StringIO()) as out,
                contextlib.redirect_stderr(io.StringIO()) as err,
            ):
                self.assertEqual(prepare_output.main(), 1)
                self.assertIn('cannot read', out.getvalue() + err.getvalue())

    def test_a_corrupt_manifest_fails_with_a_clear_error(self):
        with self.assertRaises(SystemExit) as caught:
            prepare_output.canonical(prepare_output.MANIFEST, b'{"schema": 7, trunc')
        self.assertIn(prepare_output.MANIFEST, str(caught.exception))
        self.assertIn('corrupt manifest', str(caught.exception))

if __name__ == '__main__':
    unittest.main()
