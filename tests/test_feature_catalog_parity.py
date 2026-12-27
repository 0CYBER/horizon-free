import json
import unittest
from tools import test_feature_catalog_parity as catalog


class FeatureCatalogCorpusTests(unittest.TestCase):
    def test_named_roots_tag_shapes_and_mutation_failures(self):
        resources = catalog.catalog()
        self.assertEqual(resources, catalog.catalog())
        self.assertEqual(len(resources['features']), 10)
        self.assertEqual(len(resources['placed']), 15)
        tags = {name: json.loads(raw)['values'] for name, raw in resources['tags'].items()}
        self.assertTrue({'horizon:nonempty', 'horizon:empty', 'horizon:nested',
                         'horizon:optional', 'horizon:invalid'} <= tags.keys())
        # The oracle must reach the fluid sequence through a tree bin, not merely
        # have a collection of unused colliding tags in its resource table.
        children = {value[1:] for value in tags['horizon:nested'] if value.startswith('#')}
        buckets = {}
        for child in children:
            h = 0
            for char in child:
                h = (31 * h + ord(char)) & 0xffffffff
            buckets.setdefault(h, set()).add(child)
        self.assertTrue(any(len(group) >= 11 and
                            any('horizon:m_fluid_sequence' in tags[name] for name in group)
                            for group in buckets.values()))
        fixtures = list(catalog.corpus())
        self.assertEqual({f['placed_root'] for f in fixtures}, {False, True})
        self.assertEqual({f['worldgen'] for f in fixtures}, {False, True})
        self.assertEqual({f['legacy'] for f in fixtures}, {False, True})
        self.assertTrue(any('#horizon:nested' in f['definition'] for f in fixtures))
        self.assertTrue(any('#horizon:empty' in f['definition'] for f in fixtures))
        self.assertTrue(any('#horizon:invalid' in f['definition'] for f in fixtures))
        self.assertEqual({f['fail'] for f in fixtures}, {-1, 0, 7})
        self.assertEqual({f['reject'] for f in fixtures}, {0, 3})


if __name__ == '__main__':
    unittest.main()
