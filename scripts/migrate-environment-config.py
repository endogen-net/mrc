#!/usr/bin/env python3
"""Preview or stage explicit environment documents; never activate or move data.

The JSON plan supplies reviewed paths, not guessed XDG/legacy defaults. Originals
are read only for a rollback inventory. JSON output is also valid YAML for MRC.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import sys
import tempfile

LIMIT = 1024 * 1024


def require(condition, message):
    if not condition:
        raise ValueError(message)


def absolute(value):
    require(isinstance(value, str) and value.startswith('/') and
            '..' not in value.split('/') and '\0' not in value,
            'expected an absolute path without parent traversal')
    return Path(value)


def keys(value, required, optional=()):
    require(isinstance(value, dict), 'expected an object')
    require(set(required) <= value.keys() and value.keys() <= set(required) | set(optional),
            'missing or unknown plan fields')


def encode(value):
    return (json.dumps(value, indent=2, sort_keys=True, ensure_ascii=False) + '\n').encode()


def read_small(path):
    with path.open('rb') as source:
        data = source.read(LIMIT + 1)
    require(len(data) <= LIMIT, f'{path}: exceeds 1 MiB')
    return data


def fingerprint(path):
    """Only metadata and a digest leave this function, never source contents."""
    before = path.stat()
    require(stat.S_ISREG(before.st_mode), f'{path}: backup input is not a regular file')
    data = read_small(path)
    after = path.stat()
    require((before.st_dev, before.st_ino, before.st_size, before.st_mtime_ns) ==
            (after.st_dev, after.st_ino, after.st_size, after.st_mtime_ns),
            f'{path}: source changed during inventory')
    return {'path': str(path), 'resolved_path': str(path.resolve(strict=True)),
            'symlink_target': os.readlink(path) if path.is_symlink() else None,
            'mode': stat.S_IMODE(before.st_mode), 'uid': before.st_uid,
            'gid': before.st_gid, 'bytes': len(data),
            'sha256': hashlib.sha256(data).hexdigest()}


def stage_dir(value, source):
    dest = absolute(value)
    require(dest.parent.resolve(strict=True) == source.parent.resolve(strict=True),
            f'{dest}: stage directory must be beside its original')
    require(dest != source and not dest.is_symlink(), f'{dest}: unsafe stage directory')
    if dest.exists():
        require(dest.is_dir() and stat.S_IMODE(dest.stat().st_mode) & 0o077 == 0,
                f'{dest}: existing staging directory must be private')
    return dest


def resource_paths(value, field='resources'):
    require(isinstance(value, dict) and value, f'{field}: expected nonempty path groups')
    for name, item in value.items():
        require(isinstance(name, str) and re.fullmatch(r'[A-Za-z0-9_-]+', name),
                f'{field}: invalid field name')
        if isinstance(item, dict):
            resource_paths(item, field + '.' + name)
        else:
            # A migration plan cannot embed a token, phrase or arbitrary object.
            absolute(item)


def prepare(plan):
    keys(plan, ['version', 'registry', 'environments'], ['backup_inputs'])
    require(plan['version'] == 1, 'unsupported plan version')
    registry = plan['registry']
    keys(registry, ['source', 'stage_directory', 'default'])
    old_registry = absolute(registry['source'])
    registry_dir = stage_dir(registry['stage_directory'], old_registry)
    sources = [old_registry]
    outputs = {}
    destinations = {}
    local_maps = []
    profile_roots = []
    environments = plan['environments']
    require(isinstance(environments, list) and environments, 'no environments')
    for environment in environments:
        keys(environment, ['name', 'source', 'stage_directory', 'launcher', 'paths', 'resources'])
        name = environment['name']
        require(isinstance(name, str) and re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9_-]*', name)
                and name not in destinations, 'invalid or duplicate environment name')
        source = absolute(environment['source'])
        directory = stage_dir(environment['stage_directory'], source)
        paths = environment['paths']
        keys(paths, ['config', 'runtime_profile_dir', 'tool_profile_dir'], ['cli_preferences'])
        for value in paths.values():
            absolute(value)
        profile_roots.extend(absolute(paths[key]).resolve() for key in
                             ('runtime_profile_dir', 'tool_profile_dir'))
        resource_paths(environment['resources'])
        # CLI-local map placement must not accidentally become registry-global.
        local = absolute(paths.get('cli_preferences', paths['config']))
        local = local.parent if 'cli_preferences' in paths else local
        require(local.resolve() != registry_dir.resolve(),
                'registry-global and environment-local map directories must be distinct')
        local_maps.append({'environment': name, 'directory': str(local)})
        if 'cli_preferences' in paths:
            sources.append(absolute(paths['cli_preferences']))
        for map_name in ('commands.yaml', 'keybindings.yaml'):
            map_path = local / map_name
            if os.path.lexists(map_path):
                sources.append(map_path)
        output = directory / 'config.yaml'
        require(output not in outputs, f'{output}: duplicate staged destination')
        outputs[output] = encode({'paths': paths, 'resources': environment['resources'],
                                  'source_identity': str(source)})
        destinations[name] = {'config': str(output), 'launcher': str(absolute(environment['launcher']))}
        sources.append(source)
    require(registry['default'] in destinations, 'default must name a staged environment')
    registry_path = registry_dir / 'environments.yaml'
    require(registry_path not in outputs, 'registry and environment stages collide')
    outputs[registry_path] = encode({'default': registry['default'], 'environments': destinations})
    extra = plan.get('backup_inputs', [])
    require(isinstance(extra, list), 'backup_inputs must be a list')
    sources += [absolute(value) for value in extra]
    sources = list(dict.fromkeys(sources))
    originals = [fingerprint(path) for path in sources]
    require(not any(out.resolve() in {src.resolve() for src in sources} for out in outputs),
            'staged output aliases an original')
    manifest = {'version': 1, 'status': 'staged-only; originals retained; no activation',
                'originals': originals, 'local_maps': local_maps,
                'global_maps': {'directory': str(registry_dir), 'policy': 'none copied; compiled defaults'},
                'outputs': [{'path': str(path), 'bytes': len(data),
                             'sha256': hashlib.sha256(data).hexdigest(), 'mode': 0o600}
                            for path, data in sorted(outputs.items())],
                'rollback': {'original_registry': str(old_registry),
                             'action': 'select original binaries and registry; no database rollback'},
                'credentials': 'not copied; auth directories are retained path references only'}
    manifest_path = registry_dir / 'BACKUP-MANIFEST.json'
    require(manifest_path not in outputs, 'manifest collision')
    outputs[manifest_path] = encode(manifest)
    # Detect all occupied outputs before creating a single staged file. Repeating
    # an identical plan is a no-op; changed originals or any user file conflict.
    for path, data in outputs.items():
        if os.path.lexists(path):
            require(not path.is_symlink() and path.is_file()
                    and stat.S_IMODE(path.stat().st_mode) == 0o600 and read_small(path) == data,
                    f'{path}: occupied by different content or a link')
    # Staging must not occupy retained profile collections, even when empty.
    for directory in {path.parent for path in outputs}:
        actual = directory.resolve()
        require(not any(actual == root or actual.is_relative_to(root)
                        or root.is_relative_to(actual) for root in profile_roots),
                f'{directory}: staging overlaps a retained profile directory')
        if directory.exists():
            require({p.name for p in directory.iterdir()} <=
                    {p.name for p in outputs if p.parent == directory},
                    f'{directory}: contains unrelated user files')
    return outputs, originals, registry_path


def stage(outputs, originals):
    written = []
    created_directories = []
    try:
        # Recheck all source identities just before publication.
        require([fingerprint(Path(item['path'])) for item in originals] == originals,
                'original input changed after preflight')
        for directory in sorted({path.parent for path in outputs}):
            try:
                directory.mkdir(mode=0o700)
                created_directories.append(str(directory))
            except FileExistsError:
                require(not directory.is_symlink() and directory.is_dir(),
                        f'{directory}: staging directory changed')
                require(stat.S_IMODE(directory.stat().st_mode) & 0o077 == 0,
                        f'{directory}: staging directory no longer private')
        for path, data in outputs.items():
            if os.path.lexists(path):
                require(not path.is_symlink() and path.is_file()
                        and stat.S_IMODE(path.stat().st_mode) == 0o600 and read_small(path) == data,
                        f'{path}: output changed after preflight')
                continue
            # Hard-link publication is atomic and no-clobber even if another
            # process creates the destination after preflight.
            temp = None
            try:
                with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as stream:
                    temp = Path(stream.name)
                    stream.write(data)
                    stream.flush()
                    os.fsync(stream.fileno())
                os.link(temp, path, follow_symlinks=False)
                written.append(str(path))
            finally:
                if temp is not None:
                    temp.unlink()
        for directory in {path.parent for path in outputs}:
            fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)
        return written
    except Exception:
        print(json.dumps({'staged_before_failure': written,
                          'created_directories': created_directories,
                          'originals_modified': False, 'activation_performed': False}), file=sys.stderr)
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('plan', type=Path, help='explicit JSON migration plan')
    parser.add_argument('--stage', action='store_true', help='publish only new private staging files')
    args = parser.parse_args()
    try:
        # Reject duplicate keys instead of silently accepting contradictory input.
        def unique(pairs):
            result = {}
            for key, value in pairs:
                require(key not in result, 'duplicate JSON field')
                result[key] = value
            return result
        plan = json.loads(read_small(args.plan), object_pairs_hook=unique)
        outputs, originals, registry = prepare(plan)
        written = stage(outputs, originals) if args.stage else []
        print(json.dumps({'mode': 'stage' if args.stage else 'preview',
                          'registry': str(registry), 'outputs': [str(p) for p in outputs],
                          'new_files': written, 'originals_modified': False,
                          'activation_performed': False}, indent=2))
        return 0
    except (OSError, ValueError, TypeError) as error:
        # Do not echo parser excerpts or the supplied plan (which might be bad).
        if isinstance(error, json.JSONDecodeError):
            print('Invalid JSON migration plan', file=sys.stderr)
        else:
            print(f'Migration refused: {error}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
