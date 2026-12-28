"""Console barriers for single-tick mob and projectile traces on dedicated servers."""
import time

try:
    from .test_dedicated_server_parity import game_time
except ImportError:
    from test_dedicated_server_parity import game_time


def freeze(server):
    start = len(server.lines)
    server.console('tick freeze')
    server.wait_for(r'\bfrozen\b', timeout=120, start=start)
    # Only speed up console turns while frozen. No players join and neither
    # server unfreezes: every world tick still needs its own explicit step.
    server.console('tick rate 100')


def force_load(server, max_x, max_z, *before_ready):
    """Wait for every chunk in the forced rectangle from (0, 0) to be entity ticking."""
    server.console(f'forceload add 0 0 {max_x} {max_z}')
    for command in before_ready:
        server.console(command)
    server.console('say READY')
    server.wait_for(r'READY', timeout=120)
    probes = [f'execute if loaded {x} -60 {z}'
              for x in range(0, max_x + 1, 16) for z in range(0, max_z + 1, 16)]
    _wait_for_chunks(server, probes, f'chunks through ({max_x}, {max_z})')


def wait_for_chunk_border(server, *, ticking, neighbor):
    """Wait for entity ticking on one side and block access only on the other."""
    x, z = ticking
    block = f'{neighbor[0]} -60 {neighbor[1]}'
    # A one-block self-comparison requires the neighbor to be FULL. Asking
    # whether it is 'loaded' would require its entities to tick as well.
    probes = [f'execute if loaded {x} -60 {z}', f'execute if blocks {block} {block} {block} all']
    _wait_for_chunks(server, probes, f'border between {ticking} and {neighbor}')


def _wait_for_chunks(server, probes, description):
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline:
        start = len(server.lines)
        for probe in probes:
            server.console(probe)
        # Its reply follows all probes, including any that failed this round.
        game_time(server, max(1, deadline - time.monotonic()))
        if sum('Test passed' in line for line in server.lines[start:]) == len(probes):
            return
    raise AssertionError(f'{server.log_path.name}: {description} did not load')


def step(server):
    """A step acknowledgment can precede the tick. Read only once the clock advances exactly one."""
    deadline = time.monotonic() + 120
    before = game_time(server, 120)
    server.console('tick step 1')
    while time.monotonic() < deadline:
        now = game_time(server, max(1, deadline - time.monotonic()))
        if now == before + 1:
            return
        if now != before:
            raise AssertionError(f'{server.log_path.name}: tick step 1 moved the clock from {before} to {now}')
    raise AssertionError(f'{server.log_path.name}: tick step 1 stalled at {before}')
