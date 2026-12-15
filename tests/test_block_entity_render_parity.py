"""Precision regressions for the block entity render harness."""
import unittest

from tools import test_block_entity_render_parity as render


class VertexTests(unittest.TestCase):
    def test_sprite_coordinates_after_atlas_translation(self):
        # At atlas origin 8, one float step is 2^-20. The book's inset is
        # 163.84 such steps: the vertex buffer must contain step 164, not 165.
        expected = [0, 0, 0, 0.00015625, 0.5]
        got = [0, 0, 0, 164 * 2**-20, 0.5]
        self.assertTrue(render.same_vertex(expected, got, (8, 0)))
        self.assertFalse(render.same_vertex(expected, got, None))
        got[3] = 165 * 2**-20
        self.assertFalse(render.same_vertex(expected, got, (8, 0)))
