#!/usr/bin/env python3
"""TERM-38.1, TERM-47 (ferrite#523): the tx-bench image's feature set, which has to fit in 948 KB:
`python3 -m unittest discover -s tools/tests`.

tools/mkbtf.sh builds tx-bench without the VT100 pages and without `bench-extra` (`fsk`, `synthfsk`: no tool calls
them); the `bench` feature mustn't pull `bench-extra` back in, and no tool in tools/ may need a command only a
bench-extra build has.
"""
import os
import re
import unittest

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")


def read(*p):
    with open(os.path.join(ROOT, *p), encoding="utf-8") as f:
        return f.read()


def features(toml):
    """The [features] table of a Cargo.toml: name -> list of what it turns on (one-line entries only)."""
    sec = toml.split("[features]", 1)[1].split("\n[", 1)[0]
    return {m.group(1): re.findall(r'"([^"]+)"', m.group(2)) for m in re.finditer(r'^([\w-]+)\s*=\s*\[(.*)\]', sec, re.M)}


def closure(feats, name):
    """Every firmware feature `name` turns on, itself included (other crates' features as written)."""
    seen, todo = set(), [name]
    while todo:
        f = todo.pop()
        if f not in seen:
            seen.add(f)
            todo += feats.get(f, [])
    return seen


class TxBench(unittest.TestCase):
    def setUp(self):
        self.fw = features(read("firmware", "Cargo.toml"))
        line = [l for l in read("tools", "mkbtf.sh").splitlines() if l.strip().startswith("tx-bench)")]
        self.assertEqual(len(line), 1, "one tx-bench case in mkbtf.sh")
        m = re.search(r'build="fw (.*?)"', line[0])
        self.build = m.group(1).split()
        self.feats = set(self.build[self.build.index("--features") + 1].split(","))

    def test_no_vt100_pages(self):
        self.assertIn("--no-default-features", self.build)
        on = set().union(*(closure(self.fw, f) for f in self.feats))
        self.assertNotIn("vt100", on)
        self.assertNotIn("ferrite-app/vt100", on)
        self.assertIn("sat-predict", on, "the user build's satellite predictions stay")

    def test_no_bench_extra(self):
        on = set().union(*(closure(self.fw, f) for f in self.feats))
        self.assertIn("bench", on)
        self.assertFalse({"bench-extra", "ferrite-app/bench-extra", "ferrite-core/bench-extra"} & on, on)

    def test_bench_extra_is_its_own(self):
        self.assertNotIn("bench-extra", closure(self.fw, "bench"))
        self.assertNotIn("bench-extra", closure(self.fw, "bringup"))
        self.assertIn("ferrite-app/bench-extra", self.fw["bench-extra"])

    def test_no_tool_calls_an_extra_command(self):
        cmd = read("crates", "ferrite-app", "src", "term", "cmd.rs")
        extra = re.search(r'EXTRA_ONLY: \[&str; \d+\] = \[(.*?)\];', cmd).group(1)
        names = re.findall(r'"([^"]+)"', extra)
        self.assertEqual(sorted(names), ["fsk", "synthfsk"])
        # a terminal or CMD line a tool sends starts with the command's word
        sent = re.compile(r'''(?:cmd|term|send|keys?)\(\s*f?["'](%s)\b''' % "|".join(names))
        for d, _, files in os.walk(os.path.join(ROOT, "tools")):
            for f in files:
                if f.endswith(".py"):
                    with open(os.path.join(d, f), encoding="utf-8", errors="replace") as fh:
                        hit = sent.search(fh.read())
                    self.assertIsNone(hit, f"{f} sends {hit and hit.group(1)}: a bench-extra command")


if __name__ == "__main__":
    unittest.main()
