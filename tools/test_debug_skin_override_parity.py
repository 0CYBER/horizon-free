#!/usr/bin/env python3
"""Compare `SharedConstants.DEBUG_DEFAULT_SKIN_OVERRIDE` with vanilla 26.3.

Both implementations cache the flag (vanilla's static final, Horizon's OnceLock),
so every case runs in a fresh JVM (`-DMC_DEBUG_ENABLED` /
`-DMC_DEBUG_DEFAULT_SKIN_OVERRIDE`) and a fresh probe process with the same values
in its environment. The enabled result through a real SkinManager is compared by
tools/test_tab_list_parity.py's override pass.
"""
import os
import subprocess
import sys

try:
    from . import lab, test_model_baking_parity as baking, test_rust_parity as base
except ImportError:
    import lab, test_model_baking_parity as baking, test_rust_parity as base

# (MC_DEBUG_ENABLED, MC_DEBUG_DEFAULT_SKIN_OVERRIDE); None means unset.
CASES = [(None, None), (None, 'true'), ('true', None), ('true', ''), ('TRUE', 'True'),
         ('true', 'true'), ('false', 'true'), ('true', 'false'), ('', 'true')]


def main():
    lock, jars, _ = base.verify_artifacts()
    libraries = baking.client_libraries()
    build = lab.LOCAL / 'rust-debug-skin-override-parity'
    build.mkdir(parents=True, exist_ok=True)
    classes = build / 'classes'
    classes.mkdir(exist_ok=True)
    deps = os.pathsep.join(map(str, [jars['client'], *libraries]))
    oracle = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaDebugSkinOverrideOracle.java'

    def run(command, name, env=None):
        with (build / (name + '.log')).open('w') as log:
            result = subprocess.run(list(map(str, command)), cwd=lab.ROOT, timeout=3600,
                                    stdout=log, stderr=subprocess.STDOUT, env=env)
        if result.returncode:
            print((build / (name + '.log')).read_text()[-4000:])
            sys.exit(f'{name} failed')
        return (build / (name + '.log')).read_text()

    run(['javac', '--release', lock['minecraft']['java_major'], '-proc:none', '-cp', deps,
         '-d', classes, oracle], 'compile-java')
    bad = []
    for i, (enabled, override) in enumerate(CASES):
        label = f'enabled={enabled!r} override={override!r}'
        java_args = ['java', '-Xmx1G']
        for key, value in (('MC_DEBUG_ENABLED', enabled), ('MC_DEBUG_DEFAULT_SKIN_OVERRIDE', override)):
            if value is not None:
                java_args.append(f'-D{key}={value}')
        java_args += ['-cp', str(classes) + os.pathsep + deps,
                      'dev.horizonlab.parity.VanillaDebugSkinOverrideOracle']
        vanilla = run(java_args, f'vanilla-{i}').strip().splitlines()[-1].strip()
        env = {k: v for k, v in os.environ.items()
               if k not in ('MC_DEBUG_ENABLED', 'MC_DEBUG_DEFAULT_SKIN_OVERRIDE')}
        if enabled is not None:
            env['MC_DEBUG_ENABLED'] = enabled
        if override is not None:
            env['MC_DEBUG_DEFAULT_SKIN_OVERRIDE'] = override
        rust = run(['cargo', 'run', '--quiet', '--profile', 'fast', '-p', 'horizon-client-lib',
                    '--example', 'client_probe', '--', 'skin_debug_override_fixture'],
                   f'rust-{i}', env=env).strip().splitlines()[-1].strip()
        print(f'{label}: vanilla={vanilla} horizon={rust}', flush=True)
        if vanilla != rust:
            bad.append((label, vanilla, rust))
    if bad:
        print(f'{len(bad)}/{len(CASES)} debug-default-skin cases differ')
        sys.exit(1)
    print(f'debug default skin override parity ok ({len(CASES)} cases)')


if __name__ == '__main__':
    main()
