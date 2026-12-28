"""tools/recording_fit.py: an earlier recording gets the names of this commit, and never another function's counts."""
import unittest

from tools import recording_fit

# Crates as rustc numbers them, in a recording made for these tests (the numbers are real ones of two Horizon commits).
CLIENT, CLIENT_NOW = "epNMHx8S7as", "boQRIcs01Ah"
HASH, HASH_BUILT = "gsG4qiC0L", "3BTM885nGDo"
CORE = "kADBYZwJmSU"


def function(name, shape="11", counts=("5", "0")):
    return [name, "# Func Hash:", shape, "# Num Counters:", str(len(counts)), "# Counter Values:", *counts, ""]


def recording(*functions):
    return "\n".join(["# IR level Instrumentation Flag", ":ir", *(line for one in functions for line in one)])


def unit(number, which):
    return f"game.{recording_fit.long(number):x}-cgu.{which};"


class RecordingFitTests(unittest.TestCase):
    def fit(self, text, crates, standard=()):
        fitted, unclear = recording_fit.corrected(text, crates, {CORE, *standard})
        lines = fitted.split("\n")
        starts = [at - 1 for at, line in enumerate(lines) if line == "# Func Hash:"]
        return {(lines[at], lines[at + 2]): lines[at + 3:end] for at, end in zip(starts, [*starts[1:], len(lines)])}, unclear

    def test_the_numbers_are_rustc_s_own(self):
        # ab_glyph 0.2.33 in Horizon 5bec7ec909: in a unit's name, and in a function's.
        self.assertEqual(recording_fit.short(0xBD372CC05D70519A), "gfbLCBaMfbO")
        self.assertEqual(recording_fit.long("gfbLCBaMfbO"), 0xBD372CC05D70519A)

    def test_a_renumbered_crate_is_found_under_its_present_number(self):
        old = f"_RINvNtCs{CORE}_4core3ptr4dropNtCs{CLIENT}_4game3MobE"
        fitted, unclear = self.fit(recording(function(old), function("main", "7")), {"game": {CLIENT_NOW: "lib"}})
        self.assertEqual(set(fitted), {(old.replace(CLIENT, CLIENT_NOW), "11"), ("main", "7")})
        self.assertEqual(unclear, [])

    def test_places_in_a_name_move_with_a_longer_number(self):
        # rustc's own names of one function in two Horizon commits: `B11_` points behind the longer number, `B2_` before it.
        old = "_RINvNtNtCsNVSoZTQHKD_14horizon_client4game3tnt15tnt_blast_ownerNCNvMB2_NtB4_4Game15set_blast_owner0NCB11_s_0EB6_"
        now = "_RINvNtNtCsgOJgR1uYSK8_14horizon_client4game3tnt15tnt_blast_ownerNCNvMB2_NtB4_4Game15set_blast_owner0NCB12_s_0EB6_"
        body = [*function("caller")[:-1], "# Num Value Kinds:", "1", "# ValueKind = IPVK_IndirectCallTarget:", "0", "1", "1",
                f"{old}:42", ""]
        fitted, _ = self.fit(recording(function(old), body), {"horizon_client": {"gOJgR1uYSK8": "lib"}})
        self.assertEqual(set(fitted), {(now, "11"), ("caller", "11")})
        self.assertIn(f"{now}:42", fitted["caller", "11"])

    def test_a_type_whose_name_looks_like_a_crate_is_no_crate(self):
        name = f"_RNvXs_NtCs{CLIENT}_4game5machoNtB4_6CsSlotNtNtCs{CORE}_4core3fmt7Display3fmt"
        fitted, _ = self.fit(recording(function(name)), {"game": {CLIENT_NOW: "lib"}})
        self.assertEqual(set(fitted), {(name.replace(CLIENT, CLIENT_NOW), "11")})

    def test_called_functions_in_a_body_are_renamed_too(self):
        body = [*function("caller")[:-1], "# Num Value Kinds:", "1", "# ValueKind = IPVK_IndirectCallTarget:", "0", "1", "1",
                f"_RNvCs{CLIENT}_4game4tick:42", ""]
        called = function(f"_RNvCs{CLIENT}_4game4tick")
        fitted, _ = self.fit(recording(body, called), {"game": {CLIENT_NOW: "lib"}})
        self.assertIn(f"_RNvCs{CLIENT_NOW}_4game4tick:42", fitted["caller", "11"])

    def test_a_function_that_ran_is_known_in_every_unit_of_its_crate(self):
        name = f"_RNvCs{CLIENT}_4game4tick"
        text = recording(function(unit(CLIENT, "00") + name), function(unit(CLIENT, "01") + "other", "3", ("0",)))
        fitted, _ = self.fit(text, {"game": {CLIENT_NOW: "lib"}})
        now = name.replace(CLIENT, CLIENT_NOW)
        self.assertEqual(set(fitted), {(unit(CLIENT_NOW, "00") + now, "11"), (unit(CLIENT_NOW, "01") + now, "11"),
                                       (unit(CLIENT_NOW, "01") + "other", "3")})

    def test_the_standard_library_s_own_crates_keep_their_number(self):
        names = [f"_RNvCs{number}_9hashbrown3new" for number in (HASH, HASH_BUILT)]
        fitted, unclear = self.fit(recording(*map(function, names)), {"hashbrown": {CLIENT_NOW: "lib"}}, [HASH_BUILT])
        self.assertEqual({name for name, _ in fitted}, {names[0].replace(HASH, CLIENT_NOW), names[1]})
        self.assertEqual(unclear, [])

    def test_a_library_and_a_program_of_one_name_are_not_mixed_up(self):
        library, program = f"_RNvNtCs{CLIENT}_4game4mobs4tick", f"_RNvCs{HASH}_4game4main"
        fitted, _ = self.fit(recording(function(library), function(program)), {"game": {CLIENT_NOW: "bin", HASH_BUILT: "lib"}})
        self.assertEqual({name for name, _ in fitted}, {library.replace(CLIENT, HASH_BUILT), program.replace(HASH, CLIENT_NOW)})

    def test_two_versions_of_a_crate_that_both_changed_are_left_alone(self):
        names = [f"_RNvNtCs{number}_4sha13raw3new" for number in (CLIENT, HASH)]
        fitted, unclear = self.fit(recording(*map(function, names)), {"sha1": {CLIENT_NOW: "lib", HASH_BUILT: "lib"}})
        self.assertEqual({name for name, _ in fitted}, set(names))
        self.assertEqual(unclear, ["sha1"])

    def test_a_recording_of_another_rust_or_system_is_refused(self):
        with self.assertRaises(SystemExit):
            self.fit(recording(function("_RNvNtCs1OISzR24nbQ_4core3ptr4drop")), {})
        with self.assertRaises(SystemExit):
            self.fit(recording(), {})


if __name__ == "__main__":
    unittest.main()
