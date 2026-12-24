"""Unit tests for action/summary.py, the action's job-summary writer."""
import importlib.util
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / 'action' / 'summary.py'
spec = importlib.util.spec_from_file_location('action_summary', SCRIPT)
summary = importlib.util.module_from_spec(spec)
spec.loader.exec_module(summary)


def function(crap, name='F', file='src/A.cs', line=3, **extra):
    data = {'file': file, 'name': name, 'kind': 'method_declaration', 'line': line,
            'column': 1, 'end_line': line + 2, 'complexity': 2, 'coverage': 0.5,
            'crap': crap, 'scope': 'N.C', 'signature': f'{name}()'}
    data.update(extra)
    return data


def report(functions, **extra):
    data = {'version': 1, 'threshold': 5.0, 'files_scanned': 1,
            'coverage_complete': True, 'failed': False, 'functions': functions}
    data.update(extra)
    return data


class Render(unittest.TestCase):
    def test_counts_only_callables_above_the_threshold(self):
        text, violations = summary.render(report([function(5.0), function(5.5, 'G')]), 0, True)
        self.assertEqual(violations, 1)
        self.assertIn('| 1 | 2 | 1 | 5.00 | yes |', text)
        self.assertIn('N\\.C\\.G\\(\\)', text)
        self.assertNotIn('N\\.C\\.F\\(\\)', text)

    def test_lists_the_highest_ten_in_descending_order(self):
        functions = [function(10.0 + i, f'F{i}', line=i + 1) for i in range(12)]
        text, violations = summary.render(report(functions), 1, True)
        self.assertEqual(violations, 12)
        self.assertIn('(10 of 12)', text)
        rows = [line for line in text.splitlines() if line.startswith('| 2') or line.startswith('| 1')]
        scores = [float(row.split('|')[1]) for row in rows if '\\.' in row]
        self.assertEqual(scores, sorted(scores, reverse=True))
        self.assertEqual(scores[0], 21.0)
        self.assertEqual(len(scores), 10)

    def test_verdict_follows_the_exit_code(self):
        for status, verdict in ((0, 'passed'), (1, 'failed'), (2, 'error')):
            text, _ = summary.render(report([]), status, True)
            self.assertTrue(text.startswith(f'### dotnet-crap: {verdict}\n'), text)

    def test_baseline_counts_and_outcomes(self):
        data = report([function(9.0, baseline='new')],
                      baseline={'new': 1, 'worse': 0, 'unchanged': 2, 'improved': 0, 'resolved': 3})
        text, violations = summary.render(data, 1, True)
        self.assertIn('Baseline: 1 new, 0 worse, 2 unchanged, 0 improved, 3 resolved.', text)
        self.assertIn('\\(new\\)', text)
        self.assertEqual(violations, 1)

    def test_baseline_counts_only_new_and_worse_as_violations(self):
        data = report([function(9.0, 'A', baseline='new'), function(8.0, 'B', baseline='worse'),
                       function(7.0, 'C', baseline='unchanged'), function(6.0, 'D', baseline='improved')],
                      baseline={'new': 1, 'worse': 1, 'unchanged': 1, 'improved': 1, 'resolved': 0})
        text, violations = summary.render(data, 0, False)
        self.assertEqual(violations, 2)
        self.assertIn('(4 of 4)', text)
        self.assertIn('do not fail this step', text)
        accepted = report([function(7.0, baseline='unchanged')],
                          baseline={'new': 0, 'worse': 0, 'unchanged': 1, 'improved': 0, 'resolved': 0})
        text, violations = summary.render(accepted, 0, False)
        self.assertEqual(violations, 0)
        self.assertNotIn('do not fail this step', text)

    def test_ungated_note_only_with_violations(self):
        text, _ = summary.render(report([function(9.0)]), 0, False)
        self.assertIn('do not fail this step', text)
        text, _ = summary.render(report([function(9.0)]), 1, True)
        self.assertNotIn('do not fail this step', text)
        text, _ = summary.render(report([function(1.0)]), 0, False)
        self.assertNotIn('do not fail this step', text)

    def test_scores_accepted_into_a_baseline_are_not_violations(self):
        text, violations = summary.render(report([function(9.0)]), 0, False, True)
        self.assertEqual(violations, 0)
        self.assertIn('(1 of 1)', text)
        self.assertNotIn('do not fail this step', text)

    def test_missing_coverage_reads_none(self):
        text, _ = summary.render(report([function(9.0, coverage=None)]), 0, True)
        self.assertIn('| none |', text)


class Escape(unittest.TestCase):
    def test_markdown_html_and_mentions_cannot_form(self):
        hostile = '<img src=x onerror=alert(1)> | [link](http://evil) `code` @user *b* www.x.io\n# h'
        escaped = summary.escape(hostile)
        for raw in ('<', '>', '|', '[', ']', '(', '`', '*', '@', '\n'):
            stripped = escaped.replace('\\' + raw, '')
            self.assertNotIn(raw, stripped.replace('&lt;', '').replace('&gt;', ''), raw)
        self.assertIn('&lt;img', escaped)
        self.assertIn('www\\.x\\.io', escaped)
        self.assertIn('\\n', escaped)

    def test_plain_paths_stay_readable(self):
        self.assertEqual(summary.escape('src/Some Dir/Ä.cs'), 'src/Some Dir/Ä\\.cs')


class Main(unittest.TestCase):
    def run_script(self, data, gated='false', status='0', accepted='false'):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary)
            (path / 'r.json').write_text(json.dumps(data) if isinstance(data, dict) else data,
                                         encoding='utf-8')
            done = subprocess.run(
                [sys.executable, '-I', str(SCRIPT), str(path / 'r.json'), status, gated, accepted,
                 str(path / 'summary.md'), str(path / 'output')],
                capture_output=True, text=True, check=False)
            read = lambda name: (path / name).read_text(encoding='utf-8') if (path / name).exists() else ''
            return done, read('summary.md'), read('output')

    def test_writes_summary_output_and_ungated_warning(self):
        done, text, output = self.run_script(report([function(9.0, name='Évil|`x`')]))
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn('### dotnet-crap: passed', text)
        self.assertEqual(output, 'violations=1\n')
        self.assertEqual(done.stdout.count('::warning'), 1)
        self.assertIn('| N\\.C\\.Évil\\|\\`x\\`\\(\\) |', text)

    def test_a_scan_that_writes_a_baseline_reports_no_violations(self):
        done, _, output = self.run_script(report([function(9.0)]), accepted='true')
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual((done.stdout, output), ('', 'violations=0\n'))

    def test_gated_scan_prints_no_warning(self):
        done, _, output = self.run_script(report([function(9.0)]), gated='true', status='1')
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout, '')
        self.assertEqual(output, 'violations=1\n')

    def test_output_is_written_even_when_the_summary_cannot_be(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary)
            (path / 'r.json').write_text(json.dumps(report([function(9.0)])), encoding='utf-8')
            done = subprocess.run(
                [sys.executable, '-I', str(SCRIPT), str(path / 'r.json'), '0', 'true', 'false',
                 str(path / 'missing' / 'summary.md'), str(path / 'output')],
                capture_output=True, text=True, check=False)
            self.assertEqual(done.returncode, 4)
            self.assertEqual((path / 'output').read_text(encoding='utf-8'), 'violations=1\n')

    def test_malformed_report_exits_4_without_writing(self):
        done, text, output = self.run_script('{"version": 1}')
        self.assertEqual(done.returncode, 4)
        self.assertEqual((text, output), ('', ''))


if __name__ == '__main__':
    unittest.main()
