#!/usr/bin/env python3
"""Update an existing Snow installation; compile public portable split if needed."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

GROUPS = ('block', 'proxy', 'direct')
KINDS = ('domain', 'ip')
NAMES = tuple(group + '-' + kind for group in GROUPS for kind in KINDS)
RULE_DIR = Path('/var/lib/mega-vpn-rules')
CLIENT = '/usr/local/lib/snow-client/snow-client'


def compile_policy(source, destination):
    # This accepts the portable public policy, never a working engine config.
    with source.open('rb') as stream:
        raw = stream.read(16 * 1024 * 1024 + 1)
    if len(raw) > 16 * 1024 * 1024:
        raise ValueError('Portable policy is too large')
    policy = json.loads(raw)
    if not isinstance(policy, dict) or set(policy) != {'dns', 'route'}:
        raise ValueError('Expected portable DNS/route policy, not an engine configuration')
    sets = policy['route']['rule_set']
    if not isinstance(sets, list) or not sets:
        raise ValueError('Portable policy has no rule sets')
    rules = {name: [] for name in NAMES}
    seen = set()
    for entry in sets:
        if not isinstance(entry, dict) or set(entry) != {'type', 'tag', 'rules'}:
            raise ValueError('Expected inline policy rule sets')
        tag = entry['tag']
        if entry['type'] != 'inline' or tag not in {'user-' + n for n in NAMES} or tag in seen:
            raise ValueError('Unsupported or duplicate policy tag')
        if not isinstance(entry['rules'], list):
            raise ValueError('Expected headless rule list')
        seen.add(tag)
        rules[tag[5:]] = entry['rules']
    destination.mkdir(parents=True, exist_ok=True)
    for name in NAMES:
        source_json = destination / (name + '.json')
        source_json.write_text(json.dumps({'version': 3, 'rules': rules[name]}))
        try:
            subprocess.run(['/usr/bin/sing-box', 'rule-set', 'compile', str(source_json),
                            '-o', str(destination / (name + '.srs'))], check=True,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        finally:
            source_json.unlink(missing_ok=True)


def install_update(binary, rules=None):
    # The caller runs this as the owner. Every failure stops subsequent actions.
    def sudo(*args):
        subprocess.run(['/usr/bin/sudo', '--', *map(str, args)], check=True)
    if rules is not None:
        # Preserve the legacy updater's directory ownership for possible restore.
        sudo('/usr/bin/install', '-d', '-o', 'sing-box', '-g', 'sing-box', '-m', '0755', RULE_DIR)
        for name in NAMES:
            sudo('/usr/bin/install', '-m', '0644', rules / (name + '.srs'), RULE_DIR / (name + '.srs'))
    # install::install writes TWO binaries, not a symlink. Update both entry points.
    for target in [CLIENT, '/usr/local/bin/snow-client']:
        sudo('/usr/bin/install', '-m', '0755', binary, target)
    sudo('/usr/bin/systemctl', 'restart', 'snow-clientd.service')
    subprocess.run([CLIENT, 'split', 'on'], check=True)
    subprocess.run([CLIENT, 'connect'], check=True)


def main():
    repo = Path(__file__).resolve().parents[2]
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--policy', type=Path, default=repo.parent / 'Mega_vpn/config/split.json')
    parser.add_argument('--prepare-only', type=Path, help='Compile rules here; no sudo, build or services')
    args = parser.parse_args()
    if os.geteuid() == 0:
        parser.error('Run as the regular owner; sudo is requested only for installation')
    if args.prepare_only is not None:
        compile_policy(args.policy, args.prepare_only)
        print('Шесть SRS-файлов подготовлены; службы не изменены.')
        return
    subprocess.run(['cargo', 'build', '--locked', '--release'], cwd=repo, check=True)
    binary = repo / 'target/release/snow-client'
    with tempfile.TemporaryDirectory(prefix='snow-split-update-') as temporary:
        rules = None
        if not all((RULE_DIR / (name + '.srs')).is_file() for name in NAMES):
            if any((RULE_DIR / (name + '.srs')).exists() for name in NAMES):
                raise ValueError('Partial existing SRS policy; refusing to overwrite it')
            rules = Path(temporary)
            compile_policy(args.policy, rules)
            print('Правила подготовлены из portable split; ключи не читались.', flush=True)
        install_update(binary, rules)


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        # Never include source content or compiler stderr in diagnostics.
        raise SystemExit('Обновление не завершено: ' + type(error).__name__ +
                         '. Последующие действия остановлены; профили не удалялись.')
