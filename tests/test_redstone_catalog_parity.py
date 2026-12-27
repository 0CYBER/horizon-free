import hashlib
import io
from pathlib import Path
import tempfile
import unittest
from unittest import mock
import urllib.error

from tools import test_redstone_catalog_parity as catalog


class FetchSchematicsTests(unittest.TestCase):
    def test_a_shard_rechecks_the_shared_downloads(self):
        entries = [{'schematic': name, 'status': 'verified'} for name in ('b.schem', 'a.schem')]
        listing = ''.join(f'{name} {hashlib.sha256(name.encode()).hexdigest()}\n' for name in ('a.schem', 'b.schem'))

        def download(request, **_):
            return io.BytesIO(request.full_url.split('/')[-1].encode())

        with (tempfile.TemporaryDirectory() as temp,
              mock.patch.multiple(catalog, DATA=Path(temp), SCHEMATICS_SHA256=hashlib.sha256(listing.encode()).hexdigest()),
              mock.patch('urllib.request.urlopen', download)):
            root = catalog.fetch_schematics(entries)
            (root / 'b.schem').write_bytes(b'changed')
            with self.assertRaisesRegex(SystemExit, 'schematics digest'):
                catalog.fetch_schematics(entries)

    def test_a_refused_schematic_is_asked_for_again(self):
        refused = urllib.error.HTTPError('https://example.invalid', 503, 'Backend.max_conn reached', {}, None)
        listing = f'a.schem {hashlib.sha256(b"blocks").hexdigest()}\n'
        with (tempfile.TemporaryDirectory() as temp, mock.patch('time.sleep'),
              mock.patch.multiple(catalog, DATA=Path(temp),
                                  SCHEMATICS_SHA256=hashlib.sha256(listing.encode()).hexdigest()),
              mock.patch('urllib.request.urlopen', side_effect=[refused, refused, io.BytesIO(b'blocks')])):
            root = catalog.fetch_schematics([{'schematic': 'a.schem', 'status': 'verified'}])
            self.assertEqual((root / 'a.schem').read_bytes(), b'blocks')


if __name__ == '__main__':
    unittest.main()
