#!/usr/bin/env python3
"""A legacy tameable owner name against vanilla's integrated user cache.

`OldUsersConverter.convertMobOwnerIfNecessary` checks the name-to-id cache (the
usercache.json loaded at world open, filled by every join since) before its singleplayer
offline branch, so a pre-1.16 `{Owner:"Name"}` known only from an earlier session converts
to the cached UUID. The Java oracle runs that conversion against a real
`CachedUserNameToIdResolver` over a fixture usercache.json (a live entry, an expired one)
with a profile repository that knows nobody; only cached and joined names are queried,
because a miss differs by design (the integrated resolver answers the lowercased offline
UUID, Horizon's fallback is the name as written); a session join is the cache `add` vanilla gives it. The
Rust probe loads the same fixture through `UserCache`, installs it as the integrated server
does, notes joins the same way `note_known_player` does, and loads a wolf NBT per query.
Both print `<name>\t<uuid>`: case variants of the cached name, and the join standing ahead
of the file's entry for its name.
"""
import argparse
import json
import os
import subprocess

try:
    from . import lab, test_rust_parity as base
except ImportError:
    import lab
    import test_rust_parity as base

NAME = 'legacy-owner-cache-parity'
CACHED = '61699b2e-d327-4a01-9f1e-0ea8c3f06bc6'
EXPIRED = '853c80ef-3c37-49fd-aa49-938b674adae6'
JOINED = '069a79f4-44e9-4726-a5be-fca90e38aaf5'
JOINED_NEW = '12345678-9abc-def0-1234-56789abcdef0'
SEEDED = [
    {'uuid': CACHED, 'name': 'CachedOwner', 'expiresOn': '2099-01-01 00:00:00 +0000'},
    {'uuid': EXPIRED, 'name': 'ExpiredOwner', 'expiresOn': '2000-01-01 00:00:00 +0000'},
]


def query(owner):
    return {'t': 'query', 'owner': owner}


def join(name, uuid):
    return {'t': 'join', 'name': name, 'uuid': uuid}


CASES = [
    query('CachedOwner'),
    query('cachedowner'),
    query('CACHEDOWNER'),
    join('CachedOwner', JOINED),
    query('CachedOwner'),
    query('cachedowner'),
    join('JoinedOwner', JOINED_NEW),
    query('joinedowner'),
    query('JOINEDOWNER'),
]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--prepare', action='store_true')
    args = parser.parse_args()
    build = lab.LOCAL / NAME
    build.mkdir(parents=True, exist_ok=True)
    if args.prepare:
        lab.prepare()
    lock, jars, libraries = base.verify_artifacts()
    oracle = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaLegacyOwnerCacheOracle.java'
    classes = build / 'classes'
    classes.mkdir(exist_ok=True)
    deps = os.pathsep.join(map(str, libraries))
    cases = build / 'cases.jsonl'
    cases.write_text(''.join(json.dumps(c) + '\n' for c in CASES), encoding='utf-8')
    fixtures = {}
    for side in ('vanilla', 'horizon'):
        directory = build / side
        directory.mkdir(exist_ok=True)
        # Each side gets its own copy: joining (and dropping the expired entry) rewrites it.
        fixture = directory / 'usercache.json'
        fixture.write_text(json.dumps(SEEDED), encoding='utf-8')
        fixtures[side] = fixture

    def run(cmd, name):
        with (build / (name + '.log')).open('w', encoding='utf-8') as log:
            subprocess.run(list(map(str, cmd)), cwd=lab.ROOT, check=True, timeout=3600, stdout=log, stderr=subprocess.STDOUT)
    run(['javac', '--release', lock['minecraft']['java_major'], '-proc:none', '-cp', str(jars['server']) + os.pathsep + deps, '-d', classes, oracle], 'compile-java')
    run(['java', '-Xmx1G', '-cp', os.pathsep.join([str(classes), str(jars['server']), deps]), 'dev.horizonlab.parity.VanillaLegacyOwnerCacheOracle', fixtures['vanilla'], cases, build / 'vanilla.txt'], 'java')
    run(['cargo', 'build', '--profile', 'fast', '-p', 'horizon-client-lib', '--example', 'client_probe'], 'compile-rust')
    binary = lab.cargo_target() / 'fast/examples/client_probe'
    binary = binary.with_suffix('.exe') if os.name == 'nt' else binary
    run([binary, 'legacy_owner_cache_fixture', lab.RESOURCES, fixtures['horizon'], cases, build / 'rust.txt'], 'rust')
    vanilla = build.joinpath('vanilla.txt').read_text(encoding='utf-8')
    rust = build.joinpath('rust.txt').read_text(encoding='utf-8')
    if vanilla != rust:
        import difflib
        diff = '\n'.join(difflib.unified_diff(vanilla.splitlines(), rust.splitlines(), 'vanilla', 'rust', n=1, lineterm=''))
        raise AssertionError(f'legacy owner cache conversions differ (see {build}/vanilla.txt and rust.txt):\n' + diff[:6000])
    for uuid in (CACHED, JOINED, JOINED_NEW):
        if uuid not in vanilla:
            raise AssertionError(f'{uuid} never answered (see {build}/vanilla.txt)')
    print(f'legacy owner cache: {len(CASES)} cases identical')


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        raise SystemExit(f'{NAME}: {error}')
