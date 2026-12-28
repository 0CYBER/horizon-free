"""Make the recording of an earlier commit fit this one (tools/tuned_build.py --recording).

The compiler finds a function's counts by its name, and by the shape of its code. The name holds a number for each crate,
which cargo changes with any of the crate's dependencies: half a day of Horizon's commits renamed the game's own crates, and
only 38% of the functions that ran still had their counts. With the numbers corrected it was 95%.

A function whose code changed since the recording is compiled without counts, as in a normal build.
"""
import re
import subprocess
from collections import defaultdict
from pathlib import Path

DIGITS = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"
# `Cs3BTM885nGDo_9hashbrown`: the crate's number, the length of its name, and the name (after a `_` when it needs one).
# What follows is only looked at: a function's name can hold many crates.
# 64 bits need 11 digits at most: what is longer is a word of Horizon's or another crate's that has a "Cs" in it.
CRATE = re.compile(r"Cs([0-9A-Za-z]{1,11})_(\d+)_?(?=([A-Za-z0-9_]+))")
NUMBER = re.compile(r"(?<=Cs)[0-9A-Za-z]{1,11}(?=_\d)")
# `horizon_client.c3e46eb22a402c26-cgu.05;` before a function that only its own unit can see: the same number, and the unit.
UNIT = re.compile(r"([A-Za-z0-9_]+)\.([0-9a-f]+)-cgu\.(\d+);")


class Symbol:
    """The places in a function's name (after its `_R`) that hold a crate's number or point back to an earlier place.

    `B3_` stands for what began at the fifth character. So such places have to be found among everything else that a name can
    hold, and changed too when a crate's number gets longer or shorter. The rules of rustc's names:
    https://doc.rust-lang.org/rustc/symbol-mangling/v0.html
    """

    def __init__(self, text: str):
        self.text, self.at = text, 0
        # Each number's start and end, and whether it is a crate's.
        self.places: list[tuple[int, int, bool]] = []
        self.path()
        if self.next().isupper():
            # The crate that needed this copy of a generic function.
            self.path()
        if self.next() not in ("", ".", "$"):
            raise ValueError(f"not a function's name: {text}")

    def next(self) -> str:
        return self.text[self.at:self.at + 1]

    def take(self, wanted: str) -> bool:
        if self.next() and self.next() in wanted:
            self.at += 1
            return True
        return False

    def need(self, wanted: str) -> None:
        if not self.take(wanted):
            raise ValueError(f"no {wanted} at {self.at}: {self.text}")

    def number(self) -> tuple[int, int]:
        start, self.at = self.at, self.text.index("_", self.at) + 1
        return start, self.at - 1

    def until_end(self, part) -> None:
        while not self.take("E"):
            part()

    def identifier(self) -> None:
        if self.take("s"):
            self.number()
        self.plain_identifier()

    def plain_identifier(self) -> None:
        self.take("u")
        start = self.at
        # A "0" is a whole length: another one after it is the next name's.
        if not self.take("0"):
            while self.next().isdigit():
                self.at += 1
        size = int(self.text[start:self.at])
        self.take("_")
        self.at += size

    def back(self) -> bool:
        if not self.take("B"):
            return False
        self.places.append((*self.number(), False))
        return True

    def path(self) -> None:
        if self.back():
            return
        kind = self.next()
        self.need("CMXYNI")
        if kind == "C":
            if self.take("s"):
                self.places.append((*self.number(), True))
            self.plain_identifier()
        elif kind in "MX":
            if self.take("s"):
                self.number()
            self.path()
            self.type()
            if kind == "X":
                self.path()
        elif kind == "Y":
            self.type()
            self.path()
        elif kind == "N":
            self.at += 1
            self.path()
            self.identifier()
        else:
            self.path()
            self.until_end(self.argument)

    def argument(self) -> None:
        if self.take("L"):
            self.number()
        elif self.take("K"):
            self.constant()
        else:
            self.type()

    def type(self) -> None:
        if self.next().islower():
            self.at += 1
        elif self.take("A"):
            self.type()
            self.constant()
        elif self.take("SPO"):
            self.type()
        elif self.take("RQ"):
            if self.take("L"):
                self.number()
            self.type()
        elif self.take("T"):
            self.until_end(self.type)
        elif self.take("F"):
            if self.take("G"):
                self.number()
            self.take("U")
            if self.take("K") and not self.take("C"):
                self.plain_identifier()
            self.until_end(self.type)
            self.type()
        elif self.take("D"):
            if self.take("G"):
                self.number()
            self.until_end(self.dynamic_trait)
            self.need("L")
            self.number()
        else:
            self.path()

    def dynamic_trait(self) -> None:
        self.path()
        while self.take("p"):
            self.plain_identifier()
            self.type()

    def constant(self) -> None:
        if self.take("p") or self.back():
            return
        if self.take("RQ"):
            self.constant()
        elif self.take("AT"):
            self.until_end(self.constant)
        elif self.take("V"):
            self.path()
            if self.take("T"):
                self.until_end(self.constant)
            elif self.take("S"):
                self.until_end(self.field)
            else:
                self.need("U")
        else:
            self.need("abcdefghijlmnostxy")
            self.number()

    def field(self) -> None:
        self.identifier()
        self.constant()


def renumbered(name: str, new: dict[str, str]) -> str:
    """A function's name, from its `_R` on, with the crates' new numbers."""
    simple = NUMBER.sub(lambda number: new.get(number[0], number[0]), name)
    if len(simple) == len(name):
        return simple
    try:
        places = Symbol(name[2:]).places
    except (ValueError, IndexError):
        # A kind of name that these rules don't know keeps its old numbers, so the compiler finds no counts for it.
        return name
    text, copied, moved = name[2:], 0, []
    result = ""
    for start, end, is_crate in places:
        old = text[start:end]
        if is_crate:
            number = new.get(old, old)
        else:
            # Without digits it is the first place, "0" is the second, and so on.
            target = long(old) - 1 if old else 0
            target += sum(change for place, change in moved if place <= target)
            number = short(target + 1) if target else ""
        result += text[copied:start] + number
        copied = end
        moved.append((end, len(number) - len(old)))
    return name[:2] + result + text[copied:]


def short(number: int) -> str:
    """A crate's number as rustc writes it in a function's name: in base 62, less two."""
    number, text = number - 2, ""
    while True:
        number, digit = divmod(number, 62)
        text = DIGITS[digit] + text
        if not number:
            return text


def long(text: str) -> int:
    number = 0
    for digit in text:
        number = number * 62 + DIGITS.index(digit)
    return number + 2


def read_numbers(folder: Path) -> dict[str, dict[str, str]]:
    """What crate_numbers.rs noted: for each crate's name its numbers, and whether each is a library or a program."""
    crates = defaultdict(dict)
    for file in folder.glob("*.number"):
        name, number, kind = file.read_text(encoding="utf-8").split()
        crates[name][short(int(number, 16))] = kind
    return crates


def standard_numbers(folder: Path) -> set[str]:
    """The numbers of the crates in Rust's own library, which comes built."""
    return {number.decode() for file in folder.glob("*.rlib")
            for number in re.findall(NUMBER.pattern.encode(), file.read_bytes())}


def new_numbers(names: list[str], crates: dict[str, dict[str, str]], standard: set[str]) -> tuple[dict[str, str], list[str]]:
    """The present number for each number in `names` that is out of date, and the crates where it isn't clear."""
    old, modules = defaultdict(set), set()
    for name in names:
        for number, size, rest in CRATE.findall(name):
            crate, inside = rest[:int(size)], rest[int(size):]
            old[crate].add(number)
            if inside[:1].isdigit() and not inside.startswith("4main"):
                modules.add(number)
    if "core" in old and not old["core"] <= standard:
        raise SystemExit("the recording was made with another version of Rust, or on another system: make a new one")
    new, unclear = {}, []
    for crate, numbers in old.items():
        present = crates.get(crate, {})
        gone, came = numbers - set(present) - standard, set(present) - numbers
        if len(gone) == len(came) == 1:
            new[gone.pop()] = came.pop()
        elif len(gone) == len(came) == 2 and len(gone & modules) == 1 and {present[number] for number in came} == {"bin", "lib"}:
            # A package's library and program share its name. The program has nothing of its own but `main`.
            for number in came:
                new[next(iter(gone & modules if present[number] == "lib" else gone - modules))] = number
        elif gone and came:
            unclear.append(crate)
    return new, unclear


def corrected(text: str, crates: dict[str, dict[str, str]], standard: set[str]) -> tuple[str, list[str]]:
    """A recording as llvm-profdata's text, with the crates' present numbers; and the crates where they aren't clear."""
    lines = text.split("\n")
    starts = [at - 1 for at, line in enumerate(lines) if line == "# Func Hash:"]
    if not starts:
        raise SystemExit("the recording is empty")
    names = [lines[start] for start in starts]
    new, unclear = new_numbers(names, crates, standard)
    units = defaultdict(set)
    for name in names:
        if unit := UNIT.match(name):
            units[unit[1]].add(unit[3])
    long_numbers = {f"{long(old):x}": f"{long(number):x}" for old, number in new.items()}

    def renamed(line: str) -> str:
        if (start := line.find("_R")) >= 0:
            # A called function has the number of its calls after it: `_RNvC4game4tick:42`.
            name, colon, calls = line[start:].partition(":")
            line = line[:start] + renumbered(name, new) + colon + calls
        unit = UNIT.match(line)
        return f"{unit[1]}.{long_numbers.get(unit[2], unit[2])}{line[unit.end(2):]}" if unit else line

    # A function's lines: its name, then "# Func Hash:", the hash, "# Num Counters:", their number, a line, the counters.
    functions = [[renamed(line) if "Cs" in line or "-cgu." in line else line for line in lines[start:end]]
                 for start, end in zip(starts, [*starts[1:], len(lines)])]
    known = {(function[0], function[2]) for function in functions}
    result = lines[:starts[0]]
    for function in functions:
        result += function
        # An edit elsewhere in a crate can move a function to another of its units.
        if (unit := UNIT.match(function[0])) and any(count != "0" for count in function[6:6 + int(function[4])]):
            for number in sorted(units[unit[1]]):
                name = function[0][:unit.start(3)] + number + function[0][unit.end(3):]
                if (name, function[2]) not in known:
                    known.add((name, function[2]))
                    result += [name, *function[1:]]
    return "\n".join(result), unclear


def fit(recording: Path, out: Path, profdata: Path, numbers: Path, library: Path) -> None:
    """Write `recording` to `out` with the numbers that crate_numbers.rs noted in `numbers`. `library` holds Rust's own."""
    text = subprocess.run([profdata, "merge", "--text", recording, "-o", "-"], check=True, capture_output=True,
                          encoding="utf-8").stdout
    text, unclear = corrected(text, read_numbers(numbers), standard_numbers(library))
    if unclear:
        print(f"compiled without counts, as their numbers aren't clear: {', '.join(unclear)}", flush=True)
    plain = out.with_suffix(".txt")
    plain.write_text(text, encoding="utf-8", newline="\n")
    subprocess.run([profdata, "merge", plain, "-o", out], check=True)
    plain.unlink()
