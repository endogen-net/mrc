#!/usr/bin/env python3
"""Cheap source-layout checks; no builds, imports of test programs or live work."""
import ast
import json
import os
from pathlib import Path
import re
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]
SKIP = {'target', 'build', '.git', '__pycache__', '.venv', 'node_modules'}


def files(directory):
    for base, directories, names in os.walk(directory):
        directories[:] = sorted(d for d in directories if d not in SKIP)
        for name in sorted(names):
            yield Path(base) / name


class TestLayout(unittest.TestCase):
    def test_external_component_tests_are_centralized(self):
        for path in files(ROOT / 'components'):
            relative = path.relative_to(ROOT / 'components')
            self.assertNotIn('tests', relative.parts, str(relative))
            self.assertNotIn('examples', relative.parts, str(relative))
            self.assertNotIn('scenarios', relative.parts, str(relative))

    def test_explicit_cargo_test_targets_exist_in_root_tests(self):
        count = 0
        for path in files(ROOT / 'components'):
            if path.name != 'Cargo.toml':
                continue
            document = tomllib.loads(path.read_text())
            for target in document.get('test', []):
                source = (path.parent / target['path']).resolve()
                self.assertTrue(source.is_file(), str(source))
                self.assertTrue(source.is_relative_to(ROOT / 'tests'), str(source))
                count += 1
        self.assertGreater(count, 0, 'No integration tests registered')

    def test_literal_rust_resources_and_helper_modules_exist(self):
        pattern = re.compile(r'(?:include_(?:str|bytes)!\s*\(\s*|#\[path\s*=\s*)"([^"]+)"')
        for directory in ('components', 'tests'):
            for path in files(ROOT / directory):
                if path.suffix != '.rs':
                    continue
                for match in pattern.finditer(path.read_text()):
                    source = (path.parent / match[1]).resolve()
                    self.assertTrue(source.is_file(), f'{path.relative_to(ROOT)}: {match[1]}')

    def test_external_data_is_local_to_fixtures_and_json_parses(self):
        for path in files(ROOT / 'tests'):
            if path.suffix not in ('.json', '.pem'):
                continue
            relative = path.relative_to(ROOT / 'tests')
            self.assertEqual(relative.parts[0], 'components', str(relative))
            self.assertEqual(relative.parts[2], 'fixtures', str(relative))
            if path.suffix == '.json':
                json.loads(path.read_text())

    def test_python_sources_parse_without_executing_them(self):
        for path in files(ROOT / 'tests'):
            if path.suffix == '.py':
                ast.parse(path.read_text(), filename=str(path))

    def test_no_generated_evidence_in_source_collection(self):
        for path in files(ROOT / 'tests'):
            self.assertNotEqual(path.suffix, '.log', str(path))
        self.assertFalse((ROOT / 'tests/verification').exists())

    def test_cross_group_helper_locations(self):
        # These are deliberate source dependencies, not copies or fallback paths.
        for relative in (
            'tests/support/reports.rs',
            'tests/support/error_isolation.rs',
            'tests/integration/runtime/runtime-gate.py',
            'tests/components/model-simulator/fixtures/tool-round-trip.json',
        ):
            self.assertTrue((ROOT / relative).is_file(), relative)


if __name__ == '__main__':
    unittest.main()
