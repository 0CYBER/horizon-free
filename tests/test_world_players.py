import json
import os
import struct
import subprocess
import sys
import tempfile
import unittest
import uuid
from concurrent.futures import ThreadPoolExecutor
from threading import Event
from pathlib import Path
from unittest.mock import patch

from tools import world_players as wp


def player_file(pos, dimension, marker):
    """A saved player: Pos, Dimension, a UUID and a string only a copy of this file can have."""
    double = lambda v: struct.pack('>d', v)
    string = lambda t: struct.pack('>H', len(t)) + t.encode()
    items = [
        (9, b'Pos', ('list', 6, [double(v) for v in pos])),
        (8, b'Dimension', string(dimension)),
        (8, b'Marker', string(marker)),
        (11, b'UUID', struct.pack('>i', 4) + struct.pack('>4i', 1, 2, 3, 4)),
    ]
    return wp.write_nbt(b'', ('compound', items))


class WorldPlayersTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        # Resolved, as the tool resolves it: Windows may give the short name (RUNNER~1).
        self.world = Path(self.tmp.name).resolve() / 'world'
        for sub in ('data', 'advancements', 'stats'):
            (self.world / 'players' / sub).mkdir(parents=True)
        self.players = []
        # Oldest first: p0 is the least recently active.
        for i, (pos, dim) in enumerate([((10, 64, 10), 'minecraft:overworld'), ((0, 70, 0), 'minecraft:the_end'),
                                        ((5, 80, 5), 'minecraft:overworld'), ((1, 2, 3), 'minecraft:the_nether'),
                                        ((7, 65, 9), 'minecraft:overworld')]):
            u = str(uuid.UUID(int=0x1000 + i))
            path = self.world / 'players' / 'data' / f'{u}.dat'
            path.write_bytes(player_file(pos, dim, f'marker{i}'))
            os.utime(path, (1000 + i, 1000 + i))
            (self.world / 'players' / 'stats' / f'{u}.json').write_text(json.dumps({'who': i}))
            self.players.append(u)

    def saved(self, name):
        data = (self.world / 'players' / 'data' / f'{wp.offline_uuid(name)}.dat').read_bytes()
        return wp.read_nbt(data)[1]

    def test_the_most_recent_players_go_to_the_bots_in_order(self):
        result = wp.assign(self.world, 3)
        self.assertEqual([result[f'Bot{i}']['source'] for i in range(3)],
                         [self.players[4], self.players[3], self.players[2]])
        self.assertEqual(result['Bot1']['dim'], 'minecraft:the_nether')
        self.assertEqual(result['Bot0']['pos'], (7, 65, 9))
        root = self.saved('Bot0')
        self.assertEqual(wp.describe(root), ((7, 65, 9), 'minecraft:overworld'))
        # What the bot holds is the player's: the marker is copied, the UUID is the bot's own.
        self.assertEqual(wp.field(root, 'Marker')[1][2:], b'marker4')
        ints = struct.unpack('>4i', wp.field(root, 'UUID')[1][4:])
        self.assertEqual(struct.pack('>4i', *ints), wp.offline_uuid('Bot0').bytes)
        stats = self.world / 'players' / 'stats' / f'{wp.offline_uuid("Bot0")}.json'
        self.assertEqual(json.loads(stats.read_text()), {'who': 4})

    def test_an_extra_takes_the_most_recent_player_in_its_dimension_before_the_bots(self):
        result = wp.assign(self.world, 2, extras=[('Tester', 'minecraft:the_end')])
        self.assertEqual(result['Tester']['source'], self.players[1])
        self.assertEqual(result['Tester']['dim'], 'minecraft:the_end')
        # The bots take the most recent of the rest.
        self.assertEqual([result['Bot0']['source'], result['Bot1']['source']], [self.players[4], self.players[3]])

    def test_duplicate_destinations_fail_before_writing_clones(self):
        original_files = sorted(p.relative_to(self.world) for p in self.world.rglob('*') if p.is_file())
        target = self.world.parent / 'bot-sources.json'
        for name, options in (
            ('Clone0', ['--prefix', 'Clone', '--extra', 'Clone0=minecraft:the_end']),
            ('Tester', ['--extra', 'Tester=minecraft:the_end', '--extra', 'Tester=minecraft:overworld']),
        ):
            with self.subTest(name=name):
                result = subprocess.run(
                    [sys.executable, str(wp.ROOT / 'tools' / 'world_players.py'), str(self.world), '1', *options],
                    capture_output=True, text=True,
                )
                self.assertEqual(result.returncode, 1)
                self.assertIn(f'duplicate destination name: {name}', result.stderr)
                self.assertEqual(sorted(p.relative_to(self.world) for p in self.world.rglob('*') if p.is_file()),
                                 original_files)
                self.assertFalse(target.exists())

    def test_a_second_run_copies_players_not_bots(self):
        wp.assign(self.world, 2)
        again = wp.assign(self.world, 2)
        self.assertEqual({e['source'] for e in again.values()}, {self.players[4], self.players[3]})

    def test_reruns_with_fewer_bots_and_new_prefix_exclude_all_prior_clones(self):
        originals = {p: p.read_bytes() for p in (self.world / 'players').rglob('*') if p.is_file()}
        first = wp.assign(self.world, 3)
        self.assertEqual([first[f'Bot{i}']['source'] for i in range(3)],
                         [self.players[4], self.players[3], self.players[2]])
        smaller = wp.assign(self.world, 1)
        self.assertEqual(smaller['Bot0']['source'], self.players[4])
        renamed = wp.assign(self.world, 3, prefix='Clone')
        self.assertEqual([renamed[f'Clone{i}']['source'] for i in range(3)],
                         [self.players[4], self.players[3], self.players[2]])
        # Shrinking did not discard old destinations from provenance or from disk.
        history = self.world / '.horizon-bot-uuids.json'
        self.assertTrue(history.is_file())
        # Java UUID.nameUUIDFromBytes("OfflinePlayer:" + name), independent of assign/offline_uuid.
        bots = ['ee2337bd-ef1b-3585-94ad-53fcd1977dd2', '51a4b33d-8b80-3bde-806f-de4086b03058',
                '16beaa94-ff1b-37a7-8afb-c22dcb8c16d1']
        clones = ['e6341510-546c-3cfb-a804-c8234805e68d', 'a4a07625-39e5-3763-8a1d-001b5bf5755d',
                  '52d5bdf5-ed1a-35f5-b335-e188249be0a9']
        self.assertEqual([first[f'Bot{i}']['uuid'] for i in range(3)], bots)
        self.assertEqual([renamed[f'Clone{i}']['uuid'] for i in range(3)], clones)
        self.assertEqual(set(json.loads(history.read_text())), set(bots + clones))
        # A third new prefix must still pick an original rather than any old clone.
        again = wp.assign(self.world, 1, prefix='Next')
        self.assertEqual(again['Next0']['source'], self.players[4])
        self.assertEqual(again['Next0']['uuid'], 'dc5621d2-867a-3ca9-a6ba-50f4b678b491')
        if os.name == 'posix':
            self.assertEqual(history.stat().st_mode & 0o777, 0o600)
        self.assertTrue((self.world / 'players' / 'data' / f"{bots[2]}.dat").is_file())
        self.assertEqual({p: p.read_bytes() for p in originals}, originals)
        self.assertEqual(wp.field(self.saved('Clone0'), 'Marker')[1][2:], b'marker4')

    def test_cli_removed_extra_and_different_map_keep_original_players(self):
        first_map = self.world.parent / 'first-map.json'
        second_map = self.world.parent / 'second-map.json'
        for target, opts in (
            (first_map, ['--extra', 'Tester=minecraft:the_end']),
            (second_map, []),
        ):
            result = subprocess.run(
                [sys.executable, str(wp.ROOT / 'tools' / 'world_players.py'), str(self.world),
                 '1', '--map', str(target), *opts],
                capture_output=True, text=True, timeout=15,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            mapping = json.loads(target.read_text())
            self.assertEqual(mapping['Bot0']['source'], self.players[4])
            self.assertEqual(set(mapping), {'Tester', 'Bot0'} if opts else {'Bot0'})
        history = self.world / '.horizon-bot-uuids.json'
        self.assertEqual(set(json.loads(history.read_text())),
                         {str(wp.offline_uuid('Tester')), str(wp.offline_uuid('Bot0'))})
        self.assertEqual(wp.field(self.saved('Bot0'), 'Marker')[1][2:], b'marker4')

    def test_map_cannot_overwrite_reserved_history_on_a_fresh_copy(self):
        target = self.world / '.horizon-bot-uuids.json'
        originals = {p: p.read_bytes() for p in (self.world / 'players').rglob('*') if p.is_file()}
        result = subprocess.run(
            [sys.executable, str(wp.ROOT / 'tools' / 'world_players.py'), str(self.world),
             '1', '--map', str(target)],
            capture_output=True, text=True, timeout=15,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn('reserved bot UUID history', result.stderr)
        self.assertFalse(target.exists())
        self.assertEqual({p: p.read_bytes() for p in (self.world / 'players').rglob('*')
                          if p.is_file()}, originals)

    def test_relative_map_cannot_overwrite_existing_history(self):
        wp.assign(self.world, 1)
        history = self.world / '.horizon-bot-uuids.json'
        previous = history.read_bytes()
        originals = {p: p.read_bytes() for p in (self.world / 'players').rglob('*') if p.is_file()}
        result = subprocess.run(
            [sys.executable, str(wp.ROOT / 'tools' / 'world_players.py'), str(self.world),
             '2', '--map', str(history.relative_to(self.world.parent))],
            cwd=self.world.parent, capture_output=True, text=True, timeout=15,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn('reserved bot UUID history', result.stderr)
        self.assertEqual(history.read_bytes(), previous)
        self.assertEqual({p: p.read_bytes() for p in (self.world / 'players').rglob('*')
                          if p.is_file()}, originals)

    def test_map_symlink_cannot_overwrite_existing_history(self):
        wp.assign(self.world, 1)
        history = self.world / '.horizon-bot-uuids.json'
        previous = history.read_bytes()
        originals = {p: p.read_bytes() for p in (self.world / 'players').rglob('*') if p.is_file()}
        alias = self.world.parent / 'same-history.json'
        try:
            alias.symlink_to(history)
        except (OSError, NotImplementedError):
            self.skipTest('file symlinks unavailable')
        result = subprocess.run(
            [sys.executable, str(wp.ROOT / 'tools' / 'world_players.py'), str(self.world),
             '2', '--map', str(alias)],
            capture_output=True, text=True, timeout=15,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn('reserved bot UUID history', result.stderr)
        self.assertTrue(alias.is_symlink())
        self.assertEqual(history.read_bytes(), previous)
        self.assertEqual({p: p.read_bytes() for p in (self.world / 'players').rglob('*')
                          if p.is_file()}, originals)

    def test_sibling_history_cannot_be_a_custom_map_destination(self):
        other = self.world.parent / 'other'
        (other / 'players/data').mkdir(parents=True)
        (other / 'players/data' / f'{self.players[0]}.dat').write_bytes(
            player_file((3, 64, 4), 'minecraft:overworld', 'synthetic sibling profile'))
        wp.assign(other, 1)
        history = other / '.horizon-bot-uuids.json'
        previous = history.read_bytes()
        originals = {p: p.read_bytes() for p in (self.world / 'players').rglob('*') if p.is_file()}
        targets = [history]
        alias = self.world.parent / 'sibling-map.json'
        try:
            alias.symlink_to(history)
        except (OSError, NotImplementedError):
            pass  # The direct case is required even on systems without symlink privileges.
        else:
            targets.append(alias)
        for target in targets:
            with self.subTest(target=target):
                result = subprocess.run(
                    [sys.executable, str(wp.ROOT / 'tools/world_players.py'), str(self.world),
                     '1', '--map', str(target)],
                    capture_output=True, text=True, timeout=15,
                )
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn('reserved bot UUID history', result.stderr)
                self.assertEqual(history.read_bytes(), previous)
                self.assertEqual({p: p.read_bytes() for p in (self.world / 'players').rglob('*') if p.is_file()},
                                 originals)
        # A map also must not put player data into another copy's coordination file.
        lock = other / '.horizon-bot-uuids.lock'
        result = subprocess.run(
            [sys.executable, str(wp.ROOT / 'tools/world_players.py'), str(self.world),
             '1', '--map', str(lock)],
            capture_output=True, text=True, timeout=15,
        )
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn('reserved bot UUID preparation lock', result.stderr)
        self.assertEqual(lock.read_bytes(), b'')
        self.assertEqual({p: p.read_bytes() for p in (self.world / 'players').rglob('*') if p.is_file()},
                         originals)
        self.assertEqual(wp.assign(other, 1, prefix='Again')['Again0']['source'], self.players[0])

    def test_overlapping_preparations_cannot_lose_a_successful_clones_history(self):
        # Hold a real assign after scanning its original files. The other process
        # must fail before cloning; after release, it can retry normally.
        entered, release = Event(), Event()
        scan = wp.recent_players

        def pause(world):
            players = scan(world)
            entered.set()
            if not release.wait(25):
                raise RuntimeError('fixture did not release the first preparation')
            return players

        with ThreadPoolExecutor(max_workers=1) as pool, patch.object(wp, 'recent_players', pause):
            first = pool.submit(wp.assign, self.world, 1, 'First')
            try:
                self.assertTrue(entered.wait(10))
                result = subprocess.run(
                    [sys.executable, str(wp.ROOT / 'tools/world_players.py'), str(self.world),
                     '1', '--prefix', 'Second'],
                    capture_output=True, text=True, timeout=15,
                )
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn('preparation', result.stderr)
                self.assertFalse((self.world / 'players/data' / f'{wp.offline_uuid("Second0")}.dat').exists())
            finally:
                release.set()
            self.assertEqual(first.result(timeout=10)['First0']['source'], self.players[4])

        # The empty stable lock name is not a permanent reservation.
        second = wp.assign(self.world, 1, prefix='Second')
        self.assertEqual(second['Second0']['source'], self.players[4])
        history = self.world / '.horizon-bot-uuids.json'
        self.assertEqual(set(json.loads(history.read_text())),
                         {str(wp.offline_uuid('First0')), str(wp.offline_uuid('Second0'))})
        self.assertEqual(wp.assign(self.world, 1, prefix='Third')['Third0']['source'], self.players[4])
        # OS locks are also released if the preparing process exits unexpectedly.
        code = ("from tools import world_players as wp; from pathlib import Path; import sys\n"
                "with wp.preparation_lock(Path(sys.argv[1])):\n print('held', flush=True); input()")
        with subprocess.Popen([sys.executable, '-c', code, str(self.world)], cwd=wp.ROOT,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as holder:
            with ThreadPoolExecutor(max_workers=1) as pool:
                ready = pool.submit(holder.stdout.readline)
                try:
                    self.assertEqual(ready.result(timeout=10).strip(), 'held')
                finally:
                    if holder.poll() is None:
                        holder.terminate()
                    holder.wait(timeout=10)
        self.assertEqual(wp.assign(self.world, 1, prefix='Fourth')['Fourth0']['source'], self.players[4])

    def test_preparation_lock_refuses_nonregular_or_nonempty_paths(self):
        lock = self.world / '.horizon-bot-uuids.lock'
        lock.mkdir()
        with self.assertRaisesRegex(RuntimeError, 'preparation lock'):
            wp.assign(self.world, 1)
        lock.rmdir()
        lock.write_text('leave me alone')
        with self.assertRaisesRegex(RuntimeError, 'preparation lock'):
            wp.assign(self.world, 1)
        self.assertEqual(lock.read_text(), 'leave me alone')
        lock.unlink()
        external = self.world.parent / 'unrelated.txt'
        external.write_text('unrelated')
        try:
            lock.symlink_to(external)
        except (OSError, NotImplementedError):
            pass
        else:
            with self.assertRaisesRegex(RuntimeError, 'preparation lock'):
                wp.assign(self.world, 1)
            self.assertEqual(external.read_text(), 'unrelated')
            self.assertTrue(lock.is_symlink())
            lock.unlink()
        empty = self.world.parent / 'empty-unrelated.txt'
        empty.touch()
        try:
            os.link(empty, lock)
        except (OSError, NotImplementedError):
            pass
        else:
            with self.assertRaisesRegex(RuntimeError, 'preparation lock'):
                wp.assign(self.world, 1)
            self.assertTrue(os.path.samefile(lock, empty))
            self.assertEqual(empty.read_bytes(), b'')
            lock.unlink()
        self.assertFalse((self.world / 'players/data' / f'{wp.offline_uuid("Bot0")}.dat').exists())
        self.assertEqual(wp.assign(self.world, 1)['Bot0']['source'], self.players[4])

    def test_world_local_history_does_not_exclude_a_sibling_offline_player(self):
        script = str(wp.ROOT / 'tools' / 'world_players.py')
        first = subprocess.run([sys.executable, script, str(self.world), '2'],
                               capture_output=True, text=True, timeout=15)
        self.assertEqual(first.returncode, 0, first.stderr)
        first_map = json.loads((self.world.parent / 'bot-sources.json').read_text())
        previous_bot = first_map['Bot1']['uuid']
        # A distinct world copy may legitimately have a player using the same offline UUID.
        # Neither the shared default-map filename nor a guessed Bot prefix identifies it as a clone.
        other = self.world.parent / 'sibling'
        (other / 'players' / 'data').mkdir(parents=True)
        (other / 'players' / 'data' / f'{previous_bot}.dat').write_bytes(
            player_file((3, 64, 4), 'minecraft:overworld', 'real offline profile'))
        second = subprocess.run([sys.executable, script, str(other), '1', '--prefix', 'Clone'],
                                capture_output=True, text=True, timeout=15)
        self.assertEqual(second.returncode, 0, second.stderr)
        candidate = json.loads((self.world.parent / 'bot-sources.json').read_text())['Clone0']
        self.assertEqual(candidate['source'], previous_bot)
        self.assertEqual(candidate['pos'], [3, 64, 4])
        history = other / '.horizon-bot-uuids.json'
        self.assertTrue(history.is_file())
        self.assertEqual(json.loads(history.read_text()), [candidate['uuid']])

    def test_offline_profile_with_matching_prefix_is_not_guessed_to_be_a_clone(self):
        u = str(wp.offline_uuid('Bot99'))
        path = self.world / 'players' / 'data' / f'{u}.dat'
        path.write_bytes(player_file((11, 64, 12), 'minecraft:overworld', 'offline player'))
        os.utime(path, (5000, 5000))
        result = wp.assign(self.world, 1)
        self.assertEqual(result['Bot0']['source'], u)

    def test_partial_preparation_failure_records_successful_clones_only(self):
        history = self.world / '.horizon-bot-uuids.json'
        # The second clone cannot be prepared because its stats destination is not a file.
        failed_uuid = str(wp.offline_uuid('Bot1'))
        failed_path = self.world / 'players' / 'stats' / f'{failed_uuid}.json'
        failed_path.mkdir()
        with self.assertRaisesRegex(RuntimeError, 'could not prepare Bot1: stats sidecar is not a file'):
            wp.assign(self.world, 2)
        self.assertTrue(history.is_file())
        self.assertEqual(json.loads(history.read_text()), [str(wp.offline_uuid('Bot0'))])
        self.assertFalse((self.world / 'players' / 'data' / f'{failed_uuid}.dat').exists())
        # The successful earlier clone is not a player source on retry under a new name.
        again = wp.assign(self.world, 1, prefix='Clone')
        self.assertEqual(again['Clone0']['source'], self.players[4])
        self.assertEqual(set(json.loads(history.read_text())),
                         {str(wp.offline_uuid('Bot0')), str(wp.offline_uuid('Clone0'))})

    def test_invalid_prior_bot_history_fails_before_preparing_players(self):
        history = self.world / '.horizon-bot-uuids.json'
        originals = {p: p.read_bytes() for p in (self.world / 'players').rglob('*') if p.is_file()}
        for invalid in ('not JSON', '{}', '[1]', '["not-a-uuid"]',
                        '["EE2337BD-EF1B-3585-94AD-53FCD1977DD2"]',
                        '["00000000-0000-4000-8000-000000000001"]'):
            with self.subTest(invalid=invalid):
                history.write_text(invalid)
                result = subprocess.run(
                    [sys.executable, str(wp.ROOT / 'tools' / 'world_players.py'), str(self.world), '1'],
                    capture_output=True, text=True, timeout=15,
                )
                self.assertEqual(result.returncode, 1)
                self.assertIn('bot UUID history', result.stderr)
                self.assertEqual(history.read_text(), invalid)
                self.assertEqual({p: p.read_bytes() for p in (self.world / 'players').rglob('*')
                                  if p.is_file()}, originals)
                self.assertFalse((self.world.parent / 'bot-sources.json').exists())

    def test_nonfile_and_linked_prior_bot_history_are_refused(self):
        history = self.world / '.horizon-bot-uuids.json'
        history.mkdir()
        with self.assertRaisesRegex(RuntimeError, 'bot UUID history'):
            wp.assign(self.world, 1)
        history.rmdir()
        external = self.world.parent / 'synthetic-history.json'
        external.write_text('[]')
        try:
            history.symlink_to(external)
        except (OSError, NotImplementedError):
            self.skipTest('file symlinks unavailable')
        with self.assertRaisesRegex(RuntimeError, 'bot UUID history'):
            wp.assign(self.world, 1)
        self.assertTrue(history.is_symlink())
        self.assertEqual(external.read_text(), '[]')
        self.assertFalse((self.world / 'players' / 'data' / f"{wp.offline_uuid('Bot0')}.dat").exists())

    def test_history_replace_failure_leaves_previous_history_intact(self):
        wp.assign(self.world, 1)
        history = self.world / '.horizon-bot-uuids.json'
        self.assertTrue(history.is_file())
        previous = history.read_bytes()
        replace = os.replace

        def denied(src, dest):
            if Path(dest) == history:
                raise PermissionError('synthetic history write failure')
            return replace(src, dest)

        with patch.object(os, 'replace', denied):
            with self.assertRaisesRegex(RuntimeError, 'bot UUID history.*fresh world copy'):
                wp.assign(self.world, 1, prefix='Clone')
        self.assertEqual(history.read_bytes(), previous)
        self.assertEqual({p.name for p in self.world.iterdir()}, {'players', history.name, '.horizon-bot-uuids.lock'})

    def test_preparation_and_history_failures_keep_both_reasons_for_callers(self):
        history = self.world / '.horizon-bot-uuids.json'
        failed_uuid = '51a4b33d-8b80-3bde-806f-de4086b03058'  # Java OfflinePlayer:Bot1
        (self.world / 'players' / 'stats' / f'{failed_uuid}.json').mkdir()
        replace = os.replace

        def denied(src, dest):
            if Path(dest) == history:
                raise PermissionError('synthetic history write failure')
            return replace(src, dest)

        with patch.object(os, 'replace', denied):
            with self.assertRaises(RuntimeError) as failure:
                wp.assign(self.world, 2)
        message = str(failure.exception)
        # server_bench records str(e), so both causes and the recovery advice must be in it.
        self.assertIn('could not prepare Bot1: stats sidecar is not a file', message)
        self.assertIn('could not write bot UUID history', message)
        self.assertIn('recreate a fresh world copy', message)

    def test_cli_missing_extra_and_history_failure_keep_both_reasons(self):
        history = self.world / '.horizon-bot-uuids.json'
        replace = os.replace

        def denied(src, dest):
            if Path(dest) == history:
                raise PermissionError('synthetic history write failure')
            return replace(src, dest)

        argv = ['world_players.py', str(self.world), '0', '--extra', 'Tester=minecraft:the_end',
                '--extra', 'Missing=minecraft:the_end']
        with patch.object(os, 'replace', denied), patch.object(sys, 'argv', argv):
            with self.assertRaises(SystemExit) as failure:
                wp.main()
        message = str(failure.exception)
        self.assertIn('no player left who was in minecraft:the_end for Missing', message)
        self.assertIn('could not write bot UUID history', message)
        self.assertIn('recreate a fresh world copy', message)
        self.assertFalse((self.world.parent / 'bot-sources.json').exists())

    def assert_failed_clone_close_preserves_destination(self, existing):
        data = self.world / 'players' / 'data'
        bot = 'ee2337bd-ef1b-3585-94ad-53fcd1977dd2'  # Java OfflinePlayer:Bot0
        destination = data / f'{bot}.dat'
        history = self.world / '.horizon-bot-uuids.json'
        if existing:
            wp.assign(self.world, 1)
            previous = destination.read_bytes()
            previous_history = history.read_bytes()
            # This clone would otherwise replace the old NBT with a different player's data.
            newest = data / f'{self.players[3]}.dat'
            os.utime(newest, (5000, 5000))
        originals = {p: p.read_bytes() for p in data.glob('*.dat') if p != destination}
        old_open, old_temp = Path.open, tempfile.NamedTemporaryFile
        failure_paths = []

        class CloseError:
            def __init__(self, file):
                self.file = file

            def __enter__(self):
                return self.file.__enter__()

            def __exit__(self, *exc):
                result = self.file.__exit__(*exc)
                if exc[0] is None:
                    # The bytes have been written and the underlying close completed;
                    # model an ordinary I/O close error reported to the caller.
                    failure_paths.append(Path(self.file.name))
                    raise OSError('synthetic close error')
                return result

        def fail_destination(path, *args, **kwargs):
            opened = old_open(path, *args, **kwargs)
            mode = kwargs.get('mode', args[0] if args else 'r')
            return CloseError(opened) if path == destination and mode == 'wb' else opened

        def fail_temp(*args, **kwargs):
            opened = old_temp(*args, **kwargs)
            if kwargs.get('mode') == 'wb' and kwargs.get('dir') == data:
                return CloseError(opened)
            return opened

        with patch.object(Path, 'open', fail_destination), patch.object(tempfile, 'NamedTemporaryFile', fail_temp):
            with self.assertRaisesRegex(RuntimeError, 'could not prepare Bot0: OSError'):
                wp.assign(self.world, 1)
        self.assertEqual(len(failure_paths), 1)
        self.assertEqual({p: p.read_bytes() for p in originals}, originals)
        if existing:
            self.assertEqual(destination.read_bytes(), previous)
            self.assertEqual(history.read_bytes(), previous_history)
        else:
            self.assertFalse(destination.exists())
            self.assertFalse(history.exists())
        # No temporary player data remains to be considered by a later rerun.
        self.assertEqual({p.name for p in data.iterdir()},
                         {p.name for p in originals} | ({destination.name} if existing else set()))
        again = wp.assign(self.world, 1, prefix='Clone')
        self.assertEqual(again['Clone0']['source'], self.players[3] if existing else self.players[4])

    def test_failed_close_does_not_leave_a_new_clone_as_source(self):
        self.assert_failed_clone_close_preserves_destination(existing=False)

    def test_failed_close_does_not_replace_previous_clone_data(self):
        self.assert_failed_clone_close_preserves_destination(existing=True)

    def test_reassigning_a_bot_synchronizes_each_optional_sidecar(self):
        old, new = self.players[4], self.players[3]
        bot = 'ee2337bd-ef1b-3585-94ad-53fcd1977dd2'  # Java OfflinePlayer:Bot0
        unrelated = str(wp.offline_uuid('Bot99'))
        folders = {sub: self.world / 'players' / sub for sub in ('stats', 'advancements')}
        old_records = {
            'stats': {'stats': {'minecraft:custom': {'minecraft:jump': 41}}, 'DataVersion': 5141},
            'advancements': {'minecraft:story/mine_stone': {'criteria': {'get_stone': '2026-01-01 00:00:00 +0000'},
                                                          'done': True}, 'DataVersion': 5141},
        }
        new_records = {
            'stats': {'stats': {'minecraft:custom': {'minecraft:jump': 7}}, 'DataVersion': 5141},
            'advancements': {'minecraft:story/mine_stone': {'criteria': {}, 'done': False}, 'DataVersion': 5141},
        }
        for sub, folder in folders.items():
            (folder / f'{old}.json').write_text(json.dumps(old_records[sub]))
            (folder / f'{unrelated}.json').write_text(json.dumps(old_records[sub]))

        def run_cli(expected_source):
            result = subprocess.run(
                [sys.executable, str(wp.ROOT / 'tools' / 'world_players.py'), str(self.world), '1'],
                capture_output=True, text=True, timeout=15,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            mapping = json.loads((self.world.parent / 'bot-sources.json').read_text())
            self.assertEqual(mapping['Bot0']['source'], expected_source)
            self.assertEqual(mapping['Bot0']['uuid'], bot)
            _, saved = wp.read_nbt((self.world / 'players' / 'data' / f'{bot}.dat').read_bytes())
            self.assertEqual(wp.field(saved, 'Marker')[1][2:],
                             b'marker4' if expected_source == old else b'marker3')
            self.assertEqual(wp.field(saved, 'UUID')[1][4:], uuid.UUID(bot).bytes)

        for present in ((), ('stats',), ('advancements',), ('stats', 'advancements')):
            with self.subTest(present=present):
                for sub, folder in folders.items():
                    source = folder / f'{new}.json'
                    if sub in present:
                        source.write_text(json.dumps(new_records[sub]))
                    else:
                        source.unlink(missing_ok=True)
                protected = {p: p.read_bytes() for p in (self.world / 'players').rglob('*')
                             if p.is_file() and p.stem != bot}
                os.utime(self.world / 'players' / 'data' / f'{old}.dat', (3000, 3000))
                os.utime(self.world / 'players' / 'data' / f'{new}.dat', (2000, 2000))
                run_cli(old)
                for sub, folder in folders.items():
                    self.assertEqual((folder / f'{bot}.json').read_bytes(),
                                     (folder / f'{old}.json').read_bytes())

                os.utime(self.world / 'players' / 'data' / f'{new}.dat', (4000, 4000))
                for _ in range(2):  # Reassign and then repeat with the same source.
                    run_cli(new)
                    for sub, folder in folders.items():
                        destination = folder / f'{bot}.json'
                        source = folder / f'{new}.json'
                        if sub in present:
                            self.assertEqual(destination.read_bytes(), source.read_bytes())
                        else:
                            self.assertFalse(destination.exists(), sub)
                    self.assertEqual({p: p.read_bytes() for p in (self.world / 'players').rglob('*')
                                      if p.is_file() and p.stem != bot}, protected)

    def test_linked_sidecar_directory_cannot_delete_external_bot_file(self):
        bot = 'ee2337bd-ef1b-3585-94ad-53fcd1977dd2'
        stats = self.world / 'players' / 'stats'
        external = self.world.parent / 'synthetic-original-stats'
        stats.rename(external)
        try:
            stats.symlink_to(external, target_is_directory=True)
        except (OSError, NotImplementedError):
            self.skipTest('directory symlinks unavailable')
        (external / f'{self.players[4]}.json').unlink()
        sentinel = external / f'{bot}.json'
        sentinel.write_text('external sentinel')
        before = {p.name: p.read_bytes() for p in external.iterdir()}
        result = subprocess.run(
            [sys.executable, str(wp.ROOT / 'tools' / 'world_players.py'), str(self.world), '1'],
            capture_output=True, text=True, timeout=15,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('outside the world copy', result.stderr)
        self.assertEqual({p.name: p.read_bytes() for p in external.iterdir()}, before)
        self.assertFalse((self.world / 'players' / 'data' / f'{bot}.dat').exists())
        self.assertFalse((self.world.parent / 'bot-sources.json').exists())

    def test_external_sidecar_file_links_are_rejected_before_clone(self):
        bot = 'ee2337bd-ef1b-3585-94ad-53fcd1977dd2'
        stats = self.world / 'players' / 'stats'
        source = stats / f'{self.players[4]}.json'
        destination = stats / f'{bot}.json'
        original = self.world.parent / 'synthetic-external.json'
        original.write_text('external sentinel')
        source_bytes = source.read_bytes()
        for link in (source, destination):
            with self.subTest(link=link.name):
                link.unlink(missing_ok=True)
                try:
                    link.symlink_to(original)
                except (OSError, NotImplementedError):
                    self.skipTest('file symlinks unavailable')
                result = subprocess.run(
                    [sys.executable, str(wp.ROOT / 'tools' / 'world_players.py'), str(self.world), '1'],
                    capture_output=True, text=True, timeout=15,
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('outside the world copy', result.stderr)
                self.assertEqual(original.read_text(), 'external sentinel')
                self.assertTrue(link.is_symlink())
                self.assertFalse((self.world / 'players' / 'data' / f'{bot}.dat').exists())
                self.assertFalse((self.world.parent / 'bot-sources.json').exists())
                link.unlink()
                source.write_bytes(source_bytes)

    def test_stale_sidecar_cleanup_failure_stops_preparation(self):
        bot = 'ee2337bd-ef1b-3585-94ad-53fcd1977dd2'
        stats = self.world / 'players' / 'stats'
        (stats / f'{self.players[4]}.json').unlink()
        # A non-file stale destination cannot be unlinked, even under root.
        (stats / f'{bot}.json').mkdir()
        result = subprocess.run(
            [sys.executable, str(wp.ROOT / 'tools' / 'world_players.py'), str(self.world), '1'],
            capture_output=True, text=True, timeout=15,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('could not prepare', result.stderr)
        self.assertFalse((self.world.parent / 'bot-sources.json').exists())

    def test_cleanup_oserror_is_not_silently_skipped(self):
        bot = 'ee2337bd-ef1b-3585-94ad-53fcd1977dd2'
        wp.assign(self.world, 1)
        data = self.world / 'players' / 'data' / f'{bot}.dat'
        previous = data.read_bytes()
        newest = self.players[3]
        os.utime(self.world / 'players' / 'data' / f'{newest}.dat', (3000, 3000))
        stats = self.world / 'players' / 'stats'
        (stats / f'{newest}.json').unlink()
        stale = stats / f'{bot}.json'
        unlink = Path.unlink

        def denied(path, *, missing_ok=False):
            if path == stale:
                raise PermissionError('synthetic read-only stale file')
            return unlink(path, missing_ok=missing_ok)

        with patch.object(Path, 'unlink', denied):
            with self.assertRaisesRegex(RuntimeError, 'could not prepare'):
                wp.assign(self.world, 1)
        self.assertEqual(data.read_bytes(), previous)
        self.assertTrue(stale.is_file())

    def test_a_profile_without_a_saved_position_is_not_used_as_a_spawn(self):
        newest = self.world / 'players' / 'data' / f'{self.players[4]}.dat'
        name, root = wp.read_nbt(newest.read_bytes())
        root[1][:] = [field for field in root[1] if field[1] != b'Pos']
        newest.write_bytes(wp.write_nbt(name, root))
        self.assertEqual(wp.assign(self.world, 1)['Bot0']['source'], self.players[3])

    def test_a_damaged_file_is_skipped(self):
        newest = self.world / 'players' / 'data' / f'{self.players[4]}.dat'
        newest.write_bytes(b'not gzip')
        os.utime(newest, (5000, 5000))
        result = wp.assign(self.world, 2)
        self.assertEqual([result['Bot0']['source'], result['Bot1']['source']], [self.players[3], self.players[2]])

    def test_bad_deflate_and_invalid_location_skip_to_next_valid_player(self):
        newest = self.world / 'players/data' / f'{self.players[4]}.dat'
        bot = str(wp.offline_uuid('Bot0'))
        good = newest.read_bytes()
        name, root = wp.read_nbt(good)
        # Gzip header is intact, but the DEFLATE block has the reserved BTYPE=3.
        # This raises zlib.error, not gzip.BadGzipFile.
        broken = bytearray(good)
        self.assertEqual(broken[:4], b'\x1f\x8b\x08\x00')
        broken[10] = (broken[10] & 0xf8) | 7

        def replaced(field_name, kind, value):
            items = [(kind, field_name, value) if n == field_name else (k, n, v)
                     for k, n, v in root[1]]
            return wp.write_nbt(name, ('compound', items))

        doubles = lambda values: ('list', 6, [struct.pack('>d', v) for v in values])
        cases = {
            'bad-deflate': bytes(broken),
            'pos-string': replaced(b'Pos', 8, b'\x00\x03bad'),
            'pos-longs': replaced(b'Pos', 9, ('list', 4, [struct.pack('>q', v) for v in (10, 64, 10)])),
            'pos-short-list': replaced(b'Pos', 9, doubles((1, 2))),
            'pos-long-list': replaced(b'Pos', 9, doubles((1, 2, 3, 4))),
            'pos-infinity': replaced(b'Pos', 9, doubles((1, 2, float('inf')))),
            'pos-nan': replaced(b'Pos', 9, doubles((1, 2, float('nan')))),
            'dimension-int': replaced(b'Dimension', 3, struct.pack('>i', 0x6162)),
            'dimension-compound': replaced(b'Dimension', 10, ('compound', [])),
            'dimension-empty': replaced(b'Dimension', 8, b'\x00\x00'),
        }
        for label, raw in cases.items():
            with self.subTest(label=label):
                newest.write_bytes(raw)
                os.utime(newest, (5000, 5000))
                originals = {p: p.read_bytes() for p in (self.world / 'players').rglob('*')
                             if p.is_file() and p.stem != bot}
                result = subprocess.run(
                    [sys.executable, str(wp.ROOT / 'tools/world_players.py'), str(self.world), '1'],
                    capture_output=True, text=True, timeout=15,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn('skip a damaged player file', result.stderr)
                mapping = json.loads((self.world.parent / 'bot-sources.json').read_text())
                self.assertEqual(mapping['Bot0']['source'], self.players[3])
                self.assertEqual(mapping['Bot0']['pos'], [1, 2, 3])
                self.assertEqual(mapping['Bot0']['dim'], 'minecraft:the_nether')
                self.assertEqual(wp.field(self.saved('Bot0'), 'Marker')[1][2:], b'marker3')
                self.assertEqual({p: p.read_bytes() for p in originals}, originals)

    def test_describe_validates_counted_dimension_but_allows_missing_fields(self):
        self.assertEqual(wp.describe(('compound', [])), (None, None))
        _, root = wp.read_nbt(player_file((1, 2, 3), 'minecraft:the_end', 'valid'))
        self.assertEqual(wp.describe(root), ((1, 2, 3), 'minecraft:the_end'))
        for malformed in (b'\x00', b'\x00\x02a', b'\x00\x01ab'):
            with self.subTest(malformed=malformed):
                with self.assertRaises(ValueError):
                    wp.describe(('compound', [(8, b'Dimension', malformed)]))

    def test_a_world_inside_the_repository_is_refused(self):
        self.assertTrue(wp.in_repository(wp.ROOT / 'tools' / 'not-ignored-world'))
        self.assertFalse(wp.in_repository(self.world))


if __name__ == '__main__':
    unittest.main()
