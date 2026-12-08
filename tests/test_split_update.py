"""Offline checks only: no installed files, services or profiles are changed."""
import importlib.util
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('update_new', Path(__file__).resolve().parents[1] / 'scripts/deploy/update_new.py')
update = importlib.util.module_from_spec(spec)
spec.loader.exec_module(update)


class SplitUpdateTests(unittest.TestCase):
    def test_partial_inline_policy_compiles_all_six_including_empty_groups(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            policy = root / 'split.json'
            policy.write_text(json.dumps({'dns': {}, 'route': {'rule_set': [
                {'type': 'inline', 'tag': 'user-direct-domain',
                 'rules': [{'domain_suffix': ['example.invalid']}]}
            ]}}))
            update.compile_policy(policy, root / 'compiled')
            self.assertEqual(len(list((root / 'compiled').glob('*.srs'))), 6)
            policy.write_text('{"outbounds":[],"route":{},"dns":{}}')
            with self.assertRaises(ValueError):
                update.compile_policy(policy, root / 'rejected')

    def test_both_binaries_are_updated_and_failure_prevents_restart(self):
        with patch.object(update.subprocess, 'run') as run:
            update.install_update(Path('/synthetic/binary'))
            args = [call.args[0] for call in run.call_args_list]
            self.assertEqual(args[0][-1], update.CLIENT)
            self.assertEqual(args[1][-1], '/usr/local/bin/snow-client')
            self.assertEqual(args[2][-2:], ['restart', 'snow-clientd.service'])
            self.assertEqual(args[3], [update.CLIENT, 'split', 'on'])
        with patch.object(update.subprocess, 'run', side_effect=subprocess.CalledProcessError(1, 'synthetic')) as run:
            with self.assertRaises(subprocess.CalledProcessError):
                update.install_update(Path('/synthetic/binary'))
            self.assertEqual(run.call_count, 1)


if __name__ == '__main__':
    unittest.main()
