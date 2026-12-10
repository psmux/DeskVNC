"""Turn secbench logs into per round timings.

usage: analyze.py events.log watch-all.log
"""
import re
import statistics
import sys

events = [l.split(' ', 1) for l in open(sys.argv[1]).read().splitlines() if l.strip()]
watch = []
for l in open(sys.argv[2]).read().splitlines():
    m = re.match(r'([UKNES]) ([\d.]+) (.*)', l)
    if m:
        watch.append((m.group(1), float(m.group(2)), m.group(3)))

rounds = {}
for t, rest in events:
    m = re.match(r'round (\d+) (\w+)(?: (\d+))?', rest)
    if not m:
        continue
    r = rounds.setdefault(int(m.group(1)), {})
    if m.group(2) == 'consent_start':
        r['cs'] = float(m.group(3))
    else:
        r[m.group(2)] = float(t)


def luma(rest):
    m = re.search(r'luma=([\d.]+)', rest)
    return float(m.group(1)) if m else None


def burst(after, until, gap=300):
    """First and last update of the burst starting after `after`."""
    us = [(t, r) for k, t, r in watch if k == 'U' and after < t < until]
    if not us:
        return None, None, []
    first = us[0][0]
    last = first
    seen = [us[0]]
    for t, r in us[1:]:
        if t - last > gap:
            break
        last = t
        seen.append((t, r))
    return first, last, seen


rows = []
for n in sorted(rounds):
    r = rounds[n]
    if 'cs' not in r:
        continue
    cs = r['cs']
    esc = r.get('escape_sent', cs + 5000)
    end = min([rounds[m]['cs'] for m in rounds if m > n and 'cs' in rounds[m]] + [cs + 30000])
    sec = next((t for k, t, x in watch if k == 'N' and 'secure=true' in x and t > cs - 50 and t < esc), None)
    ended = next((t for k, t, x in watch if k == 'E' and t > cs and t < end), None)
    start = sec if sec else cs
    pf, ps, seen = burst(start, esc - 500)
    black = sum(1 for k, t, x in watch if k == 'U' and cs < t < end and (luma(x) or 99) < 3)
    key = next((t for k, t, x in watch if k == 'K' and t > cs and t < end), None)
    norm = next((t for k, t, x in watch if k == 'N' and 'secure=false' in x and key and t > key and t < end), None)
    bf, bs, bseen = burst(norm if norm else (key or esc), end) if (norm or key) else (None, None, [])
    rows.append(dict(
        round=n,
        switch_after_consent=(sec - cs) if sec else None,
        ended_after_consent=(ended - cs) if ended else None,
        prompt_first_after_consent=(pf - cs) if pf else None,
        prompt_first_after_switch=(pf - sec) if pf and sec else None,
        prompt_sharp_after_switch=(ps - sec) if ps and sec else None,
        prompt_sharp_after_consent=(ps - cs) if ps else None,
        prompt_updates=len(seen),
        key_to_consent_gone=(r['consent_gone'] - key) if key and 'consent_gone' in r else None,
        key_to_normal_notice=(norm - key) if norm and key else None,
        back_first_after_notice=(bf - norm) if bf and norm else None,
        back_sharp_after_notice=(bs - norm) if bs and norm else None,
        back_first_after_key=(bf - key) if bf and key else None,
        back_updates=len(bseen),
        black=black,
        escape_failed='escape_did_not_close' in r,
    ))

keys = [k for k in rows[0] if k != 'round'] if rows else []
for row in rows:
    print(row)
print()
print('metric | n | p50 | worst | values')
for k in keys:
    vals = [row[k] for row in rows if isinstance(row[k], (int, float)) and not isinstance(row[k], bool)]
    if k == 'escape_failed':
        print(f'{k} | {sum(1 for row in rows if row[k])} of {len(rows)}')
        continue
    if not vals:
        print(f'{k} | 0')
        continue
    print(f'{k} | {len(vals)} | {statistics.median(vals):.0f} | {max(vals):.0f} | {[round(v) for v in vals]}')
