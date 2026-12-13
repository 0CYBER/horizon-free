# Parity fuzz corpus

Input-only scenarios promoted from `tools/parity_fuzz.py` reports.

Each `.json` file holds a single-element list containing only the scenario input (`family`, `seed`, `steps`, and optionally `player_at`) in the shape `--replay` reads. No rendered commands, vanilla outputs, differences, or logs are stored here.

- Promote still-reproducing findings from a report:
  `python3 tools/parity_fuzz.py --promote .local/parity-fuzz/report.json`
- Replay the corpus report-only (prints signatures, exits nonzero on divergence, does not shrink or write `found.json`/`report.json`):
  `python3 tools/parity_fuzz.py --corpus`
- Replay one case with full shrinking/reporting:
  `python3 tools/parity_fuzz.py --replay tools/fuzz_corpus/<case>.json`
