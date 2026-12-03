"""Function identities of build a that build b lacks, with b's candidates for each, by their callers and callees.

A function's identity is its length and masked hash (fingerprint.py). An identity of a that b does not have is a
function that changed (or went). Its candidates in b are b's functions whose identity a does not have, ranked by
how many of the missing function's callers' and callees' identities they share (shared, then the nearest length,
then the lowest offset); the best three are listed, or a row with no candidate. Identities that sit around more
than COMMON functions of b say nothing about any one of them and are not counted.

    python3 diff_builds.py A B [-o OUT]

A and B are build folders of the knowledge base (each with facts/fingerprints.tsv and facts/functions.tsv, from
pass.sh's fingerprint and functions passes), or build ids under $VL_RE/builds. Plain Python: no Ghidra needed.
Writes a fact file (schema missing) to OUT, else to the terminal; offsets, lengths, hashes and counts only.
"""

import argparse
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import facts  # noqa: E402

TOP = 3
COMMON = 64


def identities(rows):
    """{offset: (length, hash)} from fingerprints rows (strings, as parsed)."""
    return {int(offset, 16): (int(length), digest) for offset, length, digest in rows}


def neighbours(edges):
    """({callee: {callers}}, {caller: {callees}}) from calls rows."""
    callers, callees = {}, {}
    for caller, callee in edges:
        callers.setdefault(callee, set()).add(caller)
        callees.setdefault(caller, set()).add(callee)
    return callers, callees


def profile(offset, ids, callers, callees):
    """The identities around a function: (its callers', its callees')."""
    return (set(ids[c] for c in callers.get(offset, ()) if c in ids),
            set(ids[c] for c in callees.get(offset, ()) if c in ids))


def missing(a_ids, a_edges, b_ids, b_edges, top=TOP, common=COMMON):
    """missing rows: (offset in a, length, hash, candidate in b or None, shared, callers, callees)."""
    in_a, in_b = set(a_ids.values()), set(b_ids.values())
    a_callers, a_callees = neighbours(a_edges)
    b_callers, b_callees = neighbours(b_edges)
    # b's functions a does not have, indexed by the identities around them.
    index = {}
    for offset, ident in b_ids.items():
        if ident in in_a:
            continue
        around_callers, around_callees = profile(offset, b_ids, b_callers, b_callees)
        for role, around in (("caller", around_callers), ("callee", around_callees)):
            for other in around:
                index.setdefault((role, other), []).append(offset)
    rows = []
    for offset in sorted(a_ids):
        ident = a_ids[offset]
        if ident in in_b:
            continue
        around_callers, around_callees = profile(offset, a_ids, a_callers, a_callees)
        scores = {}
        for role, around in (("caller", around_callers), ("callee", around_callees)):
            for other in around:
                holders = index.get((role, other), ())
                if len(holders) > common:
                    continue
                for candidate in holders:
                    scores[candidate] = scores.get(candidate, 0) + 1
        ranked = sorted(scores, key=lambda c: (-scores[c], abs(b_ids[c][0] - ident[0]), c))[:top]
        counts = (len(a_callers.get(offset, ())), len(a_callees.get(offset, ())))
        if not ranked:
            rows.append((offset, ident[0], ident[1], None, 0) + counts)
        for candidate in ranked:
            rows.append((offset, ident[0], ident[1], candidate, scores[candidate]) + counts)
    return rows


def load_build(where):
    """A build's identities and call edges from its fact files."""
    if not os.path.isdir(where):
        where = os.path.join(os.environ.get("VL_RE") or os.path.join(
            os.environ.get("VL_HOME") or os.path.join(os.environ.get("XDG_DATA_HOME") or os.path.expanduser(
                "~/.local/share"), "victory-linux"), "re"), "builds", where)
    prints = facts.section(facts.read(os.path.join(where, "facts", "fingerprints.tsv")), "fingerprints")
    edges = facts.section(facts.read(os.path.join(where, "facts", "functions.tsv")), "calls")
    return identities(prints), [(int(a, 16), int(b, 16)) for a, b in edges]


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("a")
    p.add_argument("b")
    p.add_argument("-o", "--out")
    args = p.parse_args(argv)
    try:
        a_ids, a_edges = load_build(args.a)
        b_ids, b_edges = load_build(args.b)
    except (OSError, facts.FactError) as e:
        print("ERROR: %s" % e, file=sys.stderr)
        return 1
    sections = [("missing", missing(a_ids, a_edges, b_ids, b_edges))]
    if args.out:
        facts.write(args.out, sections)
        print("missing  %d rows in %s" % (len(sections[0][1]), args.out))
    else:
        sys.stdout.write(facts.render(sections))
    return 0


if __name__ == "__main__":
    sys.exit(main())
