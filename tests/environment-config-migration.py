#!/usr/bin/env python3
"""Focused staging safety fixtures; no user config, provider, daemon or credentials."""
import copy
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
HELPER = ROOT / 'scripts/migrate-environment-config.py'
spec = importlib.util.spec_from_file_location('migration', HELPER)
migration = importlib.util.module_from_spec(spec)
spec.loader.exec_module(migration)


class Migration(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.ordinary = self.root / 'ordinary'
        self.wizard = self.root / 'wizard'
        for directory in (self.ordinary, self.wizard):
            directory.mkdir()
            (directory / 'old.yaml').write_text('opaque YAML original; TOKEN_SENTINEL_not_for_export\n')
            (directory / 'preferences.yaml').write_text('{}\n')
            (directory / 'auth').mkdir()
            (directory / 'auth' / 'tokens').write_text('CREDENTIAL_BYTES_NOT_FOR_EXPORT')
        self.registry = self.root / 'runtimes.yaml'
        self.registry.write_text('default: ordinary\n')
        self.plan = {'version': 1,
                     'registry': {'source': str(self.registry),
                                  'stage_directory': str(self.root / 'registry-stage'),
                                  'default': 'ordinary'},
                     'environments': []}
        for name, directory in [('ordinary', self.ordinary), ('wizard', self.wizard)]:
            self.plan['environments'].append({
                'name': name, 'source': str(directory / 'old.yaml'),
                'stage_directory': str(directory / 'environment-stage'),
                'launcher': '/usr/local/bin/mrc-' + ('cli' if name == 'ordinary' else 'wizard'),
                'paths': {'config': str(directory),
                          'runtime_profile_dir': str(directory / 'runtimes'),
                          'tool_profile_dir': str(directory / 'tools'),
                          'cli_preferences': str(directory / 'preferences.yaml')},
                'resources': {'auth': {'directory': str(directory / 'auth')},
                              'state': {'database_path': str(directory / 'retained.sqlite')}}})

    def run_helper(self, stage=False, success=True):
        plan_path = self.root / 'plan.json'
        plan_path.write_text(json.dumps(self.plan))
        cmd = [sys.executable, str(HELPER), str(plan_path)]
        if stage:
            cmd.append('--stage')
        result = subprocess.run(cmd, capture_output=True, text=True)
        self.assertEqual(result.returncode == 0, success, result.stderr)
        return result

    def test_preview_stage_repeat_manifest_and_originals_retained(self):
        before = {p: p.read_bytes() for p in self.root.rglob('*') if p.is_file()}
        preview = self.run_helper()
        self.assertFalse((self.root / 'registry-stage').exists())
        self.assertEqual(json.loads(preview.stdout)['mode'], 'preview')
        result = json.loads(self.run_helper(stage=True).stdout)
        self.assertEqual(len(result['new_files']), 4)
        registry = json.loads(Path(result['registry']).read_text())
        self.assertEqual(registry['default'], 'ordinary')
        for name, entry in registry['environments'].items():
            document = json.loads(Path(entry['config']).read_text())
            self.assertEqual(document['source_identity'], str(self.root / name / 'old.yaml'))
            self.assertEqual(document['resources']['state']['database_path'],
                             str(self.root / name / 'retained.sqlite'))
        manifest = json.loads((self.root / 'registry-stage/BACKUP-MANIFEST.json').read_text())
        for item in manifest['originals']:
            original = Path(item['path'])
            self.assertEqual(hashlib.sha256(original.read_bytes()).hexdigest(), item['sha256'])
            self.assertEqual(original.stat().st_mode & 0o777, item['mode'])
        times = {p: p.stat().st_mtime_ns for p in map(Path, result['new_files'])}
        self.assertEqual(json.loads(self.run_helper(stage=True).stdout)['new_files'], [])
        self.assertEqual(times, {p: p.stat().st_mtime_ns for p in times})
        for p, data in before.items():
            self.assertEqual(p.read_bytes(), data)
        for p in map(Path, result['new_files']):
            self.assertEqual(p.stat().st_mode & 0o777, 0o600)
            self.assertNotIn(b'TOKEN_SENTINEL', p.read_bytes())
            self.assertNotIn(b'CREDENTIAL_BYTES', p.read_bytes())
        self.assertFalse(any(p.name == 'retained.sqlite' for p in self.root.rglob('*')))

    def test_conflict_preflight_writes_nothing_else(self):
        stage = self.wizard / 'environment-stage'
        stage.mkdir(mode=0o700)
        (stage / 'config.yaml').write_text('user content')
        self.run_helper(stage=True, success=False)
        self.assertFalse((self.ordinary / 'environment-stage').exists())
        self.assertFalse((self.root / 'registry-stage').exists())
        self.assertEqual((stage / 'config.yaml').read_text(), 'user content')

    def test_stable_symlink_spelling_and_dangling_rejection(self):
        alias = self.ordinary / 'alias.yaml'
        alias.symlink_to('old.yaml')
        self.plan['environments'][0]['source'] = str(alias)
        self.run_helper(stage=True)
        doc = json.loads((self.ordinary / 'environment-stage/config.yaml').read_text())
        self.assertEqual(doc['source_identity'], str(alias))
        manifest = json.loads((self.root / 'registry-stage/BACKUP-MANIFEST.json').read_text())
        entry = next(x for x in manifest['originals'] if x['path'] == str(alias))
        self.assertEqual(entry['symlink_target'], 'old.yaml')
        alias.unlink()
        alias.symlink_to('missing')
        self.run_helper(stage=True, success=False)

    def test_changed_original_prevents_repeat_and_is_never_overwritten(self):
        self.run_helper(stage=True)
        self.registry.write_text('changed original\n')
        self.run_helper(stage=True, success=False)
        self.assertEqual(self.registry.read_text(), 'changed original\n')

    def test_path_scope_default_and_secret_content_errors(self):
        cases = []
        bad = copy.deepcopy(self.plan); bad['registry']['default'] = 'missing'; cases.append(bad)
        bad = copy.deepcopy(self.plan); bad['environments'][0]['paths']['config'] = 'relative'; cases.append(bad)
        bad = copy.deepcopy(self.plan); bad['environments'][0]['resources']['auth']['token'] = 'secret'; cases.append(bad)
        bad = copy.deepcopy(self.plan); bad['environments'][0]['stage_directory'] = str(self.wizard / 'elsewhere'); cases.append(bad)
        bad = copy.deepcopy(self.plan); bad['environments'][0]['paths']['config'] = str(self.root / 'registry-stage'); bad['environments'][0]['paths'].pop('cli_preferences'); cases.append(bad)
        bad = copy.deepcopy(self.plan); bad['environments'][0]['token'] = 'secret'; cases.append(bad)
        for plan in cases:
            with self.subTest(plan=plan):
                with self.assertRaises((ValueError, OSError)):
                    migration.prepare(plan)
        self.assertFalse((self.root / 'registry-stage').exists())

    def test_stage_cannot_occupy_retained_profile_directories(self):
        for field in ('runtime_profile_dir', 'tool_profile_dir'):
            plan = copy.deepcopy(self.plan)
            plan['environments'][0]['paths'][field] = plan['environments'][0]['stage_directory']
            with self.assertRaisesRegex(ValueError, 'retained profile directory'):
                migration.prepare(plan)
        self.assertFalse((self.ordinary / 'environment-stage').exists())
        self.assertFalse((self.root / 'registry-stage').exists())

    def test_output_symlink_cannot_overwrite_target(self):
        stage = self.ordinary / 'environment-stage'
        stage.mkdir(mode=0o700)
        output = stage / 'config.yaml'
        output.symlink_to(self.registry)
        self.run_helper(stage=True, success=False)
        self.assertEqual(self.registry.read_text(), 'default: ordinary\n')


if __name__ == '__main__':
    unittest.main()
