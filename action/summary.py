"""Summarize the action's JSON report (see action/scan.sh).

Appends a Markdown job summary to SUMMARY_FILE (when it is not empty), writes
`violations=N` to OUTPUT_FILE (when it is not empty), and prints a warning
workflow command when callables exceed the threshold but the scan was not run
with --fail-on-score, so the step cannot fail on them.

File paths and callable names come from the scanned code, which a pull request
controls, so every value placed in the summary is escaped for Markdown and
HTML. Only counts reach the workflow command.

Usage: python3 -I summary.py REPORT EXIT_CODE GATED ACCEPTED SUMMARY_FILE OUTPUT_FILE
GATED is `true` when the arguments contained --fail-on-score. ACCEPTED is `true`
when they contained --write-baseline: that scan accepts every score, so none
would fail the gate.
"""
import json
import sys

TOP = 10
# Markdown punctuation is backslash-escaped (GitHub Flavored Markdown defines
# the escape for every ASCII punctuation character); `.`, `:` and `@` are
# included so no autolink or mention can form. `&`, `<` and `>` become
# entities so no HTML can form.
PUNCTUATION = set('\\`*_{}[]()#+-.!|~:@$')
ENTITIES = {'&': '&amp;', '<': '&lt;', '>': '&gt;'}


def escape(text):
    out = []
    for char in str(text):
        if char in ENTITIES:
            out.append(ENTITIES[char])
        elif char in PUNCTUATION:
            out.append('\\' + char)
        elif char.isprintable():
            out.append(char)
        else:
            out.append(char.encode('unicode_escape').decode('ascii'))
    return ''.join(out)


def coverage_text(value):
    return 'none' if value is None else f'{value * 100:.0f}%'


def number(value):
    return f'{value:.2f}'


def render(report, status, gated, accepted=False):
    threshold = report['threshold']
    functions = report['functions']
    failing = sorted((f for f in functions if f['crap'] > threshold),
                     key=lambda f: (-f['crap'], f['file'], f['line']))
    # With a baseline, --fail-on-score fails only on new or worse callables;
    # unchanged and improved ones are accepted debt.
    has_baseline = isinstance(report.get('baseline'), dict)
    gating = [] if accepted else [
        f for f in failing if not has_baseline or f.get('baseline') in ('new', 'worse')]
    if status == 0:
        verdict = 'passed'
    elif status == 1:
        verdict = 'failed'
    else:
        verdict = 'error'
    lines = [f'### dotnet-crap: {verdict}', '']
    lines += ['| Files scanned | Callables reported | Above threshold | Threshold | Coverage complete |',
              '| ---: | ---: | ---: | ---: | :---: |',
              f"| {report['files_scanned']} | {len(functions)} | {len(failing)} | "
              f"{number(threshold)} | {'yes' if report['coverage_complete'] else 'no'} |", '']
    baseline = report.get('baseline')
    if isinstance(baseline, dict):
        counts = ', '.join(f'{baseline.get(k, 0)} {k}'
                           for k in ('new', 'worse', 'unchanged', 'improved', 'resolved'))
        lines += [f'Baseline: {counts}.', '']
    if failing:
        shown = failing[:TOP]
        lines += [f'Highest CRAP scores above the threshold ({len(shown)} of {len(failing)}):', '',
                  '| CRAP | Complexity | Coverage | Callable | Location |',
                  '| ---: | ---: | ---: | --- | --- |']
        for f in shown:
            name = f.get('signature') or f['name']
            if f.get('scope'):
                name = f"{f['scope']}.{name}"
            outcome = f" ({f['baseline']})" if f.get('baseline') else ''
            lines.append(f"| {number(f['crap'])} | {f['complexity']} | {coverage_text(f['coverage'])} | "
                         f"{escape(name)}{escape(outcome)} | {escape(f['file'])}:{f['line']} |")
        lines.append('')
        if gating and not gated:
            lines += ['Score violations do not fail this step. Add `--fail-on-score` to the '
                      '`args` input to gate on them.', '']
    return '\n'.join(lines) + '\n', len(gating)


def main(argv):
    report_path, status, gated, accepted, summary_file, output_file = argv[1:7]
    with open(report_path, encoding='utf-8') as handle:
        report = json.load(handle)
    text, violations = render(report, int(status), gated == 'true', accepted == 'true')
    # The output is written first, so a failed summary append cannot drop it.
    if output_file:
        with open(output_file, 'a', encoding='utf-8') as handle:
            handle.write(f'violations={violations}\n')
    if summary_file:
        with open(summary_file, 'a', encoding='utf-8') as handle:
            handle.write(text)
    if violations and gated != 'true':
        print(f'::warning title=dotnet-crap::{violations} callable(s) would fail the CRAP gate, '
              'but the scan ran without --fail-on-score, so this step does not fail on them')
    return 0


if __name__ == '__main__':
    try:
        sys.exit(main(sys.argv))
    except (OSError, ValueError, KeyError, TypeError, IndexError) as error:
        print(f'could not summarize the report: {type(error).__name__}', file=sys.stderr)
        sys.exit(4)
