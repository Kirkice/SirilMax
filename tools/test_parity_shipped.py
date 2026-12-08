# SPDX-License-Identifier: GPL-3.0-or-later
"""Regression tests for shipped-script verdicts, independent of either CLI."""

from pathlib import Path
import tempfile
import unittest

from parity_stack import shipped_comparison, write_fit


class ShippedComparisonTests(unittest.TestCase):
    def test_haoiii_expected_failure_still_requires_matching_fits(self):
        script = 'OSC_Extract_HaOIII'
        cases = ['Ha_result', 'OIII_result']
        ok_run = {'exit_code': 1, 'final_outputs': cases, 'stderr': '',
                  'stdout': "log: File [OIII_result] does not exist.\nlog: Error in line 79: 'load'.\n"}
        cards = [('SIMPLE', 'T'), ('BITPIX', '8'), ('NAXIS', '2'), ('NAXIS1', '1'), ('NAXIS2', '1')]
        with tempfile.TemporaryDirectory() as folder:
            old, new = (Path(folder) / name for name in ('oracle', 'candidate'))
            for directory in (old, new):
                directory.mkdir()
                for case in cases:
                    write_fit(directory / (case + '.fit'), cards, b'\x01')

            exact = shipped_comparison(script, cases, ok_run, ok_run, old, new)
            self.assertTrue(all(row['pass'] for row in exact.values()))

            write_fit(new / 'OIII_result.fit', cards, b'\x02')
            mismatched = shipped_comparison(script, cases, ok_run, ok_run, old, new)
            self.assertTrue(mismatched['Ha_result']['pass'])
            self.assertFalse(mismatched['OIII_result']['pass'])
            self.assertEqual(mismatched['OIII_result']['fits']['different_pixels'], 1)

            early = {**ok_run, 'stdout': '', 'stderr': 'Error in line 63: unknown command\n'}
            wrong_line = shipped_comparison(script, cases, ok_run, early, old, new)
            self.assertTrue(wrong_line['Ha_result']['fits']['pass'])
            self.assertFalse(wrong_line['Ha_result']['pass'])
            self.assertEqual(wrong_line['Ha_result']['runtime']['candidate']['error_line'], 63)

            (new / 'OIII_result.fit').unlink()
            missing = shipped_comparison(script, cases, ok_run, {**ok_run, 'final_outputs': cases[:1]}, old, new)
            self.assertFalse(missing['OIII_result']['fits']['present']['candidate'])
            self.assertFalse(missing['Ha_result']['pass'])


if __name__ == '__main__':
    unittest.main()
