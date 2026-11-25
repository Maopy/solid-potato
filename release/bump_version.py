#!/usr/bin/env python3
"""Bump release version across all manifests and scaffold release notes."""
import argparse
import json
from pathlib import Path
import re
import sys

SEMVER = re.compile(r'^(\d+)\.(\d+)\.(\d+)$')


def parse_version(text):
    match = SEMVER.fullmatch(text.strip())
    if not match:
        raise ValueError(f'Invalid semantic version: {text!r} (expected X.Y.Z)')
    return tuple(int(part) for part in match.groups())


def read_current_version(repo):
    cargo = (repo / 'Cargo.toml').read_text(encoding='utf-8')
    match = re.search(r'^version\s*=\s*"([^"]+)"', cargo, re.M)
    if not match:
        raise RuntimeError('Could not find package version in Cargo.toml')
    return match.group(1)


def replace_cargo_version(path, new_version, dry_run=False):
    text = path.read_text(encoding='utf-8')
    updated, count = re.subn(
        r'^(version\s*=\s*)"[^"]+"',
        rf'\g<1>"{new_version}"',
        text,
        count=1,
        flags=re.M,
    )
    if count != 1:
        raise RuntimeError(f'Could not update version in {path}')
    if not dry_run and updated != text:
        path.write_text(updated, encoding='utf-8')
    return updated != text


def replace_tauri_conf_version(path, new_version, dry_run=False):
    text = path.read_text(encoding='utf-8')
    data = json.loads(text)
    if data.get('version') == new_version:
        return False
    updated, count = re.subn(
        r'("version"\s*:\s*)"[^"]+"',
        rf'\g<1>"{new_version}"',
        text,
        count=1,
    )
    if count != 1:
        raise RuntimeError(f'Could not update version in {path}')
    json.loads(updated)  # Validate JSON stays well-formed.
    if not dry_run:
        path.write_text(updated, encoding='utf-8')
    return True


def scaffold_release_notes(repo, new_version, dry_run=False):
    notes_dir = repo / 'docs' / 'releases'
    notes_path = notes_dir / f'moderation-release-{new_version}.md'
    legacy_path = repo / 'docs' / f'moderation-release-{new_version}.md'
    if notes_path.exists() or legacy_path.exists():
        return notes_path if notes_path.exists() else legacy_path, False
    template = (
        f'# 直播助手 v{new_version} 发布说明\n\n'
        '## 本次更新\n\n'
        '- 待补充。\n\n'
        '## 升级说明\n\n'
        '- 本地打包会自动继承上一版本的 `config` 目录，保留已有配置。\n'
    )
    if not dry_run:
        notes_dir.mkdir(parents=True, exist_ok=True)
        notes_path.write_text(template, encoding='utf-8')
    return notes_path, True


def bump_version(repo, new_version, dry_run=False, allow_same=False):
    current = read_current_version(repo)
    new_tuple = parse_version(new_version)
    cur_tuple = parse_version(current)
    if not allow_same and new_tuple <= cur_tuple:
        raise ValueError(
            f'New version {new_version} must be greater than current version {current} '
            '(never overwrite an existing release version)'
        )

    changed = []
    cargo_files = [
        repo / 'Cargo.toml',
        repo / 'crates' / 'live-archive-tauri' / 'Cargo.toml',
        repo / 'crates' / 'live-archive-gui' / 'Cargo.toml',
    ]
    for path in cargo_files:
        if path.is_file() and replace_cargo_version(path, new_version, dry_run=dry_run):
            changed.append(path)

    tauri_conf = repo / 'crates' / 'live-archive-tauri' / 'tauri.conf.json'
    if tauri_conf.is_file() and replace_tauri_conf_version(tauri_conf, new_version, dry_run=dry_run):
        changed.append(tauri_conf)

    notes_path, created = scaffold_release_notes(repo, new_version, dry_run=dry_run)
    if created:
        changed.append(notes_path)

    return current, changed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('version', help='New semantic version (e.g. 0.5.29)')
    parser.add_argument('--dry-run', action='store_true', help='Preview changes without writing files')
    parser.add_argument('--allow-same', action='store_true', help='Allow keeping the same version')
    args = parser.parse_args()

    repo = Path(__file__).resolve().parent.parent
    try:
        current, changed = bump_version(repo, args.version, dry_run=args.dry_run, allow_same=args.allow_same)
    except (ValueError, RuntimeError) as error:
        print(f'Error: {error}', file=sys.stderr)
        raise SystemExit(1)

    prefix = '[dry-run] ' if args.dry_run else ''
    print(f'{prefix}Version: {current} -> {args.version}')
    for path in changed:
        print(f'{prefix}  updated: {path.relative_to(repo).as_posix()}')
    if not args.dry_run:
        print('Next steps: update release notes, sync Cargo.lock via cargo check/build, then run release/package.py.')


if __name__ == '__main__':
    main()
