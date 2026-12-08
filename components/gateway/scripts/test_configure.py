"""Focused, private-directory checks for Gateway's phrase-only setup helper."""
import json
import pathlib
import stat
import subprocess
import sys
import tempfile
import unittest

HELPER = pathlib.Path(__file__).with_name('configure.py')
PHRASE = '  test phrase — preserve spaces  '


class ConfigureTests(unittest.TestCase):
    def run_helper(self, destination, phrase, *extra):
        command = [sys.executable, str(HELPER), '--directory', str(destination),
                   '--phrase-stdin']
        command.extend(['--route', 'host=/unused/host.sock',
                        '--route', 'invoke=/unused/gate.sock'])
        command.extend(extra)
        return subprocess.run(command, input=phrase, capture_output=True, timeout=10)

    def test_private_files_exact_phrase_and_no_profile_or_certificate(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp) / 'gateway'
            result = self.run_helper(directory, (PHRASE + '\r\n').encode())
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertNotIn(PHRASE.encode(), result.stdout + result.stderr)
            self.assertEqual({p.name for p in directory.iterdir()}, {'gateway.json', 'key-phrase'})
            self.assertEqual(stat.S_IMODE(directory.stat().st_mode), 0o700)
            for path in directory.iterdir():
                self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
            self.assertEqual((directory / 'key-phrase').read_text(), PHRASE + '\n')
            config = json.loads((directory / 'gateway.json').read_text())
            self.assertEqual(config['key_phrase_file'], str(directory / 'key-phrase'))
            self.assertEqual(config['bind'], '127.0.0.1:17340')
            self.assertEqual(set(config), {'bind', 'key_phrase_file', 'routes', 'output_replay'})
            self.assertIs(config['output_replay'], False)
            self.assertEqual(config['routes'], {'host': '/unused/host.sock',
                                                'invoke': '/unused/gate.sock'})

    def test_explicit_output_replay_opt_in(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp) / 'gateway'
            result = self.run_helper(directory, PHRASE.encode(), '--output-replay')
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIs(json.loads((directory / 'gateway.json').read_text())['output_replay'], True)

    def test_refuses_existing_directory_without_overwrite(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp) / 'gateway'
            self.assertEqual(self.run_helper(directory, PHRASE.encode()).returncode, 0)
            before = {p.name: p.read_bytes() for p in directory.iterdir()}
            result = self.run_helper(directory, b'a different valid test phrase')
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual({p.name: p.read_bytes() for p in directory.iterdir()}, before)

    def test_rejects_invalid_routes_before_creating_files(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp) / 'gateway'
            for route in ('host=/x', 'bad/name=/x', 'native=relative', 'native=/' + 'x' * 107):
                command = [sys.executable, str(HELPER), '--directory', str(directory),
                           '--phrase-stdin', '--route', 'host=/unused/host.sock', '--route', route]
                result = subprocess.run(command, input=PHRASE.encode(), capture_output=True, timeout=10)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(directory.exists())
                self.assertNotIn(PHRASE.encode(), result.stdout + result.stderr)

    def test_rejects_invalid_phrases_before_creating_files(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = pathlib.Path(temp) / 'gateway'
            for phrase in (b'short', b'x' * 1025, b'\xff' * 16,
                           b'long enough but\nwith a second line', b'\x00' * 16):
                with self.subTest(phrase_length=len(phrase)):
                    result = self.run_helper(directory, phrase)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertFalse(directory.exists())


if __name__ == '__main__':
    unittest.main()
