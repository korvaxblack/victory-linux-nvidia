"""Tests of the harness scripts and the static passes' pure parts: python3 -m unittest (in scripts/linux/re)"""

import contextlib
import io
import os
import re
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import time
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
GHIDRA = os.path.join(HERE, "ghidra")
REPO = os.path.abspath(os.path.join(HERE, "..", "..", ".."))
sys.path.insert(0, HERE)
sys.path.insert(0, GHIDRA)
import dccore  # noqa: E402
import diff_builds  # noqa: E402
import facts  # noqa: E402
import fpcore  # noqa: E402
import threads  # noqa: E402


def write(dir_, name, text, mode="w"):
    path = os.path.join(dir_, name)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, mode) as f:
        f.write(text)
    return path


def clean_env(**extra):
    """The environment without the switches and Wine settings the scripts set or read."""
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("VICTORY_", "WINE", "VKD3D_", "DXVK_", "VL_", "RE_"))
           and k not in ("FRAMES", "PLAY_STAMP", "PLAY_SH", "GHIDRA_HOME")}
    env.update(extra)
    return env


def run(argv, env, expect=None):
    done = subprocess.run(argv, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60)
    if expect is not None:
        assert done.returncode == expect, (done.returncode, done.stdout, done.stderr)
    return done


def tmpdir(test):
    d = tempfile.mkdtemp()
    test.addCleanup(shutil.rmtree, d, True)
    return os.path.realpath(d)


# -- session.sh ----------------------------------------------------------------------------------------------------

SESSION = os.path.join(HERE, "session.sh")


class Session(unittest.TestCase):
    def setUp(self):
        self.d = tmpdir(self)
        self.keys = write(self.d, "keys.txt", "0123456789abcdef\n")
        self.table = write(self.d, "table.toml", "format = 1\n")
        self.dir = os.path.join(self.d, "s")
        self.env = clean_env(VL_HOME=os.path.join(self.d, "vl"))

    def dry(self, *args, expect=0):
        done = run(["bash", SESSION, "--dry-run", "--spot", "harbour-day", "--scene", "drive", "--dir", self.dir,
                    *args], self.env, expect)
        return done.stdout.splitlines()

    def test_the_dry_run_sets_exactly_the_switches_asked(self):
        base = f"VICTORY_RE={self.dir}"
        cases = [
            (["--mem"], [base, "VICTORY_RE_MEM=1"]),
            (["--frame"], [base, "VICTORY_RE_FRAME=1"]),
            (["--frames", "every:60"], [base, "VICTORY_RE_FRAME=1", "VICTORY_RE_FRAMES=every:60"]),
            (["--frames", "100,200,300"], [base, "VICTORY_RE_FRAME=1", "VICTORY_RE_FRAMES=100,200,300"]),
            (["--read", self.keys], [base, f"VICTORY_RE_READ={self.keys}"]),
            (["--read", self.keys, "--read-open-ms", "20", "--read-force"],
             [base, f"VICTORY_RE_READ={self.keys}", "VICTORY_RE_READ_FORCE=1", "VICTORY_RE_READ_OPEN_MS=20"]),
            (["--table", self.table], [base, "VICTORY_RE_CHECK=1", f"VICTORY_RE_TABLE={self.table}"]),
            (["--mem", "--chain-depth", "3", "--chain-maps"],
             [base, "VICTORY_RE_CHAIN_DEPTH=3", "VICTORY_RE_CHAIN_MAPS=1", "VICTORY_RE_MEM=1"]),
            (["--mem", "--frame", "--read", self.keys, "--table", self.table],
             [base, "VICTORY_RE_CHECK=1", "VICTORY_RE_FRAME=1", "VICTORY_RE_MEM=1", f"VICTORY_RE_READ={self.keys}",
              f"VICTORY_RE_TABLE={self.table}"]),
        ]
        for args, want in cases:
            with self.subTest(args=args):
                self.assertEqual(self.dry(*args), want)
        # Nothing is made by a dry run.
        self.assertFalse(os.path.exists(self.dir))

    def test_input_files_are_named_by_their_absolute_path(self):
        os.symlink(self.keys, os.path.join(self.d, "link.txt"))
        env = dict(self.env)
        done = subprocess.run(["bash", SESSION, "--dry-run", "--spot", "a", "--scene", "b", "--dir", "s", "--read",
                               "link.txt"], env=env, cwd=self.d, capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout.splitlines(), [f"VICTORY_RE={self.d}/s", f"VICTORY_RE_READ={self.keys}"])

    def test_wrong_asks_are_refused(self):
        self.dry(expect=2)  # no recorder
        self.dry("--read-force", "--mem", expect=2)  # without --read
        self.dry("--read-open-ms", "5", "--mem", expect=2)
        self.dry("--chain-depth", "7", "--mem", expect=2)
        self.dry("--frames", "every:0", expect=2)
        self.dry("--frames", "1;rm", expect=2)
        self.dry("--read", os.path.join(self.d, "none.txt"), expect=1)
        self.dry("--bogus", expect=2)
        for spot in ("", "Harbour", "a b", "x" * 33, "-a", "a/b"):
            with self.subTest(spot=spot):
                run(["bash", SESSION, "--dry-run", "--spot", spot, "--scene", "drive", "--mem", "--dir", self.dir],
                    self.env, 2)

    def test_a_folder_inside_the_checkout_is_refused(self):
        checkout = os.path.join(self.d, "checkout")
        write(checkout, ".victory-root", "")
        done = run(["bash", SESSION, "--dry-run", "--spot", "a", "--scene", "b", "--mem", "--dir",
                    os.path.join(checkout, "deep", "s")], self.env, 1)
        self.assertIn("inside the checkout", done.stderr)
        # This repository's own checkout too.
        run(["bash", SESSION, "--dry-run", "--spot", "a", "--scene", "b", "--mem", "--dir",
             os.path.join(REPO, "target", "re-session")], self.env, 1)

    def fake_play(self, status):
        seen = os.path.join(self.d, "seen.txt")
        path = write(self.d, "play.sh", "#!/usr/bin/env bash\n"
                     f"env | grep -E '^VICTORY_RE' | sort > {seen}\n"
                     f"echo \"$PLAY_STAMP\" >> {seen}\n"
                     f"exit {status}\n")
        os.chmod(path, 0o755)
        return path, seen

    def test_a_run_hands_play_sh_exactly_its_switches_and_writes_session_toml(self):
        play, seen = self.fake_play(3)
        env = dict(self.env, PLAY_SH=play, RE_STAMP="20261203-120000")
        done = run(["bash", SESSION, "--spot", "harbour-day", "--scene", "drive", "--mem", "--table", self.table,
                    "--dir", self.dir], env, 3)
        with open(seen) as f:
            lines = f.read().splitlines()
        self.assertEqual(lines[:-1], [f"VICTORY_RE={self.dir}", "VICTORY_RE_CHECK=1", "VICTORY_RE_MEM=1",
                                      f"VICTORY_RE_TABLE={self.table}"])
        self.assertEqual(lines[-1], "re-20261203-120000-harbour-day-drive")
        with open(os.path.join(self.dir, "session.toml")) as f:
            toml = f.read()
        self.assertIn("spot = \"harbour-day\"\n", toml)
        self.assertIn("scene = \"drive\"\n", toml)
        self.assertIn("recorders = [\"table\", \"mem\"]\n", toml)
        self.assertIn("status = 3\n", toml)
        self.assertIn("ended = \"", toml)
        self.assertIn(f"VICTORY_RE_TABLE = \"{self.table}\"\n", toml)
        self.assertIn("session.toml (status 3)", done.stdout)
        if sys.version_info >= (3, 11):
            import tomllib
            parsed = tomllib.loads(toml)
            self.assertEqual(parsed["switches"]["VICTORY_RE_MEM"], "1")
            self.assertEqual(parsed["format"], 1)
        # The folder is its owner's only.
        self.assertEqual(stat.S_IMODE(os.stat(self.dir).st_mode), 0o700)
        # A second session into the same folder is refused.
        run(["bash", SESSION, "--spot", "a", "--scene", "b", "--mem", "--dir", self.dir], env, 1)

    def test_a_switch_set_already_stops_the_run(self):
        play, seen = self.fake_play(0)
        env = dict(self.env, PLAY_SH=play, VICTORY_RE_MEM="1")
        done = run(["bash", SESSION, "--spot", "a", "--scene", "b", "--frame", "--dir", self.dir], env, 1)
        self.assertIn("VICTORY_RE_MEM", done.stderr)
        self.assertFalse(os.path.exists(seen))

    def test_play_shs_own_variables_reach_it_as_the_caller_set_them(self):
        # FRAMES=1 is what makes play.sh write the frame log and the threads file the report reads. session.sh
        # once kept --frames in a variable of that name and emptied it, so no session had either (session J).
        seen = os.path.join(self.d, "env.txt")
        play = write(self.d, "play.sh", "#!/usr/bin/env bash\n"
                     "for v in FRAMES PRELOAD PROTON GAME_EXE VICTORY_RE_FRAMES; do echo \"$v=${!v-unset}\"; done"
                     f" > {seen}\n")
        os.chmod(play, 0o755)
        env = dict(self.env, PLAY_SH=play, RE_STAMP="t", FRAMES="1", PRELOAD="0", PROTON="/p", GAME_EXE="/g")
        run(["bash", SESSION, "--spot", "a", "--scene", "b", "--mem", "--frames", "every:60", "--dir", self.dir],
            env, 0)
        with open(seen) as f:
            self.assertEqual(f.read().splitlines(), ["FRAMES=1", "PRELOAD=0", "PROTON=/p", "GAME_EXE=/g",
                                                     "VICTORY_RE_FRAMES=every:60"])

    def test_no_name_session_sh_sets_is_one_play_sh_takes_from_its_caller(self):
        # A variable the caller exported keeps its export when a script assigns it: every name session.sh (or
        # lib.sh) sets reaches play.sh with session.sh's value. Only names play.sh sets itself before it reads
        # them may be shared (DRY, SCRIPT_DIR and STAMP; VL_HOME, set alike in both from the same default).
        def assigned(text):
            return set(re.findall(r"^\s*([A-Z_][A-Z0-9_]*)=", text, re.M))
        with open(SESSION) as f:
            ours = assigned(f.read())
        with open(os.path.join(HERE, "lib.sh")) as f:
            lib = f.read()
        ours |= assigned(lib)
        with open(os.path.join(REPO, "scripts", "linux", "play.sh")) as f:
            play = f.read()
        read = set(re.findall(r"\$\{?([A-Z_][A-Z0-9_]*)", play))
        shared = ours & read
        self.assertLessEqual(shared, assigned(play), shared - assigned(play))
        self.assertEqual(shared, {"DRY", "SCRIPT_DIR", "STAMP", "VL_HOME"})
        line = 'VL_HOME="${VL_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/victory-linux}"'
        self.assertIn("\n" + line + "\n", lib)
        self.assertIn("\n" + line + "\n", play)


class PlaySh(unittest.TestCase):
    def test_the_harness_paths_are_handed_to_wine(self):
        # play.sh's one change: VICTORY_RE, VICTORY_RE_READ and VICTORY_RE_TABLE join its Unix-to-Wine path loop.
        d = tmpdir(self)
        env = clean_env(PROTON=os.path.join(d, "proton"), GAME_EXE=os.path.join(d, "game.exe"),
                        VL_HOME=os.path.join(d, "vl"), VICTORY_RE=os.path.join(d, "s"),
                        VICTORY_RE_READ=os.path.join(d, "keys.txt"), VICTORY_RE_TABLE="already\\windows.toml",
                        VICTORY_RE_MEM="1")
        done = run(["bash", os.path.join(REPO, "scripts", "linux", "play.sh"), "--dry-run"], env, 0)
        lines = set(done.stdout.splitlines())
        z = "Z:" + d.replace("/", "\\")
        self.assertIn(f"VICTORY_RE={z}\\s", lines)
        self.assertIn(f"VICTORY_RE_READ={z}\\keys.txt", lines)
        self.assertIn("VICTORY_RE_TABLE=already\\windows.toml", lines)  # not a Unix path: as it was
        self.assertIn("VICTORY_RE_MEM=1", lines)  # not a path

    def test_the_data_and_cache_folders_are_handed_to_wine(self):
        # A test save kept apart from the owner's own: VICTORY_DATA_DIR given as a Linux path reaches the
        # launcher as Wine's name for it, in the same loop; so does VICTORY_CACHE_DIR. Neither is set otherwise.
        d = tmpdir(self)
        play = os.path.join(REPO, "scripts", "linux", "play.sh")
        base = dict(PROTON=os.path.join(d, "proton"), GAME_EXE=os.path.join(d, "game.exe"),
                    VL_HOME=os.path.join(d, "vl"))
        z = "Z:" + d.replace("/", "\\")
        env = clean_env(VICTORY_DATA_DIR=os.path.join(d, "saves", "street"), VICTORY_CACHE_DIR=os.path.join(d, "c"),
                        VICTORY_RECORD=os.path.join(d, "captures"), **base)
        lines = set(run(["bash", play, "--dry-run"], env, 0).stdout.splitlines())
        self.assertIn(f"VICTORY_DATA_DIR={z}\\saves\\street", lines)
        self.assertIn(f"VICTORY_CACHE_DIR={z}\\c", lines)
        self.assertIn(f"VICTORY_RECORD={z}\\captures", lines)  # the frame recorder's folder, for the prune proof
        # A Windows path is left as it was.
        env = clean_env(VICTORY_DATA_DIR="D:\\saves", **base)
        lines = set(run(["bash", play, "--dry-run"], env, 0).stdout.splitlines())
        self.assertIn("VICTORY_DATA_DIR=D:\\saves", lines)
        # Not given: not set (the launcher's own default stands).
        lines = run(["bash", play, "--dry-run"], clean_env(**base), 0).stdout.splitlines()
        self.assertFalse([line for line in lines if line.startswith(("VICTORY_DATA_DIR=", "VICTORY_CACHE_DIR="))])


# -- victory.sh ----------------------------------------------------------------------------------------------------

VICTORY_SH = os.path.join(HERE, "victory.sh")


class VictorySh(unittest.TestCase):
    def setUp(self):
        self.d = tmpdir(self)
        self.exe = os.path.join(self.d, "build", "victory.exe")
        self.env = clean_env(PROTON=os.path.join(self.d, "proton"), VL_HOME=os.path.join(self.d, "vl"),
                             VICTORY_EXE=self.exe)

    def command(self, *args):
        done = run(["bash", VICTORY_SH, "--dry-run", *args], self.env, 0)
        prefix, command = done.stdout.splitlines()
        self.assertEqual(prefix, f"prefix   {self.d}/vl/prefix-unknown/pfx")  # play.sh's prefix for this Proton
        return command

    def test_linux_paths_are_handed_to_wine_and_nothing_else_is_changed(self):
        z = "Z:" + self.d.replace("/", "\\")
        a, out = os.path.join(self.d, "s", "re-1.vre"), os.path.join(self.d, "reports", "first")
        self.assertEqual(
            self.command("re", "report", a, "--table", "t.toml", "--console", "s", "-o", out),
            f"command  {self.d}/proton/files/bin/wine {self.exe} re report {z}\\s\\re-1.vre --table t.toml "
            f"--console s -o {z}\\reports\\first")
        self.assertEqual(
            self.command("replay", os.path.join(self.d, "captures"), "--prune-check"),
            f"command  {self.d}/proton/files/bin/wine {self.exe} replay {z}\\captures --prune-check")
        self.assertEqual(self.command("re", "hazards", "C:\\s\\a.vre", "--frame", "300"),
                         f"command  {self.d}/proton/files/bin/wine {self.exe} re hazards C:\\s\\a.vre --frame 300")

    def test_only_subcommands_that_need_no_title_are_run(self):
        for args in ([], ["run", "/some/title.exe"], ["play"], ["--execute"]):
            with self.subTest(args=args):
                done = run(["bash", VICTORY_SH, "--dry-run", *args], self.env, 2)
                self.assertIn("re or replay", done.stderr)
        env = dict(self.env)
        del env["PROTON"]
        self.assertNotEqual(run(["bash", VICTORY_SH, "--dry-run", "re", "info", "a.vre"], env).returncode, 0)

    def test_a_run_needs_wine_the_program_and_the_prefix(self):
        # Nothing is started without them, and each failure says what is missing.
        done = run(["bash", VICTORY_SH, "re", "info", "a.vre"], self.env, 1)
        self.assertIn("is PROTON a Proton folder?", done.stderr)
        wine = write(os.path.join(self.d, "proton", "files", "bin"), "wine", "#!/bin/sh\nexit 7\n")
        os.chmod(wine, 0o755)
        self.assertIn("no victory.exe", run(["bash", VICTORY_SH, "re", "info", "a.vre"], self.env, 1).stderr)
        write(os.path.dirname(self.exe), "victory.exe", "")
        self.assertIn("play.sh makes it", run(["bash", VICTORY_SH, "re", "info", "a.vre"], self.env, 1).stderr)
        # With all three, Wine is started with the command (NET=1: as it is, no namespace of its own).
        seen = os.path.join(self.d, "seen")
        write(os.path.join(self.d, "proton", "files", "bin"), "wine", f"#!/bin/sh\necho \"$@\" > {seen}\nexit 7\n")
        os.makedirs(os.path.join(self.d, "vl", "prefix-unknown", "pfx"))
        run(["bash", VICTORY_SH, "re", "info", "a.vre"], dict(self.env, NET="1"), 7)
        with open(seen) as f:
            self.assertEqual(f.read(), f"{self.exe} re info a.vre\n")


# -- kb-init.sh ----------------------------------------------------------------------------------------------------

KB_INIT = os.path.join(HERE, "kb-init.sh")


class KbInit(unittest.TestCase):
    def test_the_layout_is_made_and_kept(self):
        d = tmpdir(self)
        kb = os.path.join(d, "vl", "re")
        run(["bash", KB_INIT, kb], clean_env(), 0)
        for sub in ("sessions", "builds", "reports", "ghidra", "notes"):
            self.assertTrue(os.path.isdir(os.path.join(kb, sub)), sub)
        for name in (".victory-kb", "roles.tsv", "thread-groups.tsv", "questions.md"):
            self.assertTrue(os.path.isfile(os.path.join(kb, name)), name)
        self.assertEqual(stat.S_IMODE(os.stat(kb).st_mode), 0o700)
        with open(os.path.join(kb, "roles.tsv")) as f:
            self.assertEqual(f.read(), "length\thash\trole\n")
        # The groups file it seeds is one threads.py reads (comments only).
        self.assertEqual(threads.read_rules(os.path.join(kb, "thread-groups.tsv")), [])
        # A second run adds what is missing and keeps what is there.
        write(kb, "roles.tsv", "length\thash\trole\n48\t" + "0" * 32 + "\tconstants-writer\n")
        shutil.rmtree(os.path.join(kb, "notes"))
        run(["bash", KB_INIT, kb], clean_env(), 0)
        with open(os.path.join(kb, "roles.tsv")) as f:
            self.assertIn("constants-writer", f.read())
        self.assertTrue(os.path.isdir(os.path.join(kb, "notes")))

    def test_the_default_is_under_vl_home(self):
        d = tmpdir(self)
        done = run(["bash", KB_INIT], clean_env(VL_HOME=os.path.join(d, "home")), 0)
        self.assertTrue(os.path.isfile(os.path.join(d, "home", "re", ".victory-kb")))
        self.assertIn(os.path.join(d, "home", "re"), done.stdout)

    def test_a_folder_inside_the_checkout_is_refused(self):
        d = tmpdir(self)
        checkout = os.path.join(d, "checkout")
        write(checkout, ".victory-root", "")
        for kb in (checkout, os.path.join(checkout, "a", "kb")):
            with self.subTest(kb=kb):
                done = run(["bash", KB_INIT, kb], clean_env(), 1)
                self.assertIn("inside the checkout", done.stderr)
        self.assertEqual(os.listdir(checkout), [".victory-root"])
        # Through a link from outside, too.
        os.symlink(checkout, os.path.join(d, "link"))
        run(["bash", KB_INIT, os.path.join(d, "link", "kb")], clean_env(), 1)
        self.assertEqual(os.listdir(checkout), [".victory-root"])
        # And this repository's own checkout.
        target = os.path.join(REPO, "kb-test-must-not-exist")
        run(["bash", KB_INIT, target], clean_env(), 1)
        self.assertFalse(os.path.exists(target))
        # VL_HOME inside the checkout makes the default inside it: refused as well.
        run(["bash", KB_INIT], clean_env(VL_HOME=os.path.join(checkout, "vl")), 1)
        self.assertEqual(os.listdir(checkout), [".victory-root"])

    def test_a_file_in_the_way_is_refused(self):
        d = tmpdir(self)
        path = write(d, "kb", "")
        run(["bash", KB_INIT, path], clean_env(), 1)


# -- threads.sh and threads.py -------------------------------------------------------------------------------------

HZ = os.sysconf("SC_CLK_TCK")
PID = 4242


def make_proc(root, pid, tasks, cmdline=None, comm="main"):
    """A synthetic /proc/<pid>: its command line (NUL-separated), its name (`main`, as Wine names the title's
    process) and its tasks as (tid, name, ticks, run ns, wait ns), schedstat left out where run is None."""
    base = os.path.join(root, str(pid))
    os.makedirs(os.path.join(base, "task"), exist_ok=True)
    if cmdline is not None:
        write(base, "cmdline", "\0".join(cmdline) + "\0")
        write(base, "comm", comm + "\n")
    for tid, name, ticks, run_ns, wait_ns in tasks:
        task = os.path.join(base, "task", str(tid))
        os.makedirs(task)
        fields = ["S", "1", str(pid), str(pid), "0", "-1", "4194560", "0", "0", "0", "0", str(ticks // 2),
                  str(ticks - ticks // 2)] + ["0"] * 39
        write(task, "stat", f"{tid} ({name}) " + " ".join(fields) + "\n")
        if run_ns is not None:
            write(task, "schedstat", f"{run_ns} {wait_ns} 17\n")


START = [
    (4242, "main", 0, 1_000_000_000, 1_000_000),
    (4243, "title-main", 0, 10_000_000_000, 0),
    (4244, "title-main", 0, 1_000_000_000, 5_000_000),
    (4245, "victory-list-0", 0, 2_000_000_000, 10_000_000),
    (4246, "victory-list-1", 0, 2_100_000_000, 20_000_000),
    (4247, "victory-pipelin", 0, 7_000_000_000, 0),
    (4248, "dstorage 3", 0, 300_000_000, 1_000_000),
    (4249, "uploads ahead 1", 0, 100, 0),
    (4250, "Worker (x) 1", 0, 400_000_000, 0),
    (4251, "victory-relay", 0, 900_000_000, 0),
    (4253, "victory-ask", 100, None, None),
    (4254, "victory-wide-0", 0, 5_000_000_000, 9_000_000),
]
END = [
    (4242, "main", 0, 1_500_000_000, 3_000_000),
    (4243, "title-main", 0, 12_000_000_000, 100_000_000),
    (4244, "title-main", 0, 1_250_000_000, 6_000_000),
    (4245, "victory-list-0", 0, 2_500_000_000, 15_000_000),
    (4246, "victory-list-1", 0, 2_200_000_000, 20_000_000),
    (4247, "victory-pipelin", 0, 7_000_000_000, 0),
    (4248, "dstorage 3", 0, 450_000_000, 1_500_000),
    (4249, "uploads ahead 1", 0, 300, 50),
    (4250, "Worker (x) 1", 0, 700_000_000, 2_000_000),
    (4252, "victory-heap-sy", 0, 400_000_000, 7_000_000),  # started during the span
    (4253, "victory-ask", 150, None, None),  # no schedstat: ticks
    (4254, "Worker (y) 2", 0, 1_000_000_000, 1_000_000),  # a reused id: another thread
]
TICKS_NS = 150 * 1_000_000_000 // HZ - 100 * 1_000_000_000 // HZ
# group: [threads, processor ns, run-queue wait ns]
EXPECTED = {
    0: [2, 2_250_000_000, 101_000_000],
    1: [2, 1_300_000_000, 3_000_000],
    2: [2, 600_000_000, 5_000_000],
    6: [1, 400_000_000, 7_000_000],
    7: [1, 150_000_000, 500_000],
    8: [1, 0, 0],
    9: [3, 500_000_200 + TICKS_NS, 2_000_050],
}


class Threads(unittest.TestCase):
    def trees(self):
        d = tmpdir(self)
        start, end = os.path.join(d, "start"), os.path.join(d, "end")
        make_proc(start, PID, START, ["Z:\\v\\victory.exe", "run", "Z:\\t\\title.exe", "--console", "series-x"])
        make_proc(end, PID, END)
        return d, start, end

    def assert_expected(self, result):
        groups, ended, without = result
        self.assertEqual(groups, EXPECTED)
        self.assertEqual((ended, without), (1, 1))

    def test_groups_and_sums_over_synthetic_proc_trees(self):
        _, start, end = self.trees()
        self.assert_expected(threads.span_by_group(threads.read_tasks(start, PID), threads.read_tasks(end, PID)))

    def test_a_sampler_that_does_not_subtract_the_start_is_caught(self):
        # Negative control: counting each thread's whole life, not the span, must fail the test above.
        _, start, end = self.trees()
        broken = threads.span_by_group({}, threads.read_tasks(end, PID))
        with self.assertRaises(AssertionError):
            self.assert_expected(broken)
        # So must one that groups by the name at the start (a reused id would keep the wide thread's group).
        tasks_end = threads.read_tasks(end, PID)
        tasks_start = threads.read_tasks(start, PID)
        renamed = {tid: (tasks_start.get(tid, t)[0],) + t[1:] for tid, t in tasks_end.items()}
        with self.assertRaises(AssertionError):
            self.assert_expected(threads.span_by_group(tasks_start, renamed))

    def test_local_rules_come_first(self):
        d, start, end = self.trees()
        rules_file = write(d, "groups.tsv", "# the title's own names, local\nWorker*\ttitle-main-workers\n"
                           "dstorage 3\t9\n")
        rules = threads.read_rules(rules_file)
        groups, _, _ = threads.span_by_group(threads.read_tasks(start, PID), threads.read_tasks(end, PID), rules)
        self.assertEqual(groups[0], [4, 3_550_000_000, 104_000_000])
        self.assertNotIn(1, groups)
        self.assertNotIn(7, groups)
        bad = write(d, "bad.tsv", "Worker*\tnot-a-group\n")
        with self.assertRaises(ValueError):
            threads.read_rules(bad)

    def test_names_are_read_whole(self):
        # utime and stime are stat's fields 14 and 15: here 11 and 12.
        self.assertEqual(threads.parse_stat("12 (a) b (c) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14\n"), ("a) b (c", 23))
        self.assertEqual(threads.group_of("victory-list-11"), 2)
        self.assertEqual(threads.group_of("victory-pipelin"), 8)  # victory-pipelines-3, as the kernel keeps it
        self.assertEqual(threads.group_of("victory-records"), 6)
        self.assertEqual(threads.group_of("victory-late-wa"), 5)
        self.assertEqual(threads.group_of("victory-re"), 9)  # the harness's own writer
        self.assertEqual(threads.group_of("something else"), 1)

    def test_the_side_file_holds_thread_records(self):
        groups = {0: [2, 5, 6], 9: [1, 7, 8]}
        data = threads.header(1_700_000_000_000_000) + threads.thread_records(groups, 100, 400)
        self.assertEqual(data[:4], b"VREC")
        self.assertEqual(struct.unpack_from("<HH", data, 4), (1, 64))
        self.assertEqual(data[37], 2)  # flags: Wine
        # Record frames: type 28, version 1, a body of 25 bytes.
        self.assertEqual(struct.unpack_from("<BBH", data, 64), (28, 1, 25))
        self.assertEqual(len(data), 64 + 2 * (4 + 25))
        self.assertEqual(threads.read_side_file(data), (1_700_000_000_000_000, [(100, 400, 0, 5, 6),
                                                                                (100, 400, 9, 7, 8)]))
        # A record of another type is skipped by its length, as the format's readers do.
        other = struct.pack("<BBH", 99, 1, 3) + b"abc"
        self.assertEqual(threads.read_side_file(data[:64] + other + data[64:])[1][0], (100, 400, 0, 5, 6))

    def test_the_side_file_written_is_the_shared_fixture(self):
        # One format on both sides: the Rust reader's test reads the same hex (crates/victory-re/src/format.rs).
        from test_perf_mem_join import fixture, hex_lines
        groups = {0: [2, 5_000_000_000, 6], 9: [1, 7, 8]}
        data = threads.header(1_764_000_000_000_000) + threads.thread_records(groups, 100, 400)
        self.assertEqual(hex_lines(data), hex_lines(fixture("threads")))
        self.assertEqual(struct.unpack_from("<Q", data, 38), (1_764_000_000_000_000,))  # the start time's place
        self.assertEqual(threads.THREAD_BODY.format, "<IIBQQ")
        self.assertEqual(threads.read_side_file(fixture("threads")),
                         (1_764_000_000_000_000, [(100, 400, 0, 5_000_000_000, 6), (100, 400, 9, 7, 8)]))

    def test_the_last_frame_of_a_frame_time_file(self):
        d = tmpdir(self)
        path = write(d, "f.csv", "frame,at_us,frame_us\n2,16000,16000\n3,33000,17000\n4,50")
        self.assertEqual(threads.last_frame(path), 3)  # the cut-off line is being written
        self.assertEqual(threads.last_frame(write(d, "e.csv", "frame,at_us,frame_us\n")), 0)
        self.assertEqual(threads.last_frame(os.path.join(d, "none.csv")), 0)

    def test_threads_sh_finds_the_process_reads_the_span_and_writes_the_side_file(self):
        d, start, end = self.trees()
        make_proc(start, 777, [], ["bash", "scripts/linux/play.sh"])  # not the title
        env = clean_env(VL_PROC=start, VL_PROC_END=end, RE_STAMP="t", VL_RE=os.path.join(d, "kb"))
        done = run(["bash", os.path.join(HERE, "threads.sh"), "--dir", os.path.join(d, "s"), "--seconds", "0",
                    "--frames", "100:400"], env, 0)
        with open(os.path.join(d, "s", "re-t.threads.vre"), "rb") as f:
            _, rows = threads.read_side_file(f.read())
        self.assertEqual({r[2]: [r[3], r[4]] for r in rows}, {g: v[1:] for g, v in EXPECTED.items()})
        self.assertTrue(all(r[:2] == (100, 400) for r in rows))
        self.assertIn("title-main-workers", done.stdout)
        self.assertIn("1 threads ended during the span", done.stdout)
        self.assertNotIn("Worker", done.stdout + done.stderr)  # names only with --names
        # --names lists them on the terminal, for writing the groups file.
        done = run(["bash", os.path.join(HERE, "threads.sh"), "--dir", os.path.join(d, "s2"), "--seconds", "0",
                    "--names"], env, 0)
        self.assertIn("Worker (y) 2", done.stderr)

    def test_the_process_is_found_by_its_command_line_exactly_once(self):
        d, start, end = self.trees()
        env = clean_env(VL_PROC=start, VL_PROC_END=end, VL_RE=os.path.join(d, "kb"))
        # start.exe, which Wine runs the title through, holds the same command line and waits: not the title.
        make_proc(start, PID - 1, [], ["C:\\windows\\system32\\start.exe", "/exec", "Z:\\v\\victory.exe", "run",
                                       "Z:\\t\\title.exe"], comm="start.exe")
        run(["bash", os.path.join(HERE, "threads.sh"), "--dir", os.path.join(d, "s"), "--seconds", "0"], env, 0)
        make_proc(start, 5000, [], ["/proton/files/bin/wine", "Z:\\v\\victory.exe", "run", "Z:\\other.exe"])
        done = run(["bash", os.path.join(HERE, "threads.sh"), "--dir", os.path.join(d, "s"), "--seconds", "0"],
                   env, 1)
        self.assertIn("2 processes", done.stderr)
        self.assertNotIn(str(PID - 1), done.stderr)
        empty = os.path.join(d, "empty")
        make_proc(empty, 1, [], ["/sbin/init"])
        done = run(["bash", os.path.join(HERE, "threads.sh"), "--dir", os.path.join(d, "s"), "--seconds", "0"],
                   clean_env(VL_PROC=empty, VL_RE=os.path.join(d, "kb")), 1)
        self.assertIn("no process", done.stderr)
        # --pid names it instead.
        run(["bash", os.path.join(HERE, "threads.sh"), "--dir", os.path.join(d, "s"), "--seconds", "0", "--pid",
             str(PID)], env, 0)

    def test_a_folder_inside_the_checkout_is_refused(self):
        d, start, end = self.trees()
        checkout = os.path.join(d, "checkout")
        write(checkout, ".victory-root", "")
        env = clean_env(VL_PROC=start, VL_PROC_END=end, VL_RE=os.path.join(d, "kb"))
        run(["bash", os.path.join(HERE, "threads.sh"), "--dir", os.path.join(checkout, "s"), "--seconds", "0"],
            env, 1)
        with contextlib.redirect_stderr(io.StringIO()) as said:
            self.assertEqual(threads.main(["--pid", str(PID), "--out", os.path.join(checkout, "x.vre"),
                                           "--seconds", "0"]), 1)
        self.assertIn("inside the checkout", said.getvalue())
        self.assertEqual(os.listdir(checkout), [".victory-root"])


# -- perf_mem.sh ---------------------------------------------------------------------------------------------------

class PerfMem(unittest.TestCase):
    def test_the_dry_run_names_the_titles_process_with_long_options(self):
        d = tmpdir(self)
        proc = os.path.join(d, "proc")
        make_proc(proc, 3141, [], ["Z:\\v\\victory.exe", "run", "Z:\\t\\title.exe"])
        make_proc(proc, 99, [], ["bash", "scripts/linux/play.sh"])
        make_proc(proc, 100, [], ["tee", "-a", "victory.exe"])
        done = run(["bash", os.path.join(HERE, "perf_mem.sh"), "--dir", os.path.join(d, "s"), "--seconds", "30",
                    "--dry-run"], clean_env(VL_PROC=proc, RE_STAMP="t"), 0)
        self.assertEqual(done.stdout.strip(),
                         f"perf mem record --pid=3141 --output={d}/s/perf-mem-t.data --clockid=monotonic -- sleep 30")
        make_proc(proc, 3142, [], ["Z:\\v\\victory.exe", "run", "Z:\\t\\title.exe"])
        done = run(["bash", os.path.join(HERE, "perf_mem.sh"), "--dir", os.path.join(d, "s"), "--dry-run"],
                   clean_env(VL_PROC=proc), 1)
        self.assertIn("2 processes", done.stderr)
        done = run(["bash", os.path.join(HERE, "perf_mem.sh"), "--dir", os.path.join(d, "s"), "--dry-run", "--pid",
                    "3142", "--", "--ldlat=50"], clean_env(VL_PROC=proc, RE_STAMP="t"), 0)
        self.assertTrue(done.stdout.startswith("perf mem record --pid=3142 "), done.stdout)
        self.assertIn(" --ldlat=50 -- sleep 60", done.stdout)
        checkout = os.path.join(d, "checkout")
        write(checkout, ".victory-root", "")
        run(["bash", os.path.join(HERE, "perf_mem.sh"), "--dir", checkout, "--pid", "1", "--dry-run"],
            clean_env(), 1)

    def test_a_clock_the_caller_names_is_kept(self):
        d = tmpdir(self)
        for given in (["-k", "CLOCK_REALTIME"], ["-kmonotonic_raw"], ["--clockid=tai"], ["--clockid", "tai"]):
            done = run(["bash", os.path.join(HERE, "perf_mem.sh"), "--dir", os.path.join(d, "s"), "--dry-run",
                        "--pid", "7", "--", *given], clean_env(RE_STAMP="t"), 0)
            self.assertNotIn("--clockid=monotonic", done.stdout, given)
            self.assertIn(" ".join(given) + " -- sleep 60", done.stdout)

    def test_a_run_on_the_monotonic_clock_writes_the_offset_beside_the_data(self):
        # Some kernels refuse CLOCK_REALTIME for every event (session K): perf records on the monotonic clock and
        # the script writes Unix time minus it beside the data. Here a stand-in perf that only says how it ran.
        d = tmpdir(self)
        bin_dir = os.path.join(d, "bin")
        os.makedirs(bin_dir)
        said = os.path.join(d, "perf-args.txt")
        os.chmod(write(bin_dir, "perf", f"#!/usr/bin/env bash\necho \"$*\" > {said}\n"), 0o755)
        env = clean_env(RE_STAMP="t")
        env["PATH"] = bin_dir + os.pathsep + env.get("PATH", "")
        out_dir = os.path.join(d, "s")
        done = run(["bash", os.path.join(HERE, "perf_mem.sh"), "--dir", out_dir, "--seconds", "1", "--pid",
                    str(os.getpid())], env, 0)
        expected = time.time_ns() // 1000 - time.monotonic_ns() // 1000
        with open(said) as f:
            self.assertIn("--clockid=monotonic", f.read())
        offset_file = os.path.join(out_dir, "perf-mem-t.data.offset")
        self.assertIn(f"--offset-file {offset_file}", done.stdout)
        with open(offset_file) as f:
            values = dict(line.split() for line in f if not line.startswith("#"))
        self.assertEqual(int(values["offset_us"]), (int(values["before"]) + int(values["after"])) // 2)
        self.assertLess(abs(int(values["offset_us"]) - expected), 2_000_000)
        # A clock the caller names: no offset file.
        os.remove(offset_file)
        run(["bash", os.path.join(HERE, "perf_mem.sh"), "--dir", out_dir, "--seconds", "1", "--pid",
             str(os.getpid()), "--", "-k", "CLOCK_REALTIME"], env, 0)
        self.assertFalse(os.path.exists(offset_file))


# -- the fact files ------------------------------------------------------------------------------------------------

def good_sections():
    h = "0123456789abcdef0123456789abcdef"
    return [
        ("fingerprints", [(0x1000, 48, h), (0x1030, 69, h)]),
        ("fingerprints-raw", [(0x1000, 48, h)]),
        ("functions", [(0x1000, 48, 0, 2)]),
        ("calls", [(0x1000, 0x1030)]),
        ("xrefs", [(0x1010, 0x1000, "callee", 0x1030), (0x9999, None, "none", None)]),
        ("pointer-use", [(0x1000, "arg1", 2, 1, 0, True), (0x1000, "rcx", 0, 0, 1, False)]),
        ("wait-loop", [(0x1010, 0x1000, 0x1008, 0x1020, 0x5000, False, True, False, True, False, 0, 2)]),
        ("wait-writers", [(0x5000, 0x1100, 0x1100), (0x5000, 0x2000, None)]),
        ("missing", [(0x1000, 48, h, 0x2000, 3, 1, 2), (0x1030, 69, h, None, 0, 0, 0)]),
    ]


HEAD = "#facts fingerprints 1\noffset\tlength\thash\n"


class Facts(unittest.TestCase):
    def test_every_schema_renders_and_reads_back(self):
        text = facts.render(good_sections())
        sections = facts.parse(text)
        self.assertEqual([s for s, _ in sections], [s for s, _ in good_sections()])
        self.assertEqual(sections[4][1][1], ("0x9999", "-", "none", "-"))
        self.assertEqual(sections[5][1][0], ("0x1000", "arg1", "2", "1", "0", "yes"))

    def test_non_fact_text_and_long_fields_are_refused(self):
        h = "0123456789abcdef0123456789abcdef"
        bad_rows = [
            "0x1000\t48\t" + h + "0",  # 33 characters
            "0x1000\t48\tmov rax, qword ptr [rip+0x10]",
            "0x1000\t48\tif (x != 0) {",
            "0x1000\t48\tcall",
            "mov\t48\t" + h,
            "0x1000\tlea rcx\t" + h,
            "0x1000\t" + "1" * 33 + "\t" + h,
            "0X1000\t48\t" + h,  # upper-case 0X
            "0x\t48\t" + h,
            "-0x10\t48\t" + h,
            "0x123456789\t48\t" + h,  # more than 32 bits
            "0x1000\t4.8\t" + h,
            "0x1000\t048\t" + h,
            "0x1000\t48\t" + h.upper(),
            "0x1000\t48",  # a column short
            "0x1000\t48\t" + h + "\t1",  # a column more
            "0x1000\t48\t" + h[:31] + "\u00e9",  # not ASCII
            "0x1000\t48\t" + h[:31] + "\x07",
            "",  # an empty line
        ]
        for row in bad_rows:
            with self.subTest(row=row):
                with self.assertRaises(facts.FactError):
                    facts.parse(HEAD + row + "\n")
        bad_files = [
            "",  # no section
            "0x1000\t48\t" + h + "\n",  # a row before any section
            "# a comment that could hold anything\n" + HEAD,
            "#facts decompiled 1\noffset\n",  # no such schema
            "#facts fingerprints 2\noffset\tlength\thash\n",  # another format
            "#facts fingerprints 1\noffset\tlength\tcode\n",  # not its columns
            "#facts fingerprints 1\n",  # no column line
            HEAD + "0x1000\t48\t" + h,  # cut off
            HEAD.replace("\n", "\r\n"),
            "#facts xrefs 1\noffset\tfunction\trelation\tpeer\n0x1\t-\tcalls\t-\n",  # not one of its words
            "#facts pointer-use 1\nfunction\tpointer\tloads\tstores\tpassed\tany_load\n0x1\tptr\t1\t1\t1\tyes\n",
            "#facts pointer-use 1\nfunction\tpointer\tloads\tstores\tpassed\tany_load\n0x1\targ1\t1\t1\t1\tmaybe\n",
            "#facts fingerprints 1\noffset\tlength\thash\n-\t48\t" + h + "\n",  # offset is not optional here
            HEAD + "0x1000\t48\t" + h + "\t" + "x" * 400 + "\n",  # a line too long
        ]
        for text in bad_files:
            with self.subTest(text=text):
                with self.assertRaises(facts.FactError):
                    facts.parse(text)

    def test_the_type_check_refuses_what_a_length_limit_alone_lets_through(self):
        # Negative control: a parser that only limited the length would take these; the real one does not.
        lenient = [f for f in ("call", "mov eax, 1", "if (a) {", "FUN_00401000", "rcx") if len(f) <= facts.MAX_FIELD]
        self.assertEqual(len(lenient), 5)
        for field in lenient:
            self.assertFalse(facts.check_field(field, "offset"), field)
            self.assertFalse(facts.check_field(field, "hash"), field)
            self.assertFalse(facts.check_field(field, "count"), field)

    def test_an_error_never_shows_what_it_refused(self):
        secret = "lea_rcx_secret_name"
        with self.assertRaises(facts.FactError) as caught:
            facts.parse(HEAD + "0x1000\t48\t" + secret + "\n")
        self.assertNotIn(secret, str(caught.exception))
        self.assertIn("line 3", str(caught.exception))
        self.assertIn("hash", str(caught.exception))
        d = tmpdir(self)
        path = write(d, "f.tsv", HEAD + "0x1000\t48\t" + secret + "\n")
        done = run([sys.executable, os.path.join(GHIDRA, "facts.py"), "check", path], clean_env(), 1)
        self.assertNotIn(secret, done.stdout + done.stderr)
        good = write(d, "g.tsv", facts.render(good_sections()))
        done = run([sys.executable, os.path.join(GHIDRA, "facts.py"), "check", good], clean_env(), 0)
        self.assertIn("ok", done.stdout)

    def test_the_writer_checks_rows_and_refuses_the_checkout(self):
        d = tmpdir(self)
        path = os.path.join(d, "f.tsv")
        facts.write(path, good_sections())
        self.assertEqual(len(facts.read(path)), len(good_sections()))
        with self.assertRaises(facts.FactError):
            facts.write(os.path.join(d, "bad.tsv"), [("xrefs", [(1, None, "decompiled text here", None)])])
        with self.assertRaises(ValueError):
            facts.write(os.path.join(d, "bad.tsv"), [("calls", [(1,)])])
        self.assertFalse(os.path.exists(os.path.join(d, "bad.tsv")))
        checkout = os.path.join(d, "checkout")
        write(checkout, ".victory-root", "")
        with self.assertRaises(ValueError):
            facts.write(os.path.join(checkout, "f.tsv"), good_sections())
        with self.assertRaises(ValueError):
            facts.write(os.path.join(REPO, "scripts", "f.tsv"), good_sections())
        self.assertEqual(os.listdir(checkout), [".victory-root"])

    def test_the_build_id_is_blake3(self):
        d = tmpdir(self)
        path = write(d, "x.bin", bytes(i % 251 for i in range(3073)), "wb")
        self.assertEqual(facts.build_id(path), VECTORS[3073])


# -- fingerprints --------------------------------------------------------------------------------------------------

# BLAKE3 of the test-vector inputs (byte i is i % 251), first 16 bytes, from the reference implementation.
VECTORS = {
    0: "af1349b9f5f9a1a6a0404dea36dcc949",
    1: "2d3adedff11b61f14c886e35afa03673",
    63: "e9bc37a594daad83be9470df7f7b3798",
    64: "4eed7141ea4a5cd4b788606bd23f46e2",
    65: "de1e5fa0be70df6d2be8fffd0e99ceaa",
    1023: "10108970eeda3eb932baac1428c7a216",
    1024: "42214739f095a406f3fc83deb889744a",
    1025: "d00278ae47eb27b34faecf67b4fe263f",
    2048: "e776b6028c7cd22a4d0ba182a8bf6220",
    2049: "5f4d72f40d7a5f82b15ca2b2e44b1de3",
    3072: "b98cb0ff3623be03326b373de6b90952",
    3073: "7124b49501012f81cc7f11ca069ec922",
    4096: "015094013f57a5277b59d8475c050104",
    4097: "9b4052b38f1c5fc8b1f9ff7ac7b27cd2",
    5120: "9cadc15fed8b5d854562b26a9536d970",
    5121: "628bd2cb2004694adaab7bbd778a25df",
    6144: "3e2e5b74e048f3add6d21faab3f83aa4",
    7168: "61da957ec2499a95d6b8023e2b0e604e",
    8192: "aae792484c8efe4f19e2ca7d371d8c46",
    8193: "bab6c09cb8ce8cf459261398d2e7aef3",
    16384: "f875d6646de28985646f34ee13be9a57",
    31744: "62b6960e1a44bcc1eb1a611a8d6235b6",
}

# victory-pe's fingerprint test the_fact_file_is_the_shared_vector writes exactly this for the same image.
RUST_VECTOR = ("#facts fingerprints-raw 1\noffset\tlength\thash\n"
               "0x1000\t48\t2cdb87a4f1ff1cb5c827577a101cd16e\n"
               "0x1030\t69\t925f0e7d3272ac8c8a773c78566835d6\n"
               "0x1080\t256\ta18787a7a3ca5a53dc3f8882c6cca7e9\n")


def body(seed, length):
    """A function's bytes, as victory-pe's test makes them."""
    return bytes((((seed * 31) + (i * 7)) % 256) ^ 0x5A for i in range(length))


def synthetic_image(functions, extra=()):
    """The minimal PE32+ image of victory-pe's fingerprint tests: .text at RVA 0x1000 (file 0x200, 0x400 bytes),
    .pdata at RVA 0x2000 (file 0x600, 0x200 bytes), the exception table listing `functions` then `extra`."""
    d = bytearray(0x800)

    def put(at, data):
        d[at:at + len(data)] = data

    put(0, b"MZ")
    put(0x3C, struct.pack("<I", 0x40))
    put(0x40, b"PE\0\0")
    put(0x44, struct.pack("<HH", 0x8664, 2))
    put(0x54, struct.pack("<HH", 240, 0x22))
    opt = 0x58
    put(opt, struct.pack("<H", 0x20B))
    put(opt + 24, struct.pack("<QII", 0x1_4000_0000, 0x1000, 0x200))
    put(opt + 56, struct.pack("<II", 0x3000, 0x200))
    put(opt + 108, struct.pack("<I", 16))
    put(opt + 112 + 24, struct.pack("<II", 0x2000, 12 * (len(functions) + len(extra))))
    for i, (name, rva, size, raw) in enumerate(((b".text", 0x1000, 0x400, 0x200), (b".pdata", 0x2000, 0x200, 0x600))):
        s = opt + 240 + 40 * i
        put(s, name)
        put(s + 8, struct.pack("<IIII", size, rva, size, raw))
    at = 0x600
    for rva, data in functions:
        put(0x200 + rva - 0x1000, data)
        put(at, struct.pack("<III", rva, rva + len(data), 0x2100))
        at += 12
    for entry in extra:
        put(at, struct.pack("<III", *entry))
        at += 12
    return bytes(d)


THREE = [(0x1000, body(1, 48)), (0x1030, body(2, 69)), (0x1080, body(3, 256))]


class Fingerprints(unittest.TestCase):
    def test_blake3_matches_the_reference(self):
        for length, want in VECTORS.items():
            data = bytes(i % 251 for i in range(length))
            with self.subTest(length=length):
                self.assertEqual(fpcore.blake3_hex16(data), want)
                hasher = fpcore.Blake3()
                for at in range(0, length, 77):
                    hasher.update(data[at:at + 77])
                self.assertEqual(fpcore.hex16(hasher.digest()), want)

    def test_the_unmasked_walk_agrees_with_victory_pe(self):
        image = synthetic_image(THREE, [(0, 0, 0)])
        rows = fpcore.raw_prints(image)
        self.assertEqual(facts.render([("fingerprints-raw", rows)]), RUST_VECTOR)
        # And victory-pe's text is a fact file its parser reads.
        self.assertEqual(len(facts.parse(RUST_VECTOR)[0][1]), 3)

    def test_the_table_is_walked_as_victory_pe_walks_it(self):
        read = fpcore.file_reader(synthetic_image(THREE))
        self.assertEqual(fpcore.pe_layout(read), (0x3000, 0x2000, 36))
        self.assertEqual(fpcore.pdata_entries(read), [(0x1000, 0x1030), (0x1030, 0x1075), (0x1080, 0x1180)])
        with self.assertRaises(ValueError):
            fpcore.pdata_entries(fpcore.file_reader(synthetic_image(THREE, [(0x1100, 0x1100, 0)])))
        with self.assertRaises(ValueError):
            fpcore.raw_prints(synthetic_image(THREE, [(0x1300, 0x1500, 0)]))

    # Two builds of one function: a call (E8 rel32) to another function and a RIP-relative load (48 8B 05 disp32),
    # each address field different between the builds; and a short jump back inside the function.
    @staticmethod
    def build(call, disp, opcode=0x8B):
        code = bytes([0x55]) + b"\xE8" + struct.pack("<i", call) + bytes([0x48, opcode, 0x05]) + struct.pack(
            "<i", disp) + b"\xEB\xF3" + b"\xC3"
        # The fields the decoder names: rel32 at 2..6, the memory operand's ModRM bits and disp32 at 8..13.
        mask = bytearray(len(code))
        fpcore.or_mask(mask, 1, 5, [0x00, 0xFF, 0xFF, 0xFF, 0xFF])
        fpcore.or_mask(mask, 6, 7, [0x00, 0x00, 0xC7, 0xFF, 0xFF, 0xFF, 0xFF])
        return code, mask

    def test_a_masked_hash_holds_across_builds_and_tells_a_change(self):
        a, mask_a = self.build(0x1234, 0x5678)
        b, mask_b = self.build(-0x4000, 0x9ABC)
        self.assertNotEqual(fpcore.blake3_hex16(a), fpcore.blake3_hex16(b))  # unmasked: the builds differ
        self.assertEqual(fpcore.masked_digest(a, mask_a), fpcore.masked_digest(b, mask_b))
        changed, mask_c = self.build(0x1234, 0x5678, opcode=0x89)  # a load made a store
        self.assertNotEqual(fpcore.masked_digest(a, mask_a), fpcore.masked_digest(changed, mask_c))
        # Nothing to clear: the masked hash is the unmasked one, victory-pe's.
        self.assertEqual(fpcore.masked_digest(THREE[0][1], bytearray(48)), "2cdb87a4f1ff1cb5c827577a101cd16e")
        with self.assertRaises(ValueError):
            fpcore.masked_digest(a, bytearray(3))

    def test_what_is_masked(self):
        base, size = 0x1_4000_0000, 0x3000
        need = lambda refs=(), address=None, scalars=(): fpcore.operand_needs_mask(  # noqa: E731
            0x1000, 0x1030, base, size, list(refs), address, list(scalars))
        self.assertTrue(need(refs=[0x1080]))  # a call to another function
        self.assertTrue(need(refs=[None]))  # an import
        self.assertTrue(need(refs=[0x2008]))  # RIP-relative data
        self.assertFalse(need(refs=[0x1010]))  # a jump inside the function: its own shape
        self.assertTrue(need(address=-1))  # an address outside the image
        self.assertFalse(need(address=0x1020))
        self.assertTrue(need(scalars=[base + 0x2010]))  # an absolute address inside the image
        self.assertFalse(need(scalars=[0x10, base + size]))  # a small constant; one past the image
        self.assertFalse(need())
        mask = bytearray(4)
        fpcore.or_mask(mask, 1, 3, None)  # no operand mask from the decoder: the whole instruction
        self.assertEqual(mask, bytearray([0, 0xFF, 0xFF, 0xFF]))


# -- call graph, xrefs, pointer use, wait loops ---------------------------------------------------------------------

ENTRIES = [(0x1000, 0x1040), (0x1040, 0x1080), (0x1080, 0x10C0), (0x10C0, 0x1100)]


class Passes(unittest.TestCase):
    def test_the_call_graph_counts_functions_once(self):
        sites = [
            (0x1004, 0x1040), (0x1010, 0x1040),  # two calls from one function: one edge
            (0x1020, 0x1080),
            (0x1050, 0x1080),
            (0x1060, 0x1044),  # into the middle of a function: not a call of it
            (0x1070, 0x1040),  # a jump to its own start: a loop
            (0x10D0, 0x1000),  # a tail call
            (0x2000, 0x1000),  # from no function
        ]
        edges = fpcore.call_graph(ENTRIES, sites)
        self.assertEqual(edges, [(0x1000, 0x1040), (0x1000, 0x1080), (0x1040, 0x1080), (0x10C0, 0x1000)])
        self.assertEqual(fpcore.function_rows(ENTRIES, edges), [(0x1000, 0x40, 1, 2), (0x1040, 0x40, 1, 1),
                                                                (0x1080, 0x40, 2, 0), (0x10C0, 0x40, 0, 1)])
        rows = fpcore.xref_rows(ENTRIES, 0x1048, sites)
        self.assertEqual(rows, [(0x1048, 0x1040, "caller", 0x1000), (0x1048, 0x1040, "callee", 0x1080)])
        self.assertEqual(fpcore.xref_rows(ENTRIES, 0x5000, sites), [(0x5000, None, "none", None)])
        self.assertEqual(fpcore.xref_rows(ENTRIES, 0x10C0, []), [(0x10C0, 0x10C0, "none", None)])
        self.assertEqual(fpcore.containing(ENTRIES, 0x103F), (0x1000, 0x1040))
        self.assertIsNone(fpcore.containing(ENTRIES, 0x0FFF))
        self.assertIsNone(fpcore.containing(ENTRIES, 0x1100))
        facts.render([("xrefs", rows), ("calls", edges)])

    def test_loads_and_stores_through_a_pointer(self):
        ops = [
            ("COPY", 2, [1]),
            ("INT_ADD", 3, [2, 100]),  # p + 8
            ("LOAD", 4, [0, 3]),  # *(p + 8): a load through p
            ("LOAD", 5, [0, 4]),  # *(*(p + 8)): through the loaded value, not p
            ("STORE", None, [0, 1, 9]),  # *p = x
            ("CALL", None, [50, 2]),  # f(p)
            ("MULTIEQUAL", 8, [3, 7]),
            ("LOAD", 10, [0, 8]),  # through a join with p + 8
            ("INT_SUB", 11, [99, 1]),  # x - p: not an address in p
            ("LOAD", 12, [0, 11]),
            ("STORE", None, [0, 9, 1]),  # stores p somewhere: not through it
        ]
        self.assertEqual(fpcore.pointer_counts(ops, [1]), (2, 1, 1))
        self.assertEqual(fpcore.pointer_counts(ops, [123]), (0, 0, 0))  # a value nothing uses
        facts.render([("pointer-use", [(0x1000, "arg1", 2, 1, 1, True)])])

    def test_wait_loops(self):
        jumps = [(0x1030, 2, 0x1010), (0x1038, 2, 0x1000), (0x1020, 2, 0x1028)]  # two loops, one forward jump
        self.assertEqual(fpcore.loop_bounds(jumps, 0x1018), (0x1010, 0x1032))  # the inner one
        self.assertEqual(fpcore.loop_bounds(jumps, 0x1034), (0x1000, 0x103A))
        self.assertIsNone(fpcore.loop_bounds(jumps, 0x1040))
        flags = fpcore.wait_flags([("pause", []), ("CALL", ["Sleep"]), ("CALL", [""]), ("CMP", [])])
        self.assertEqual(flags, (True, False, True, False, 1))
        self.assertEqual(fpcore.wait_flags([("CALL", ["SwitchToThread"]), ("CALL", ["WaitForSingleObject"])]),
                         (False, True, False, True, 0))
        loop, written = fpcore.wait_rows(0x1018, (0x1000, 0x1040), (0x1010, 0x1032), flags, False,
                                         {0x5000: [0x1090, 0x1090, 0x2000]}, ENTRIES)
        self.assertEqual(loop, [(0x1018, 0x1000, 0x1010, 0x1032, 0x5000, False, True, False, True, False, 1, 2)])
        self.assertEqual(written, [(0x5000, 0x1090, 0x1080), (0x5000, 0x2000, None)])
        loop, written = fpcore.wait_rows(0x9000, None, None, (False,) * 4 + (0,), False, {}, ENTRIES)
        self.assertEqual(loop, [(0x9000, None, None, None, None, False, False, False, False, False, 0, 0)])
        facts.render([("wait-loop", loop), ("wait-writers", written)])


# -- diff_builds.py ------------------------------------------------------------------------------------------------

def ident(n, length=None):
    return (length or 16 + n, "%032x" % n)


class DiffBuilds(unittest.TestCase):
    # Build a: f1 calls f3 and f4; f3 calls f5; f4 calls f6. In b, f3 changed (a new hash) and everything moved;
    # h is new in b, called by f1 too but calling f6; h's length is nearer f3's than f3's own new length.
    def builds(self):
        a_ids = {0x100: ident(1), 0x300: ident(3, 40), 0x400: ident(4), 0x500: ident(5), 0x600: ident(6)}
        a_edges = [(0x100, 0x300), (0x100, 0x400), (0x300, 0x500), (0x400, 0x600)]
        b_ids = {0x1100: ident(1), 0x1300: (60, "%032x" % 33), 0x1400: ident(4), 0x1500: ident(5),
                 0x1600: ident(6), 0x1700: (41, "%032x" % 77)}
        b_edges = [(0x1100, 0x1300), (0x1100, 0x1400), (0x1300, 0x1500), (0x1400, 0x1600), (0x1100, 0x1700),
                   (0x1700, 0x1600)]
        return a_ids, a_edges, b_ids, b_edges

    def test_a_changed_function_is_matched_by_its_callers_and_callees(self):
        rows = diff_builds.missing(*self.builds())
        self.assertEqual(rows[0], (0x300, 40, "%032x" % 3, 0x1300, 2, 1, 1))  # shares f1 above and f5 below
        self.assertEqual(rows[1], (0x300, 40, "%032x" % 3, 0x1700, 1, 1, 1))
        self.assertEqual(len(rows), 2)
        facts.render([("missing", rows)])

    def test_callers_alone_would_pick_wrongly(self):
        # Negative control: scored by callers only, the two candidates tie and the nearer length (h) wins.
        a_ids, a_edges, b_ids, b_edges = self.builds()
        callers_only = diff_builds.missing(a_ids, [(x, y) for x, y in a_edges if y != 0x500], b_ids,
                                           [(x, y) for x, y in b_edges if y != 0x1500])
        self.assertEqual(callers_only[0][3], 0x1700)
        self.assertNotEqual(callers_only[0][3], diff_builds.missing(*self.builds())[0][3])

    def test_from_the_knowledge_base(self):
        d = tmpdir(self)
        a_ids, a_edges, b_ids, b_edges = self.builds()
        for name, ids, edges in (("a", a_ids, a_edges), ("b", b_ids, b_edges)):
            os.makedirs(os.path.join(d, "builds", name, "facts"))
            prints = [(o, l, h) for o, (l, h) in sorted(ids.items())]
            facts.write(os.path.join(d, "builds", name, "facts", "fingerprints.tsv"), [("fingerprints", prints)])
            rows = fpcore.function_rows([(o, o + l) for o, (l, _) in ids.items()], edges)
            facts.write(os.path.join(d, "builds", name, "facts", "functions.tsv"),
                        [("functions", rows), ("calls", edges)])
        done = run([sys.executable, os.path.join(GHIDRA, "diff_builds.py"), "a", "b"],
                   clean_env(VL_RE=d), 0)
        sections = facts.parse(done.stdout)
        self.assertEqual(sections[0][1][0], ("0x300", "40", "%032x" % 3, "0x1300", "2", "1", "1"))
        out = os.path.join(d, "missing.tsv")
        run([sys.executable, os.path.join(GHIDRA, "diff_builds.py"), os.path.join(d, "builds", "a"),
             os.path.join(d, "builds", "b"), "-o", out], clean_env(), 0)
        self.assertEqual(facts.read(out), sections)


# -- ghidra_glue.py against a stand-in of the few Ghidra classes it uses --------------------------------------------

FAKE_GHIDRA_MODULES = {
    "ghidra/__init__.py": "",
    "ghidra/app/__init__.py": "",
    "ghidra/app/decompiler.py": (
        "class DecompInterface(object):\n"
        "    open, disposed = [], []\n"
        "    def openProgram(self, program):\n"
        "        DecompInterface.open.append(program)\n"
        "        return True\n"
        "    def decompileFunction(self, function, seconds, monitor):\n"
        "        return function.result(seconds)\n"
        "    def dispose(self):\n"
        "        DecompInterface.disposed.append(self)\n"),
    "java/__init__.py": "",
    "java/util.py": "class ArrayList(list):\n    pass\n",
    "ghidra/program/__init__.py": "",
    "ghidra/program/model/__init__.py": "",
    "ghidra/program/model/address.py": (
        "class AddressSet(object):\n"
        "    def __init__(self, first, last):\n"
        "        self.first, self.last = first, last\n"),
    "ghidra/program/model/lang.py": (
        "class OperandType(object):\n"
        "    @staticmethod\n"
        "    def isDynamic(t):\n"
        "        return t == 'dynamic'\n"),
    "ghidra/program/model/scalar.py": (
        "class Scalar(object):\n"
        "    def __init__(self, value):\n"
        "        self.value = value\n"
        "    def getUnsignedValue(self):\n"
        "        return self.value\n"),
}

BASE = 0x1_4000_0000


class Address(object):
    def __init__(self, value, space="ram"):
        self.value, self.space = value, space

    def add(self, n):
        return Address(self.value + n)

    def subtract(self, other):
        return self.value - other.value

    def getOffset(self):
        return self.value

    def isMemoryAddress(self):
        return self.space == "ram"

    def isExternalAddress(self):
        return self.space == "external"

    def isStackAddress(self):
        return self.space == "stack"

    def isRegisterAddress(self):
        return False


class Ref(object):
    def __init__(self, source, target, kind):
        self.source, self.target, self.kind = source, target, kind

    def getToAddress(self):
        return self.target

    def getFromAddress(self):
        return self.source

    def getReferenceType(self):
        kind = self.kind
        return type("RefType", (), {"isCall": lambda s: kind == "call", "isJump": lambda s: kind == "jump"})()


class Ins(object):
    """An instruction: its offset, length, flow ('call', 'jump' or None) and operands as (refs, address, scalars,
    mask bytes), offsets relative to the image base, None for an import."""

    def __init__(self, at, length, flow=None, operands=()):
        self.at, self.length, self.flow, self.operands = at, length, flow, list(operands)

    def _a(self, off):
        return Address(0, "external") if off is None else Address(BASE + off)

    def getAddress(self, i=None):
        if i is None:
            return Address(BASE + self.at)
        address = self.operands[i][1]
        return None if address is False else self._a(address)

    def getLength(self):
        return self.length

    def getNumOperands(self):
        return len(self.operands)

    def getOperandReferences(self, i):
        return [Ref(self.getAddress(), self._a(t), self.flow) for t in self.operands[i][0]]

    def getOpObjects(self, i):
        from ghidra.program.model.scalar import Scalar
        return [Scalar(v) for v in self.operands[i][2]]

    def getPrototype(self):
        operands = self.operands
        mask = lambda i: None if operands[i][3] is None else type(  # noqa: E731
            "Mask", (), {"getBytes": lambda s: [b - 256 if b > 127 else b for b in operands[i][3]]})()
        return type("Proto", (), {"getOperandValueMask": lambda s, i: mask(i)})()

    def getFlowType(self):
        flow = self.flow
        return type("Flow", (), {"isCall": lambda s: flow == "call", "isJump": lambda s: flow == "jump"})()

    def getFlows(self):
        return [self._a(op[0][0]) for op in self.operands if self.flow and op[0]]


class Program(object):
    def __init__(self, image, instructions):
        # The image as the loader maps it: headers, .text and .pdata at their RVAs.
        memory = bytearray(0x3000)
        memory[0:0x200] = image[0:0x200]
        memory[0x1000:0x1400] = image[0x200:0x600]
        memory[0x2000:0x2200] = image[0x600:0x800]
        self.memory_bytes, self.instructions = memory, instructions

    def get_bytes(self, address, n):
        off = address.value - BASE
        return [b - 256 if b > 127 else b for b in self.memory_bytes[off:off + n]]  # Java's signed bytes

    def getImageBase(self):
        return Address(BASE)

    def getMemory(self):
        return type("Memory", (), {"contains": lambda s, a: a.space == "ram" and BASE <= a.value < BASE + 0x3000})()

    def getListing(self):
        program = self
        return type("Listing", (), {"getInstructions": lambda s, aset, forward: [
            i for i in program.instructions if aset.first.value <= BASE + i.at <= aset.last.value]})()

    def getFunctionManager(self):
        return None

    def getReferenceManager(self):
        program = self
        return type("Refs", (), {"getReferencesTo": lambda s, a: [
            r for i in program.instructions for op in range(i.getNumOperands())
            for r in i.getOperandReferences(op) if r.target.space == "ram" and r.target.value == a.value]})()


def build_instructions(call, data, opcode=0x8B):
    """The first function of THREE rewritten: push; call another function (E8 rel32); a RIP-relative load
    (48 8B 05 disp32); a short jump back to its start; ret; the rest of its 48 bytes left as they are."""
    code = bytes([0x55]) + b"\xE8" + struct.pack("<i", call) + bytes([0x48, opcode, 0x05]) + struct.pack(
        "<i", data) + b"\xEB\xF1" + b"\xC3"
    instructions = [
        Ins(0x1000, 1),
        Ins(0x1001, 5, "call", [([0x1080], 0x1080, [], [0, 0xFF, 0xFF, 0xFF, 0xFF])]),
        Ins(0x1006, 7, None, [([], False, [], None), ([0x2008], 0x2008, [], [0, 0, 0xC7, 0xFF, 0xFF, 0xFF, 0xFF])]),
        Ins(0x100D, 2, "jump", [([0x1000], 0x1000, [], [0, 0xFF])]),
        Ins(0x100F, 1),
    ]
    return code + THREE[0][1][len(code):], instructions


class Glue(unittest.TestCase):
    def setUp(self):
        fake = tmpdir(self)
        for name, text in FAKE_GHIDRA_MODULES.items():
            write(fake, name, text)
        sys.path.insert(0, fake)
        self.addCleanup(sys.path.remove, fake)
        for name in [m for m in sys.modules if m == "ghidra" or m.startswith("ghidra.") or m == "ghidra_glue"]:
            del sys.modules[name]
        import ghidra_glue
        self.glue = ghidra_glue
        self.addCleanup(lambda: [sys.modules.pop(m) for m in list(sys.modules)
                                 if m == "ghidra" or m.startswith("ghidra.") or m == "ghidra_glue"])

    def image(self, call, data, opcode=0x8B):
        code, instructions = build_instructions(call, data, opcode)
        program = Program(synthetic_image([(0x1000, code)] + THREE[1:]), instructions)
        return self.glue.Image(program, program.get_bytes), code

    def test_the_masked_print_clears_what_moves_between_builds(self):
        a, code_a = self.image(0x7B, 0xFF1)
        b, code_b = self.image(-0x3000, 0x2468)
        self.assertEqual((a.size, a.entries), (0x3000, [(0x1000, 0x1030), (0x1030, 0x1075), (0x1080, 0x1180)]))
        self.assertNotEqual(fpcore.blake3_hex16(code_a), fpcore.blake3_hex16(code_b))
        self.assertEqual(a.masked_print(0x1000, 0x1030), b.masked_print(0x1000, 0x1030))
        changed, _ = self.image(0x7B, 0xFF1, opcode=0x89)
        self.assertNotEqual(a.masked_print(0x1000, 0x1030), changed.masked_print(0x1000, 0x1030))
        # Exactly the call's rel32 and the load's ModRM bits and disp32 were cleared.
        mask = bytearray(48)
        mask[2:6] = b"\xFF" * 4
        mask[8] = 0xC7
        mask[9:13] = b"\xFF" * 4
        self.assertEqual(a.masked_print(0x1000, 0x1030), fpcore.masked_digest(code_a, mask))
        # A function with no instructions decoded keeps its bytes as they are: victory-pe's hash.
        self.assertEqual(a.masked_print(0x1030, 0x1075), "925f0e7d3272ac8c8a773c78566835d6")

    def test_sites_and_jumps_are_image_offsets(self):
        image, _ = self.image(0x7B, 0xFF1)
        sites = image.sites_from(0x1000, 0x1030)
        self.assertEqual(sites, [(0x1001, 0x1080), (0x100D, 0x1000)])
        self.assertEqual(fpcore.call_graph(image.entries, sites), [(0x1000, 0x1080)])
        self.assertEqual(image.jumps(0x1000, 0x1030), [(0x100D, 2, 0x1000)])
        self.assertEqual(fpcore.loop_bounds(image.jumps(0x1000, 0x1030), 0x1006), (0x1000, 0x100F))
        self.assertEqual(image.sites_to(0x1080), [(0x1001, 0x1080)])
        self.assertEqual(image.offset(Address(0, "external")), None)
        self.assertEqual(image.offset(Address(BASE + 0x3000)), None)


# -- the scripts themselves ----------------------------------------------------------------------------------------

class Scripts(unittest.TestCase):
    def test_every_script_parses(self):
        for folder in (HERE, GHIDRA):
            for name in sorted(os.listdir(folder)):
                path = os.path.join(folder, name)
                with self.subTest(name=name):
                    if name.endswith(".py"):
                        with open(path) as f:
                            compile(f.read(), path, "exec")
                    elif name.endswith(".sh"):
                        run(["bash", "-n", path], clean_env(), 0)

    def test_the_passes_do_nothing_outside_ghidra(self):
        # Imported without Ghidra they define main and run nothing (Ghidra's globals are not there).
        code = ("import sys; sys.path.insert(0, %r)\n"
                "for name in ('fingerprint', 'functions', 'xrefs', 'pointer_use', 'wait_loop', 'decompile'):\n"
                "    module = __import__(name)\n"
                "    assert callable(module.main), name\n"
                "print('ok')\n") % GHIDRA
        done = run([sys.executable, "-B", "-c", code], clean_env(), 0)
        self.assertEqual(done.stdout.strip(), "ok")

    def test_the_help_of_each_shell_script(self):
        for name in ("session.sh", "perf_mem.sh", "threads.sh", "kb-init.sh", "ghidra/import.sh", "ghidra/pass.sh"):
            with self.subTest(name=name):
                done = run(["bash", os.path.join(HERE, name), "--help"], clean_env(), 0)
                self.assertGreater(len(done.stdout.splitlines()), 3)

    def test_pass_sh_checks_its_arguments_before_ghidra(self):
        env = clean_env(VL_RE=tmpdir(self))
        script = os.path.join(GHIDRA, "pass.sh")
        build = "0" * 32
        for args in (["nothex", "functions"], [build, "decompile"], [build, "xrefs"], [build, "xrefs", "main"],
                     [build, "pointer-use", "0x1000", "ptr"], [build, "pointer-use", "0x1000", "r/../x"],
                     [build, "wait-loop", "0x1", "0x2"], [build, "fingerprint", "0x1"],
                     [build, "decompile", "a.txt", "b.txt"], [build, "decompile", "a.txt", "--callers", "4"],
                     [build, "decompile", "a.txt", "--callers"], [build, "decompile", "a.txt", "--timeout", "0"],
                     [build, "decompile", "a.txt", "--code"]):
            with self.subTest(args=args):
                run(["bash", script, *args], env, 2)
        # decompile: its offsets file is read before Ghidra or the knowledge base is asked for, and a line that
        # is no offset is named by its number, not shown.
        d = tmpdir(self)
        done = run(["bash", script, build, "decompile", os.path.join(d, "none.txt")], env, 1)
        self.assertIn("is not a file", done.stderr)
        bad = write(d, "bad.txt", "+0x10\nmov rax, rbx\n")
        done = run(["bash", script, build, "decompile", bad], env, 1)
        self.assertIn("line 2: not an image offset", done.stderr)
        self.assertNotIn("mov rax", done.stdout + done.stderr)
        inside = write(os.path.join(d, "checkout"), "offsets.txt", "+0x10\n")
        write(os.path.join(d, "checkout"), ".victory-root", "")
        done = run(["bash", script, build, "decompile", inside], env, 1)
        self.assertIn("inside the checkout", done.stderr)
        # Well-formed, but no knowledge base there.
        done = run(["bash", script, build, "xrefs", "0x1000"], env, 1)
        self.assertIn("kb-init.sh", done.stderr)


# A stand-in for Ghidra's launchers: says how it was called, chatters as Ghidra does (naming the program), and
# writes the fact file a -postScript names: facts, code text, or nothing (FAKE_MODE good, code, fail).
FAKE_GHIDRA = r"""#!/usr/bin/env bash
echo "$(basename "$0") $*" >> "$FAKE_ARGS"
echo "INFO  REPORT: processing the-program-name.exe"
args=("$@")
out=""
for ((i = 0; i < ${#args[@]}; i++)); do
    if [ "${args[$i]}" = -postScript ]; then out="${args[$((i + 2))]}"; fi
done
case "${FAKE_MODE:-good}" in
    good) [ -z "$out" ] || printf '#facts xrefs 1\noffset\tfunction\trelation\tpeer\n0x10\t-\tnone\t-\n' > "$out" ;;
    code) [ -z "$out" ] || printf '#facts xrefs 1\noffset\tfunction\trelation\tpeer\nmov rax, rbx\t-\tnone\t-\n' > "$out" ;;
    fail) exit 1 ;;
    decompile) printf '# a run\noffset\tfunction\tsize\tlines\tstatus\n0x10\t0x10\t48\t2\tok\n0x20 ret\t-\t-\t-\tno-function\n' \
            > "$out/index.tsv"
        printf '/* ours */\nvoid f(void) { the_decompiled_text(); }\n' > "$out/0x10.c" ;;
    decompile-nothing) ;;
esac
"""


class GhidraShell(unittest.TestCase):
    """import.sh and pass.sh around a stand-in Ghidra: their own logic, not Ghidra's."""

    def setUp(self):
        self.d = tmpdir(self)
        self.ghidra = os.path.join(self.d, "ghidra-home")
        for launcher in ("analyzeHeadless", "pyghidraRun"):
            os.chmod(write(os.path.join(self.ghidra, "support"), launcher, FAKE_GHIDRA), 0o755)
        self.kb = os.path.join(self.d, "kb")
        run(["bash", KB_INIT, self.kb], clean_env(), 0)
        self.args = os.path.join(self.d, "args.txt")
        self.env = clean_env(VL_RE=self.kb, GHIDRA_HOME=self.ghidra, FAKE_ARGS=self.args)
        self.exe = write(self.d, "game", "a stand-in executable\n")

    def calls(self):
        with open(self.args) as f:
            return f.read().splitlines()

    def test_import_names_the_build_by_its_hash_and_keeps_ghidra_quiet(self):
        done = run(["bash", os.path.join(GHIDRA, "import.sh"), self.exe], self.env, 0)
        build = facts.build_id(self.exe)
        self.assertIn("build    " + build, done.stdout)
        self.assertNotIn("the-program-name", done.stdout + done.stderr)
        link = os.path.join(self.kb, "builds", build, build + ".exe")
        self.assertEqual(os.path.realpath(link), self.exe)
        self.assertTrue(os.path.isfile(os.path.join(self.kb, "builds", build, "imported")))
        self.assertEqual(self.calls(), [f"analyzeHeadless {self.kb}/ghidra re/{build} -import {link}"])
        with open(os.path.join(self.kb, "ghidra", "logs", f"import-{build}.log")) as f:
            self.assertIn("the-program-name", f.read())  # Ghidra's chatter is in the knowledge base
        done = run(["bash", os.path.join(GHIDRA, "import.sh"), self.exe], self.env, 0)
        self.assertIn("imported already", done.stdout)
        self.assertEqual(len(self.calls()), 1)

    def test_import_refuses_an_executable_inside_the_checkout(self):
        checkout = os.path.join(self.d, "checkout")
        write(checkout, ".victory-root", "")
        exe = write(checkout, "game", "x\n")
        done = run(["bash", os.path.join(GHIDRA, "import.sh"), exe], self.env, 1)
        self.assertIn("inside the checkout", done.stderr)
        self.assertFalse(os.path.exists(self.args))

    def imported(self):
        build = "ab" * 16
        write(os.path.join(self.kb, "builds", build), "imported", "x\n")
        return build

    def test_a_pass_runs_read_only_from_the_knowledge_base_and_keeps_facts(self):
        build = self.imported()
        done = run(["bash", os.path.join(GHIDRA, "pass.sh"), build, "xrefs", "0x10", "20"], self.env, 0)
        out = os.path.join(self.kb, "builds", build, "facts", "xrefs-10.tsv")
        self.assertIn("ok", done.stdout)
        self.assertNotIn("the-program-name", done.stdout + done.stderr)
        self.assertEqual(facts.read(out)[0][0], "xrefs")
        scripts = os.path.join(self.kb, "ghidra", "scripts")
        self.assertEqual(self.calls(), [f"pyghidraRun --headless {self.kb}/ghidra re/{build} -process -readOnly "
                                        f"-noanalysis -scriptPath {scripts} -postScript xrefs.py {out} 0x10 20"])
        for name in ("facts.py", "fpcore.py", "ghidra_glue.py", "xrefs.py", "wait_loop.py"):
            self.assertTrue(os.path.isfile(os.path.join(scripts, name)), name)
        # Jython asked for: analyzeHeadless.
        run(["bash", os.path.join(GHIDRA, "pass.sh"), build, "wait-loop", "0x10"], dict(self.env, GHIDRA_PY="jython"), 0)
        self.assertTrue(self.calls()[-1].startswith("analyzeHeadless "), self.calls()[-1])

    def test_a_pass_that_writes_code_text_or_nothing_keeps_nothing(self):
        build = self.imported()
        out = os.path.join(self.kb, "builds", build, "facts", "xrefs-10.tsv")
        done = run(["bash", os.path.join(GHIDRA, "pass.sh"), build, "xrefs", "0x10"], dict(self.env, FAKE_MODE="code"), 1)
        self.assertIn("not facts: deleted", done.stderr)
        self.assertNotIn("mov rax", done.stdout + done.stderr)
        self.assertFalse(os.path.exists(out))
        done = run(["bash", os.path.join(GHIDRA, "pass.sh"), build, "xrefs", "0x10"], dict(self.env, FAKE_MODE="fail"), 1)
        self.assertIn("wrote nothing", done.stderr)
        # A build not imported is refused before Ghidra.
        calls = len(self.calls())
        run(["bash", os.path.join(GHIDRA, "pass.sh"), "cd" * 16, "functions"], self.env, 1)
        self.assertEqual(len(self.calls()), calls)

    def test_the_decompile_pass_writes_into_the_knowledge_base_and_says_counts_only(self):
        build = self.imported()
        offsets = write(self.d, "offsets.txt", "# two\n+0x10\t# a site\n0x20 ret\n")
        out = os.path.join(self.kb, "ghidra", "decompiled")
        done = run(["bash", os.path.join(GHIDRA, "pass.sh"), build, "decompile", offsets, "--callers", "1"],
                   dict(self.env, FAKE_MODE="decompile"), 0)
        scripts = os.path.join(self.kb, "ghidra", "scripts")
        self.assertEqual(self.calls(), [f"pyghidraRun --headless {self.kb}/ghidra re/{build} -process -readOnly "
                                        f"-noanalysis -scriptPath {scripts} -postScript decompile.py {out} "
                                        f"{offsets} 1 120"])
        self.assertIn("offsets  2\n", done.stdout)
        self.assertIn("2 offsets in 1 functions: 1 decompiled, 1 offsets in no function\n", done.stdout)
        self.assertIn("written  " + out, done.stdout)
        self.assertNotIn("the_decompiled_text", done.stdout + done.stderr)
        self.assertNotIn("the-program-name", done.stdout + done.stderr)
        self.assertTrue(os.path.isfile(os.path.join(out, "0x10.c")))
        self.assertEqual(stat.S_IMODE(os.stat(out).st_mode) & 0o077, 0)
        for name in ("dccore.py", "decompile.py"):
            self.assertTrue(os.path.isfile(os.path.join(scripts, name)), name)
        # A run that writes no index failed, and says where Ghidra's log is; --timeout reaches the pass.
        done = run(["bash", os.path.join(GHIDRA, "pass.sh"), build, "decompile", offsets, "--timeout", "30"],
                   dict(self.env, FAKE_MODE="decompile-nothing"), 1)
        self.assertIn("wrote nothing", done.stderr)
        self.assertFalse(os.path.exists(os.path.join(out, "index.tsv")))
        self.assertTrue(self.calls()[-1].endswith(f" {offsets} 0 30"), self.calls()[-1])


# -- the decompile pass: dccore.py, and decompile.py against a stand-in of the Ghidra classes it uses ----------------

class KbCase(unittest.TestCase):
    def kb(self):
        """A knowledge base's ghidra/decompiled folder, and a folder inside a checkout."""
        d = tmpdir(self)
        write(os.path.join(d, "kb"), ".victory-kb", "")
        write(os.path.join(d, "checkout"), ".victory-root", "")
        out = os.path.join(d, "kb", "ghidra", "decompiled")
        os.makedirs(out)
        return d, out


class DecompileCore(KbCase):
    def test_an_offsets_file_is_offsets_and_nothing_else(self):
        text = "# from victory re sites\n+0x1a2b\t# a key: loads 3\n0x10 ret # a chain\n\n  +0x1A2B  \n0x10\n"
        self.assertEqual(dccore.parse_offsets(text), [(0x10, False), (0x10, True), (0x1a2b, False)])
        for bad, line in (("+0x10\nmain\n", 2), ("1a2b\n", 1), ("+0x123456789\n", 1), ("+0x10 call\n", 1),
                          ("+0x10 ret ret\n", 1), ("# nothing\n", 1), ("\n\n+0x10\n-0x10\n", 4)):
            with self.subTest(bad=bad):
                with self.assertRaises(dccore.OffsetsError) as raised:
                    dccore.parse_offsets(bad)
                self.assertEqual(raised.exception.line, line)
                self.assertNotIn("main", str(raised.exception))
        many = "".join("+0x%x\n" % i for i in range(dccore.MAX_OFFSETS + 1))
        self.assertRaises(dccore.OffsetsError, dccore.parse_offsets, many)

    # Three functions: 0x1000 (0x30 bytes), 0x1030 (0x40), 0x2000 (0x10); 0x1030 and 0x2000 call 0x1000, and
    # 0x2000 calls 0x1030 and itself.
    SIZES = {0x1000: 0x30, 0x1030: 0x40, 0x2000: 0x10}
    CALLERS = {0x1000: [0x2000, 0x1030, 0x1030], 0x1030: [0x2000], 0x2000: [0x2000]}

    def locate(self, offset):
        for entry, size in self.SIZES.items():
            if entry <= offset < entry + size:
                return entry, size
        return None

    def callers_of(self, entry):
        return [(caller, self.SIZES[caller]) for caller in self.CALLERS[entry]]

    def test_each_function_once_and_callers_within_bounds(self):
        asked = [(0x1004, False), (0x1010, False), (0x1030, True), (0x1030, False), (0x5000, False)]
        functions, rows, left_out = dccore.plan(asked, self.locate, self.callers_of, 0)
        # A return address at a function's first byte belongs to the function before it: the call is there.
        self.assertEqual(rows, [(0x1004, False, 0x1000), (0x1010, False, 0x1000), (0x1030, True, 0x1000),
                                (0x1030, False, 0x1030), (0x5000, False, None)])
        self.assertEqual(sorted(functions), [0x1000, 0x1030])
        self.assertEqual(functions[0x1000], {"size": 0x30, "asked": asked[:3], "calls": [], "level": 0})
        self.assertEqual(left_out, 0)
        # One level up: 0x2000 joins as a caller of both; 0x1030, asked for itself, also calls 0x1000.
        functions, _, _ = dccore.plan(asked[:4], self.locate, self.callers_of, 1)
        self.assertEqual(sorted(functions), [0x1000, 0x1030, 0x2000])
        self.assertEqual((functions[0x2000]["level"], functions[0x2000]["calls"]), (1, [0x1000, 0x1030]))
        self.assertEqual((functions[0x1030]["level"], functions[0x1030]["calls"]), (0, [0x1000]))
        # Two levels from 0x1000 alone: 0x1030 and 0x2000 at level 1; a function calling itself adds nothing.
        functions, _, _ = dccore.plan([(0x1000, False)], self.locate, self.callers_of, 2)
        self.assertEqual({e: f["level"] for e, f in functions.items()}, {0x1000: 0, 0x1030: 1, 0x2000: 1})
        self.assertEqual(functions[0x2000]["calls"], [0x1000, 0x1030])
        self.assertRaises(ValueError, dccore.plan, asked, self.locate, self.callers_of, dccore.MAX_CALLER_DEPTH + 1)
        # The bounds: callers of one function, and functions a run.
        crowd = lambda entry: [(0x10000 + 0x10 * i, 0x10) for i in range(dccore.MAX_CALLERS_EACH + 3)]  # noqa: E731
        functions, _, left_out = dccore.plan([(0x1000, False)], self.locate, crowd, 1)
        self.assertEqual((len(functions), left_out), (1 + dccore.MAX_CALLERS_EACH, 3))
        self.assertEqual(max(functions), 0x10000 + 0x10 * (dccore.MAX_CALLERS_EACH - 1))
        everywhere = lambda offset: (offset, 1)  # noqa: E731
        full = [(i, False) for i in range(dccore.MAX_FUNCTIONS)]
        functions, _, left_out = dccore.plan(full, everywhere, crowd, 1)
        self.assertEqual((len(functions), left_out), (dccore.MAX_FUNCTIONS, dccore.MAX_FUNCTIONS * 11))
        self.assertRaises(ValueError, dccore.plan, full + [(0x999999, False)], everywhere, crowd, 0)

    def test_offsets_are_marked_on_the_lines_the_decompiler_places_them(self):
        marks = [(0x1000, 0x1003, 2), (0x1004, 0x1008, 4), (0x1004, 0x1008, 5), (0x1010, 0x1014, 4),
                 (0x1020, 0x1024, 99), (0x1009, 0x1008, 3)]
        asked = [(0x1006, False), (0x1009, True), (0x100c, False), (0x0fff, False), (0x1022, False)]
        self.assertEqual(dccore.marked_lines(6, asked, marks), {
            (0x1006, False): (True, [4, 5]),
            (0x1009, True): (True, [4, 5]),      # the byte before a return address: the call
            (0x100c, False): (False, [4, 5]),    # in no token: the nearest that starts below it
            (0x1022, False): (False, [4]),       # its own token names a line the text does not have
        })

    def test_a_function_file_is_our_header_then_the_text(self):
        function = {"size": 48, "asked": [(0x1006, False), (0x1009, True), (0x0fff, False)], "calls": [0x900],
                    "level": 2}
        text = "\nvoid f(long *p)\n{\n  *p = 1;\n  g(p);\n}\n\n"
        content, count = dccore.function_file(0x1000, function, "ok", text,
                                              [(0x1004, 0x1008, 4), (0x1004, 0x1008, 5)], 120)
        lines = content.split("\n")
        self.assertEqual(count, 6)
        header = lines[:lines.index(" */") + 2]
        self.assertEqual(header[:8], [
            "/*",
            " * function  +0x1000",
            " * size      48 bytes",
            " * asked     +0x1006: line %d, %d" % (len(header) + 4, len(header) + 5),
            " * asked     +0x1009 (a return address: the call before it): line %d, %d" % (len(header) + 4,
                                                                                       len(header) + 5),
            " * asked     +0xfff: no line known",
            " * caller    2 up, of +0x900",
            " * status    ok",
        ])
        self.assertEqual(lines[len(header):], [
            "", "void f(long *p)", "{", "  *p = 1;  /* <== +0x1006 */  /* <== +0x1009 */",
            "  g(p);  /* <== +0x1006 */  /* <== +0x1009 */", "}", ""])
        # The line the header names is the line of the file.
        self.assertEqual(lines[len(header) + 4 - 1], "  *p = 1;  /* <== +0x1006 */  /* <== +0x1009 */")
        self.assertTrue(content.endswith("}\n"))
        content, count = dccore.function_file(0x1000, dict(function, level=0), "timeout", None, [], 45)
        self.assertEqual(count, 0)
        self.assertIn(" * status    the decompiler did not finish in 45 seconds\n", content)
        self.assertNotIn("caller", content)

    def test_a_run_writes_each_function_once_and_an_index(self):
        d, out = self.kb()
        write(out, "0xdead.c", "an earlier run\n")
        write(out, "index.tsv", "an earlier run\n")
        write(out, "notes.txt", "the owner's own\n")
        asked_of = []

        def decompile(entry):
            asked_of.append(entry)
            if entry == 0x1030:
                return "timeout", "half a text", []
            return "ok", u"void f_%x(void)\n{\n  return; // é\n}\n" % entry, [(entry + 4, entry + 8, 3)]

        counts = dccore.run(out, "+0x1004\n+0x1005 # the same function\n0x1040\n+0x5000\n", self.locate,
                            self.callers_of, decompile, depth=1, timeout=7)
        self.assertEqual(asked_of, [0x1000, 0x1030, 0x2000])
        self.assertEqual(sorted(os.listdir(out)), ["0x1000.c", "0x2000.c", "index.tsv", "notes.txt"])
        with open(os.path.join(out, "index.tsv")) as f:
            self.assertEqual(f.read().split("\n")[1:], [
                "offset\tfunction\tsize\tlines\tstatus",
                "0x1004\t0x1000\t48\t4\tok",
                "0x1005\t0x1000\t48\t4\tok",
                "0x1040\t0x1030\t64\t0\ttimeout",
                "0x5000\t-\t-\t-\tno-function",
                "-\t0x2000\t16\t4\tok",
                ""])
        self.assertEqual(counts, {"offsets": 4, "functions": 3, "callers": 1, "left_out": 0, "ok": 2, "timeout": 1,
                                  "failed": 0, "no-function": 1})
        self.assertEqual(dccore.summary_text(counts), "4 offsets in 2 functions, 1 callers: 2 decompiled, "
                                                      "1 not finished in time, 1 offsets in no function")
        with open(os.path.join(out, "0x1000.c"), encoding="utf-8") as f:
            text = f.read()
        self.assertIn(" * function  +0x1000\n", text)
        self.assertIn(u"  return; // é  /* <== +0x1004 */  /* <== +0x1005 */\n", text)
        with open(os.path.join(out, "0x2000.c")) as f:
            self.assertIn(" * caller    1 up, of +0x1000 +0x1030\n", f.read())
        # The same through the command line: counts, and an index that is not one refused by its line.
        done = run([sys.executable, "-I", os.path.join(GHIDRA, "dccore.py"), "summary", out], clean_env(), 0)
        self.assertEqual(done.stdout, "4 offsets in 2 functions, 1 callers: 2 decompiled, 1 not finished in time, "
                                      "1 offsets in no function\n")
        with open(os.path.join(out, "index.tsv"), "a") as f:
            f.write("0x10\t0x10\t1\t1\tvoid f(void)\n")
        done = run([sys.executable, "-I", os.path.join(GHIDRA, "dccore.py"), "summary", out], clean_env(), 1)
        self.assertIn("line 8: not an index row", done.stderr)
        self.assertNotIn("void", done.stdout + done.stderr)

    def test_nothing_is_written_outside_a_knowledge_base_or_inside_the_checkout(self):
        d, out = self.kb()
        nothing = lambda *a: self.fail("asked before the folder was checked")  # noqa: E731
        inside = os.path.join(d, "checkout", "decompiled")
        os.makedirs(inside)
        nowhere = os.path.join(d, "elsewhere")
        os.makedirs(nowhere)
        # A knowledge base that lies inside a checkout is still inside the checkout; so is a link into one.
        nested = os.path.join(d, "checkout", "kb", "ghidra")
        write(os.path.join(d, "checkout", "kb"), ".victory-kb", "")
        os.makedirs(nested)
        link = os.path.join(d, "kb", "ghidra", "link")
        os.symlink(inside, link)
        for folder, why in ((inside, "inside the checkout"), (nested, "inside the checkout"),
                            (link, "inside the checkout"), (nowhere, "not inside a knowledge base")):
            with self.subTest(folder=folder):
                with self.assertRaises(ValueError) as raised:
                    dccore.run(folder, "+0x1000\n", nothing, nothing, nothing)
                self.assertIn(why, str(raised.exception))
                self.assertEqual(os.listdir(folder), [])
        # An offsets file that is not one is refused before anything of an earlier run is removed.
        write(out, "0x10.c", "kept\n")
        self.assertRaises(dccore.OffsetsError, dccore.run, out, "main\n", nothing, nothing, nothing)
        self.assertEqual(os.listdir(out), ["0x10.c"])


class DecompileFunction(object):
    """A function as decompile.py asks Ghidra of it: its entry, its body's size, who calls it, and what the
    decompiler answers (text and tokens, 'timeout', or 'failed')."""

    def __init__(self, entry, size, answer, callers=()):
        self.entry, self.size, self.answer, self.callers, self.asked = entry, size, answer, list(callers), []

    def isExternal(self):
        return self.entry is None

    def getEntryPoint(self):
        return Address(BASE + self.entry)

    def getBody(self):
        size = self.size
        return type("Body", (), {"getNumAddresses": lambda s: size})()

    def getCallingFunctions(self, monitor):
        return self.callers

    def result(self, seconds):
        self.asked.append(seconds)
        answer = self.answer

        def token(low, high, line):
            address = lambda off: None if off is None else Address(BASE + off)  # noqa: E731
            parent = None if line is None else type("Line", (), {"getLineNumber": lambda s: line})()
            return type("Token", (), {"getMinAddress": lambda s: address(low), "getMaxAddress": lambda s: address(high),
                                      "getLineParent": lambda s: parent})()

        text, tokens = answer if isinstance(answer, tuple) else (None, [])
        done = None if text is None else type("Done", (), {"getC": lambda s: text})()
        if tokens == "broken":
            markup = type("Markup", (), {"flatten": lambda s, into: 1 // 0})()
        else:
            markup = type("Markup", (), {"flatten": lambda s, into: into.extend(token(*t) for t in tokens)})()
        return type("Results", (), {
            "isTimedOut": lambda s: answer == "timeout",
            "decompileCompleted": lambda s: text is not None,
            "getDecompiledFunction": lambda s: done,
            "getCCodeMarkup": lambda s: markup})()


class DecompileProgram(object):
    def __init__(self, functions):
        self.functions = functions

    def getImageBase(self):
        return Address(BASE)

    def getMemory(self):
        return type("Memory", (), {"contains": lambda s, a: a.space == "ram" and BASE <= a.value < BASE + 0x3000})()

    def getFunctionManager(self):
        functions = self.functions
        return type("Functions", (), {"getFunctionContaining": lambda s, a: next(
            (f for f in functions if f.entry is not None and f.entry <= a.value - BASE < f.entry + f.size), None)})()


class DecompileScript(KbCase):
    def setUp(self):
        fake = tmpdir(self)
        for name, text in FAKE_GHIDRA_MODULES.items():
            write(fake, name, text)
        sys.path.insert(0, fake)
        self.addCleanup(sys.path.remove, fake)
        forget = lambda: [sys.modules.pop(m) for m in list(sys.modules)  # noqa: E731
                          if m.split(".")[0] in ("ghidra", "java", "decompile")]
        forget()
        self.addCleanup(forget)
        import decompile
        self.script = decompile

    def test_the_functions_holding_the_offsets_are_written_with_their_callers(self):
        d, out = self.kb()
        outer = DecompileFunction(0x2000, 0x10, "timeout")
        imported = DecompileFunction(None, 0, "failed")
        elsewhere = DecompileFunction(0x9000, 0x10, "failed")       # not in the image's memory
        middle = DecompileFunction(0x1030, 0x40, ("void middle(void)\n{\n  inner();\n}\n", "broken"), [outer])
        inner = DecompileFunction(0x1000, 0x30, ("void inner(long *p)\n{\n  *p = 1;\n}\n", [
            (0x1004, 0x1008, 3), (None, None, 1), (0x1004, 0x1008, None), (0x9000, 0x9004, 2)]),
            [middle, imported, elsewhere])
        offsets = write(d, "offsets.txt", "+0x1006\t# a store\n+0x1035 ret\n+0x2800\n")
        out_text = io.StringIO()
        with contextlib.redirect_stdout(out_text):
            self.script.main(DecompileProgram([inner, middle, outer]), None, [out, offsets, "1", "33"])
        self.assertEqual(out_text.getvalue(), "decompile  3 offsets in 2 functions, 1 callers: 2 decompiled, "
                                              "1 not finished in time, 1 offsets in no function\n")
        self.assertEqual((inner.asked, middle.asked, outer.asked, imported.asked), ([33], [33], [33], []))
        self.assertEqual(sorted(os.listdir(out)), ["0x1000.c", "0x1030.c", "index.tsv"])
        with open(os.path.join(out, "index.tsv")) as f:
            self.assertEqual(f.read().split("\n")[2:], [
                "0x1006\t0x1000\t48\t4\tok", "0x1035 ret\t0x1030\t64\t4\tok", "0x2800\t-\t-\t-\tno-function",
                "-\t0x2000\t16\t0\ttimeout", ""])
        with open(os.path.join(out, "0x1000.c")) as f:
            text = f.read()
        self.assertIn("  *p = 1;  /* <== +0x1006 */\n", text)
        # Tokens Ghidra does not answer for as expected: the text without marks.
        with open(os.path.join(out, "0x1030.c")) as f:
            text = f.read()
        self.assertIn(" * asked     +0x1035 (a return address: the call before it): no line known\n", text)
        self.assertIn("\nvoid middle(void)\n{\n  inner();\n}\n", text)
        from ghidra.app.decompiler import DecompInterface
        self.assertEqual((len(DecompInterface.open), len(DecompInterface.disposed)), (1, 1))

    def test_the_script_refuses_a_folder_that_is_no_knowledge_base(self):
        d, out = self.kb()
        offsets = write(d, "offsets.txt", "+0x1006\n")
        inside = os.path.join(d, "checkout", "out")
        os.makedirs(inside)
        with self.assertRaises(ValueError):
            self.script.main(DecompileProgram([]), None, [inside, offsets, "0", "120"])
        self.assertRaises(ValueError, self.script.main, DecompileProgram([]), None, [out, offsets, "0"])
        self.assertEqual(os.listdir(inside), [])


if __name__ == "__main__":
    unittest.main()
