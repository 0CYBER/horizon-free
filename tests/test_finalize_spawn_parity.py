"""Coverage checks for the inputs consumed by the Java and Rust spawn probes."""

import unittest

from tests.environment import patched_environment
from tools import test_finalize_spawn_parity as parity


class FinalizeSpawnCorpusTests(unittest.TestCase):
    def test_frostbite_equipment_has_cases_across_spawn_reasons(self):
        with patched_environment({'FINALIZE_SPAWN_CASES': '24000'}):
            cases = [dict(token.split('=', 1) for token in line.split()[1:])
                     for line in parity.corpus()]
        frostbite = [case for case in cases if case['type'] == 'minecraft:frostbite']
        self.assertTrue(frostbite, 'Frostbite must be exercised by the finalizeSpawn comparator')
        # Peaceful cases cannot spawn the mob; the actual equipment comparator also
        # needs cases where the Frostbite is allowed to be created.
        spawnable_candidates = [case for case in frostbite if case['difficulty'] != 'peaceful']
        self.assertTrue(spawnable_candidates)
        self.assertEqual(set(parity.REASONS), {case['reason'] for case in frostbite})
