#!/usr/bin/env python3
"""Package the built CLI, inheriting the previous local release's config."""
from pathlib import Path
import argparse
import hashlib
import platform
import re
import shutil
import subprocess
import tarfile
import tempfile
import zipfile

RELEASE_NAME = re.compile(r'live-archive-moderation-(\d+)\.(\d+)\.(\d+)-(macos|windows|linux)-(arm64|x64)')
CONFIGS = ['douyin.yml', 'wechat.yml', 'wechat-observe.yml', 'douyin-auto.yml',
           'wechat-auto.yml', 'controller.yml', 'douyin-second.yml',
           'gift-wording.example.yml', 'nickname-mapping.yml', 'timed-messages.example.yml', 'keyword-replies.example.yml', 'recording.example.yml', 'likes.example.yml', 'unified.yml']
SCRIPTS = ['run-douyin.sh', 'run-wechat.sh', 'run-douyin-auto.sh',
           'run-wechat-auto.sh', 'run-controller.sh', 'run.sh', '启动场控.command']


def previous_config(dist, version, target=None):
    """Pick the latest older semantic version, never an unrelated/future folder."""
    current = tuple(map(int, version.split('.')))
    if not dist.is_dir():
        return None
    candidates = []
    for directory in dist.iterdir():
        match = RELEASE_NAME.fullmatch(directory.name)
        if match and directory.is_dir() and (directory / 'config').is_dir():
            if target and '-'.join(match.groups()[3:]) != target:
                continue
            candidate = tuple(map(int, match.groups()[:3]))
            if candidate < current:
                candidates.append((candidate, directory / 'config'))
    return max(candidates, key=lambda item: (item[0], str(item[1])))[1] if candidates else None


def inherit_config(source, output, validator, keep_backup=False):
    """Stage and validate first; preserve every previous config file and value."""
    target = output / 'config'
    with tempfile.TemporaryDirectory(prefix='.config-inherit-', dir=output) as temporary:
        # Keep the stage at the same depth as config, for relative file paths.
        staged = Path(temporary)
        shutil.copytree(target, staged, dirs_exist_ok=True, symlinks=True)
        shutil.copytree(source, staged, dirs_exist_ok=True, symlinks=True)
        validator(staged)
        backup = output / 'config.before-inherit'
        index = 1
        while backup.exists():
            backup = output / f'config.before-inherit.{index}'
            index += 1
        target.rename(backup)
        try:
            staged.rename(target)
        except BaseException:
            backup.rename(target)
            raise
        if not keep_backup:
            shutil.rmtree(backup)
    return backup if keep_backup else None


def inherit_local_asr(source, output):
    """Keep the previous release's local ASR selection outside the archive."""
    if source is None or (output / 'asr.dev.json').exists():
        return
    previous = source.parent / 'asr.dev.json'
    if previous.is_file():
        shutil.copy2(previous, output / 'asr.dev.json')


def migrate_unified(directory):
    """Enable the new Douyin transport only when the old config has no preference."""
    path = directory / "unified.yml"
    if path.exists() and not re.search(r"^douyin_userscript\s*:", path.read_text(encoding='utf-8'), re.M):
        with path.open("a", encoding="utf-8") as stream:
            stream.write("\n# 抖音用户脚本接入；视频号继续使用代理。\ndouyin_userscript:\n  enabled: true\n  port: 2025\n  key_file: ../../.live-archive-userscript-key\n")


def migrate_shared_unified_directory(directory):
    """Switch only the old shipped default; preserve custom data directories."""
    path = directory / 'unified.yml'
    if path.exists():
        text = path.read_text(encoding='utf-8')
        updated = re.sub(r'^(directory:\s*)["\']?\.\./data/unified["\']?(\s*(?:#.*)?)$',
                         r"\1'@user-data'\2", text, count=1, flags=re.M)
        if updated != text:
            path.write_text(updated, encoding='utf-8')


def migrate_recording(directory):
    """Expose the external default without overwriting any recording preference."""
    example = directory / 'recording.example.yml'
    if example.exists():
        text = example.read_text(encoding='utf-8').replace('  # output_dir: ../data/recordings', '  # 默认系统下载文件夹/直播录屏；自定义请填写绝对路径。\n  # output_dir: /Volumes/Media/直播录屏')
        example.write_text(text, encoding='utf-8')
    for name in ['unified.yml', 'controller.yml']:
        path = directory / name
        if path.exists() and not re.search(r'^recording\s*:', path.read_text(encoding='utf-8'), re.M):
            with path.open('a', encoding='utf-8') as stream:
                stream.write('\n# 录屏默认保存到系统下载文件夹/直播录屏；自定义请填写绝对路径。\nrecording:\n  output_dir: null\n')


def migrate_likes(directory):
    """Expose requested presets only when the room has no existing preference."""
    for name, mode in [('douyin-auto.yml', 'clock'), ('wechat-auto.yml', 'continuous')]:
        path = directory / name
        if path.exists() and not re.search(r'^likes\s*:', path.read_text(encoding='utf-8'), re.M):
            with path.open('a', encoding='utf-8') as stream:
                stream.write('\n# 点赞独立于场控和录制；页面加载后默认关闭，在面板手动开启。\n'
                             f'likes:\n  enabled: true\n  mode: {mode}\n  interval_ms: 100\n'
                             '  every_minutes: 10\n  batch_count: 200\n'
                             '  missed: catch_up_once\n  target_selector: null\n')


def migrate_wechat_recipient(directory):
    """Empty legacy templates can bind the native page identity without a fake ID."""
    for name in ['wechat.yml', 'wechat-auto.yml']:
        path = directory / name
        if not path.exists():
            continue
        text = path.read_text(encoding='utf-8')
        if re.search(r'^  recipient_from_page:', text, re.M):
            continue
        if re.search(r"^  recipient_user_id: *(?:''|\"\") *(?:#.*)?$", text, re.M):
            text = re.sub(r'^(candidate_preview:[ \t]*\n)',
                          r'\1  recipient_from_page: true\n', text, count=1, flags=re.M)
            text = text.replace('必须填写本地核对过的礼物接收目标 ID；空值会在启动前拒绝。',
                                '留空时从当前直播页绑定主播身份；未识别时暂停礼物感谢，仍可录屏。')
            path.write_text(text, encoding='utf-8')


def validate_configs(binary, directory):
    if binary and Path(binary).is_file():
        subprocess.run([binary, 'moderation', 'migrate-configs', '--directory', directory], check=True)
    else:
        migrate_unified(directory)
        migrate_recording(directory)
        migrate_likes(directory)
        migrate_wechat_recipient(directory)
    for overlay in directory.glob('*.room-overrides.json'):
        name = overlay.name.removesuffix('.room-overrides.json')
        config = directory / (name + '.yml')
        if not config.is_file():
            raise RuntimeError(f'Cannot migrate room settings without {config.name}')
        subprocess.run([binary, 'moderation', 'migrate-room-overrides', '--config', config], check=True)
    example = directory / 'timed-messages.example.yml'
    if example.exists():
        text = example.read_text(encoding='utf-8')
        if not re.search(r'^  min_comments\s*:', text, re.M):
            text = re.sub(r'^(timed_messages:\s*\n)', r'\1  # 时间与评论条数同时满足才发；0 保持只按时间，按需改为 5 等数值。\n  min_comments: 0\n', text, count=1, flags=re.M)
            example.write_text(text, encoding='utf-8')
    for name in ['douyin.yml', 'douyin-auto.yml', 'douyin-second.yml',
                 'wechat-observe.yml', 'wechat.yml', 'wechat-auto.yml']:
        path = directory / name
        if not path.exists():
            continue
        result = subprocess.run([binary, 'moderation', 'check', '--config', path],
                                capture_output=True, text=True, encoding='utf-8')
        if result.returncode:
            raise RuntimeError(f'Configuration check failed: {name}\n{result.stderr}')
    for name in ['controller.yml','unified.yml']:
        controller=directory/name
        if controller.exists():
            subprocess.run([binary, 'moderation', 'check-controller', '--config', controller], check=True)



def host_target():
    system = {'Darwin': 'macos', 'Windows': 'windows', 'Linux': 'linux'}.get(platform.system())
    machine = platform.machine().lower()
    arch = {'amd64': 'x64', 'x86_64': 'x64', 'arm64': 'arm64', 'aarch64': 'arm64'}.get(machine)
    if not system or not arch:
        raise ValueError(f'Unsupported release host: {platform.system()} {machine}')
    return f'{system}-{arch}'


def release_doc_path(repo, name):
    archived = repo / 'docs' / 'releases' / name
    return archived if archived.is_file() else repo / 'docs' / name


def release_assets(repo, version, target='macos-arm64', binary=None):
    assets = {
        ('live-archive-core.exe' if target.startswith('windows-') else 'live-archive-core'):
            binary or repo / 'target/release' / ('live-archive-core.exe' if target.startswith('windows-') else 'live-archive-core'),
        'LICENSE': repo / 'LICENSE',
        'licenses/Apache-2.0.txt': repo / 'licenses/Apache-2.0.txt',
        'licenses/Tauri-MIT.txt': repo / 'licenses/Tauri-MIT.txt',
        'config/asr-hotwords.txt': repo / 'release/asr-hotwords.txt',
        'tools/read_moderation_raw.py': repo / 'tools/read_moderation_raw.py',
        'tools/funasr_asr_worker.py': repo / 'tools/funasr_asr_worker.py',
        'tools/startlux_service.py': repo / 'tools/startlux_service.py',
        '本地留言评分说明.md': repo / 'docs/moderation-decision.md',
        'AI回复建议说明.md': repo / 'docs/moderation-deepseek.md',
        'THIRD_PARTY_NOTICES.md': repo / 'THIRD_PARTY_NOTICES.md',
        '使用说明.md': release_doc_path(repo, f'moderation-release-{version}.md'),
    }
    assets.update({f'config/{name}': repo / 'release' / name for name in CONFIGS})
    desktop_windows = target.startswith('windows-') and tuple(map(int, version.split('.'))) >= (0, 3, 80)
    scripts = ([] if desktop_windows else ['run.cmd', '启动场控.cmd']) if target.startswith('windows-') else SCRIPTS
    assets.update({name: repo / 'release' / name for name in scripts})
    if target.startswith('windows-'):
        assets['Windows使用说明.md'] = repo / 'docs/windows.md'
        if desktop_windows:
            desktop = 'live-archive-tauri.exe' if tuple(map(int, version.split('.'))) >= (0, 5, 0) else 'live-archive-gui.exe'
            assets['启动场控.exe'] = (repo / 'crates/live-archive-tauri/target/release' / desktop
                                   if desktop == 'live-archive-tauri.exe' else repo / 'target/release' / desktop)
    for name in ['moderation-release-0.2.0.md', 'moderation-release-0.2.1.md',
                 'moderation-release-0.2.2.md', 'moderation-release-0.2.3.md',
                 'moderation-release-0.2.4.md', 'moderation-release-0.2.5.md',
                 'moderation-release-0.2.6.md', 'moderation-release-0.2.7.md',
                 'moderation-release-0.3.0.md', 'moderation-release-0.3.1.md',
                 'moderation-release-0.3.2.md', 'moderation-release-0.3.3.md',
                 'moderation-release-0.3.4.md', 'moderation-release-0.3.5.md',
                 'moderation-release-0.3.6.md', 'moderation-release-0.3.7.md',
                 'moderation-release-0.3.8.md', 'moderation-release-0.3.9.md', 'moderation-release-0.3.10.md', 'moderation-release-0.3.11.md', 'moderation-release-0.3.12.md', 'moderation-release-0.3.13.md', 'moderation-release-0.3.14.md', 'moderation-release-0.3.15.md', 'moderation-unified.md',
                 'moderation-keywords.md', 'moderation-recording.md', 'moderation-likes.md', 'asr-local-development.md',
                 f'moderation-release-{version}.md', 'moderation-next-version.md',
                 'moderation-welcome.md', 'moderation-timeline.md']:
        assets[f'docs/{name}'] = release_doc_path(repo, name) if name.startswith('moderation-release-') else repo / 'docs' / name
    return assets


def verify_binary_version(binary, version):
    actual = subprocess.check_output([binary, '--version'], text=True, encoding='utf-8').strip()
    if not actual.endswith(' ' + version):
        raise RuntimeError(f'Binary version mismatch: {binary}: expected {version}, got {actual}')


def archive_release(output, assets, target=None):
    # Inherit custom/nested config files as well as the standard filenames.
    names = set(assets)
    names.update(path.relative_to(output).as_posix() for path in (output / 'config').rglob('*')
                 if path.is_file() or path.is_symlink())
    if target and target.startswith('windows-'):
        archive = output.parent / f'{output.name}.zip'
        with zipfile.ZipFile(archive, 'w', compression=zipfile.ZIP_DEFLATED) as bundle:
            for relative in sorted(names):
                bundle.write(output / relative, arcname=f'{output.name}/{relative}')
    else:
        archive = output.parent / f'{output.name}.tar.gz'
        with tarfile.open(archive, 'w:gz') as bundle:
            for relative in sorted(names):
                bundle.add(output / relative, arcname=f'{output.name}/{relative}', recursive=False)
    checksum = hashlib.sha256(archive.read_bytes()).hexdigest()
    Path(str(archive) + '.sha256').write_text(f'{checksum}  {archive.name}\n', encoding='utf-8')
    print(archive)
    print(f'SHA256: {checksum}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--inherit-config-only', action='store_true',
                        help='repair this existing release and rebuild its archive; keep a config backup')
    parser.add_argument('--config-from', type=Path, help='inherit the config directory of the currently running release')
    parser.add_argument('--target', default=host_target(), choices=[f'{os}-{arch}' for os in ['macos', 'windows', 'linux'] for arch in ['arm64', 'x64']])
    parser.add_argument('--binary', type=Path, help='path to the built native CLI (for custom Cargo target directories)')
    parser.add_argument('--asr-config', type=Path, help='optional local ASR configuration to include')
    args = parser.parse_args()
    repo = Path(__file__).resolve().parent.parent
    version = re.search(r'^version = "([^"]+)"', (repo / 'Cargo.toml').read_text(encoding='utf-8'), re.M)[1]
    output = repo / 'dist' / f'live-archive-moderation-{version}-{args.target}'
    source = args.config_from.resolve() if args.config_from else previous_config(output.parent, version, args.target)
    if source is not None and not source.is_dir():
        raise SystemExit(f'Config source does not exist: {source}')
    assets = release_assets(repo, version, args.target, args.binary.resolve() if args.binary else None)
    if not args.inherit_config_only:
        verify_binary_version(assets['live-archive-core.exe' if args.target.startswith('windows-') else 'live-archive-core'], version)
        if args.target.startswith('windows-') and tuple(map(int, version.split('.'))) >= (0, 5, 0):
            verify_binary_version(assets['启动场控.exe'], version)
    if args.asr_config:
        assets['asr.dev.json'] = args.asr_config.resolve(strict=True)
    if args.inherit_config_only:
        if not (output / 'config').is_dir() or source is None:
            raise SystemExit('An existing release and a previous config directory are required')
    else:
        if output.exists():
            raise SystemExit(f'Release directory already exists; choose a fresh version: {output}')
        archive = output.parent / (output.name + ('.zip' if args.target.startswith('windows-') else '.tar.gz'))
        if archive.exists() or Path(str(archive) + '.sha256').exists():
            raise SystemExit(f'Release archive or checksum already exists; choose a fresh version: {archive}')
        output.mkdir(parents=True)
        for relative, original in assets.items():
            destination = output / relative
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(original, destination)
            if relative.endswith(('.sh','.command')) or relative == 'live-archive-core':
                destination.chmod(0o755)
    binary = output / ('live-archive-core.exe' if args.target.startswith('windows-') else 'live-archive-core')
    verify_binary_version(binary, version)
    if source is not None:
        def validate_inherited(directory):
            if not args.inherit_config_only:
                migrate_shared_unified_directory(directory)
            validate_configs(binary, directory)
        backup = inherit_config(source, output, validate_inherited,
                                keep_backup=args.inherit_config_only)
        if not args.inherit_config_only:
            inherit_local_asr(source, output)
        print(f'Inherited config: {source}')
        if backup:
            print(f'Previous destination config backup: {backup}')
    else:
        validate_configs(binary, output / 'config')
    if version == '0.4.16' and not args.inherit_config_only and source is not None:
        # Activate only the previously documented, commented 7-level setting.
        path = output / 'config' / 'wechat-auto.yml'
        if path.exists():
            contents = path.read_text(encoding='utf-8')
            contents = re.sub(r'^([ \t]*)# min_fansclub_level: 7  # 当前版本尚不支持，暂保留为注释[ \t]*$', r'\1min_fansclub_level: 7', contents, flags=re.M)
            path.write_text(contents, encoding='utf-8')
            validate_configs(binary, output / 'config')
    # The 0.4.10 request enables the newly supported Douyin user-grade rule
    # in the inherited local profiles; subsequent releases preserve preferences.
    if version == '0.4.10' and not args.inherit_config_only:
        for name in ('douyin.yml', 'douyin-auto.yml', 'douyin-second.yml'):
            path = output / 'config' / name
            if path.exists():
                text = path.read_text(encoding='utf-8')
                text = re.sub(r'^(\s*wealth:\s*)false(\s*(?:#.*)?)$', r'\1true\2', text, flags=re.M)
                path.write_text(text, encoding='utf-8')
        validate_configs(binary, output / 'config')
    # 0.6.8 speeds up legacy 400/800ms WeChat continuous like intervals to 100ms once;
    # later releases preserve any interval chosen by the user.
    if version == '0.6.8' and not args.inherit_config_only:
        path = output / 'config' / 'wechat-auto.yml'
        if path.exists():
            text = path.read_text(encoding='utf-8')
            updated = re.sub(r'^(\s*interval_ms:\s*)(?:400|800)(\s*(?:#.*)?)$', r'\g<1>100\2', text, flags=re.M)
            if updated != text:
                path.write_text(updated, encoding='utf-8')
                validate_configs(binary, output / 'config')
    archive_release(output, assets, args.target)


if __name__ == '__main__':
    main()
