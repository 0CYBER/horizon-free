"""Item model parity must account for both complete streams, including rejected stacks."""
import unittest

from tools.test_item_model_parity import paired_rows


class ItemModelRows(unittest.TestCase):
    def test_unbaked_notice_does_not_hide_a_missing_or_mispaired_case(self):
        rejected = {'row': 'case', 'id': '1', 'error': 'invalid stack'}
        client = [{'row': 'unbaked', 'name': 'missing'}, rejected]
        rust = [{'row': 'case', 'id': '1'}]
        unbaked = []
        self.assertEqual(list(paired_rows(client, rust, unbaked)), [(('case', '1'), rejected, rust[0])])
        self.assertEqual(unbaked, ['missing'])
        with self.assertRaises(AssertionError):
            list(paired_rows(client, [{'row': 'case', 'id': '2'}], []))
        for incomplete in ([], rust * 2):
            with self.assertRaises(ValueError):
                list(paired_rows(client, incomplete, []))
