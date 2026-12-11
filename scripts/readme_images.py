"""Draws the pictures in the README.

    cargo run --release --example trace -- 54159 forget-vote > run.json
    cargo run --release --example seedmap > seeds.csv
    python scripts/readme_images.py run.json seeds.csv docs/img

Needs Pillow. The run and the seed list come from the simulator; nothing here is made up.
"""

import json
import math
import sys
from collections import defaultdict
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

BACKGROUND = (22, 23, 27)
PANEL = (32, 33, 38)
LINE = (58, 60, 67)
TEXT = (230, 230, 230)
MUTED = (154, 156, 163)
DIM = (92, 94, 101)
ORANGE = (230, 159, 0)
BLUE = (63, 155, 208)
GREEN = (0, 158, 115)
RED = (229, 96, 58)

# The animation starts here, just before the first partition of the shrunk run.
WINDOW = 1_200_000

FONTS = Path("/usr/share/fonts/opentype/inter")


def font(weight, size):
    for path in (FONTS / f"Inter-{weight}.otf", Path(f"Inter-{weight}.otf")):
        if path.exists():
            return ImageFont.truetype(str(path), size)
    return ImageFont.load_default(size)


def hexc(rgb):
    return "#%02x%02x%02x" % rgb


# ---------------------------------------------------------------------------------------------
# The run, replayed
# ---------------------------------------------------------------------------------------------


class Replay:
    """Node roles, terms, votes and partitions at any moment of a traced run."""

    def __init__(self, doc, since=0):
        o = doc["outcome"]
        self.n = o["settings"]["raft"]["nodes"]
        self.end = o["end"]
        self.violation = o["violation"]
        self.marks = o["marks"]
        self.hops = [h for h in doc["hops"] if "Node" in h["from"] and "Node" in h["to"]]
        # Who each node last granted a vote to, and when a crash wiped it (the planted bug).
        self.votes = defaultdict(list)
        for h in self.hops:
            if h["kind"] == "vote" and h["sent"] >= since:
                self.votes[h["from"]["Node"]].append((h["sent"], h["to"]["Node"]))
        for m in self.marks:
            if m["kind"] == "fault" and m["fault"]["fault"] == "crash" and m["t"] >= since:
                self.votes[m["fault"]["node"]].append((m["t"], "forgot"))
        for v in self.votes.values():
            v.sort(key=lambda x: x[0])

    def state(self, t):
        role = ["follower"] * self.n
        term = [0] * self.n
        down = [False] * self.n
        groups = None
        for m in self.marks:
            if m["t"] > t:
                break
            if m["kind"] == "role":
                role[m["node"]] = m["role"]
                term[m["node"]] = m["term"]
                down[m["node"]] = False
            else:
                f = m["fault"]
                if f["fault"] == "crash":
                    down[f["node"]] = True
                elif f["fault"] == "partition":
                    groups = f["groups"]
                elif f["fault"] == "heal":
                    groups = None
        vote = [None] * self.n
        for node, events in self.votes.items():
            for when, who in events:
                if when <= t:
                    vote[node] = who
        return role, term, down, groups, vote

    def log(self, t):
        """Lines for the story panel, oldest first."""
        lines = []
        for m in self.marks:
            if m["t"] > t:
                break
            if m["kind"] == "fault":
                lines.append((m["t"], m["story"], RED if m["fault"]["fault"] != "restart" else MUTED))
            elif m["role"] == "leader":
                lines.append((m["t"], f"n{m['node']} becomes leader of term {m['term']}.", ORANGE))
            elif m["role"] == "candidate":
                lines.append((m["t"], f"n{m['node']} asks for votes in term {m['term']}.", BLUE))
        return lines


def wrap(text, f, width):
    words, out, line = text.split(), [], ""
    for w in words:
        trial = f"{line} {w}".strip()
        if f.getlength(trial) <= width:
            line = trial
        else:
            out.append(line)
            line = w
    if line:
        out.append(line)
    return out


def ring(cx, cy, r, n):
    return [
        (cx + r * math.cos(math.radians(-90 + 360 * i / n)), cy + r * math.sin(math.radians(-90 + 360 * i / n)))
        for i in range(n)
    ]


def draw_cluster(d, s, rep, t, cx, cy, r, scale, labels=True, step=0):
    """The cluster at time t: messages in flight, the partition, the nodes."""
    n = rep.n
    pos = ring(cx, cy, r, n)
    role, term, down, groups, vote = rep.state(t)

    # The partition: a wall through the gaps between neighbours on different sides.
    if groups is not None and len(set(groups)) > 1:
        gaps = [i for i in range(n) if groups[i] != groups[(i + 1) % n]]
        for g in gaps:
            a = math.radians(-90 + 360 * (g + 0.5) / n)
            x0, y0 = cx + 0.3 * r * math.cos(a), cy + 0.3 * r * math.sin(a)
            x1, y1 = cx + 1.35 * r * math.cos(a), cy + 1.35 * r * math.sin(a)
            steps = 14
            for k in range(0, steps, 2):
                a0, b0 = k / steps, (k + 1) / steps
                d.line(
                    (x0 + (x1 - x0) * a0, y0 + (y1 - y0) * a0, x0 + (x1 - x0) * b0, y0 + (y1 - y0) * b0),
                    fill=RED,
                    width=round(3 * scale),
                )

    # Messages that flew and landed since the last frame leave a faint trail, so fast-forwarded
    # stretches still show the traffic.
    trail = tuple(c // 3 + BACKGROUND[0] for c in GREEN)
    for h in rep.hops:
        if h["sent"] > t:
            break
        if h["delivered"] and h["arrives"] is not None and t - step < h["arrives"] <= t and h["sent"] < t - step:
            a, b = pos[h["from"]["Node"]], pos[h["to"]["Node"]]
            d.line((a[0], a[1], b[0], b[1]), fill=trail, width=round(2 * scale))

    # Messages in flight. A lost message dies halfway, or at the receiver if it got there.
    for h in rep.hops:
        if h["sent"] > t:
            break
        a, b = pos[h["from"]["Node"]], pos[h["to"]["Node"]]
        if h["arrives"] is None:
            life = 6000
            if t > h["sent"] + life:
                continue
            f = 0.5 * (t - h["sent"]) / life
            colour = RED
        else:
            if t > h["arrives"] + (2500 if not h["delivered"] else 0):
                continue
            f = min(1.0, (t - h["sent"]) / max(1, h["arrives"] - h["sent"]))
            colour = RED if not h["delivered"] else None
        k = h["kind"]
        if colour is None:
            colour = BLUE if k in ("request-vote", "vote") else DIM if k == "vote-refused" else GREEN
        rad = (6 if k in ("request-vote", "vote", "vote-refused") else 4 if k == "append" else 3) * scale
        x, y = a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f
        d.ellipse((x - rad, y - rad, x + rad, y + rad), fill=colour)

    nr = 46 * scale
    for i, (x, y) in enumerate(pos):
        if down[i]:
            d.ellipse((x - nr, y - nr, x + nr, y + nr), fill=BACKGROUND, outline=DIM, width=round(2 * scale))
            d.line((x - nr * 0.45, y - nr * 0.45, x + nr * 0.45, y + nr * 0.45), fill=DIM, width=round(3 * scale))
            d.line((x - nr * 0.45, y + nr * 0.45, x + nr * 0.45, y - nr * 0.45), fill=DIM, width=round(3 * scale))
        else:
            fill = {"leader": ORANGE, "candidate": BLUE}.get(role[i], PANEL)
            outline = {"leader": ORANGE, "candidate": BLUE}.get(role[i], LINE)
            d.ellipse((x - nr, y - nr, x + nr, y + nr), fill=fill, outline=outline, width=round(2 * scale))
            ink = BACKGROUND if role[i] in ("leader", "candidate") else TEXT
            d.text((x, y - 8 * scale), f"n{i}", font=font("Bold", round(24 * scale)), fill=ink, anchor="mm")
            sub = BACKGROUND if role[i] in ("leader", "candidate") else MUTED
            d.text((x, y + 17 * scale), f"term {term[i]}", font=font("Medium", round(14 * scale)), fill=sub, anchor="mm")
        if not labels:
            continue
        # Under (or over) each node: what it is and who it voted for.
        below = y >= cy - 1
        ly = y + nr + 16 * scale if below else y - nr - 16 * scale
        what = "down" if down[i] else role[i]
        d.text((x, ly), what, font=font("Medium", round(15 * scale)), fill=TEXT if not down[i] else DIM, anchor="mm")
        v = vote[i]
        if v == "forgot":
            d.text((x, ly + 19 * scale * (1 if below else -1)), "forgot its vote", font=font("Medium", round(14 * scale)), fill=RED, anchor="mm")
        elif v is not None:
            d.text((x, ly + 19 * scale * (1 if below else -1)), f"voted n{v}", font=font("Regular", round(14 * scale)), fill=MUTED, anchor="mm")


def legend(d, x, y, scale=1):
    items = [(ORANGE, "leader"), (BLUE, "candidate, votes"), (GREEN, "log entries, heartbeats"), (RED, "lost message, partition")]
    for colour, text in items:
        r = 6 * scale
        d.ellipse((x, y - r, x + 2 * r, y + r), fill=colour)
        d.text((x + 2 * r + 8 * scale, y), text, font=font("Regular", round(14 * scale)), fill=MUTED, anchor="lm")
        x += 2 * r + 8 * scale + font("Regular", round(14 * scale)).getlength(text) + 26 * scale


def timeline_frames(rep):
    """Simulated times for each frame: quick through the quiet stretches, slow at the elections."""
    segments = [(WINDOW, 1_405_000, 5000), (1_405_000, 1_440_000, 500), (1_440_000, 1_578_000, 5000), (1_578_000, rep.violation["at"], 600)]
    times = []
    for a, b, step in segments:
        t = a
        while t < b:
            times.append((t, step))
            t += step
    times.append((rep.violation["at"], 600))
    return times


def cluster_gif(rep, out):
    w, h, s = 960, 600, 2
    frames = []
    times = timeline_frames(rep)
    for i, (t, step) in enumerate(times):
        img = Image.new("RGB", (w * s, h * s), BACKGROUND)
        d = ImageDraw.Draw(img)
        draw_cluster(d, s, rep, t, 300 * s, 310 * s, 190 * s, s, step=step)
        legend(d, 34 * s, 572 * s, s)

        # Right panel: the clock and the story so far.
        px = 610 * s
        d.text((px, 40 * s), f"{t / 1e6:.4f} s", font=font("Bold", 34 * s), fill=TEXT, anchor="lt")
        slow = "slowed down" if step < 1000 else "fast forward"
        d.text((px, 84 * s), f"simulated time, {slow}", font=font("Regular", 14 * s), fill=MUTED, anchor="lt")
        f = font("Regular", 15 * s)
        blocks = []
        for when, text, colour in rep.log(t):
            blocks.append((when, wrap(text, f, 320 * s), colour))
        room, kept = 360 * s, []
        for block in reversed(blocks):
            need = (20 + 21 * len(block[1]) + 10) * s
            if need > room:
                break
            kept.insert(0, block)
            room -= need
        y = 126 * s
        for k, (when, parts, colour) in enumerate(kept):
            newest = k == len(kept) - 1 and t - when < 60_000
            d.text((px, y), f"{when / 1e6:.3f} s", font=font("Medium", 13 * s), fill=colour, anchor="lt")
            y += 20 * s
            for part in parts:
                d.text((px, y), part, font=f, fill=TEXT if newest else MUTED, anchor="lt")
                y += 21 * s
            y += 10 * s
        if t >= rep.violation["at"]:
            v = rep.violation
            box = (px - 12 * s, 500 * s, 940 * s, 560 * s)
            d.rounded_rectangle(box, radius=8 * s, fill=RED)
            d.text((px, 530 * s), f"Two leaders in term {v['term']}: n{v['first']} and n{v['second']}", font=font("Bold", 18 * s), fill=BACKGROUND, anchor="lm")
        frames.append(img.resize((w, h), Image.Resampling.LANCZOS))

    durations = [70] * len(frames)
    durations[-1] = 4500
    # One palette for every frame, built from a sample of them, so colours never shift.
    sample = frames[:: max(1, len(frames) // 12)] + [frames[-1]]
    sheet = Image.new("RGB", (w, h * len(sample)))
    for k, f in enumerate(sample):
        sheet.paste(f, (0, h * k))
    palette = sheet.quantize(colors=96, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
    pal = [f.quantize(palette=palette, dither=Image.Dither.NONE) for f in frames]
    pal[0].save(out / "cluster.gif", save_all=True, append_images=pal[1:], duration=durations, loop=0, optimize=True, disposal=1)
    return frames[-1]


# ---------------------------------------------------------------------------------------------
# Stills
# ---------------------------------------------------------------------------------------------


def banner(rep, out):
    w, h, s = 1280, 360, 2
    img = Image.new("RGB", (w * s, h * s), BACKGROUND)
    d = ImageDraw.Draw(img)
    draw_cluster(d, s, rep, rep.violation["at"], 1040 * s, 186 * s, 118 * s, 0.62 * s, labels=False)
    d.text((48 * s, 98 * s), "everything is fine", font=font("Bold", 62 * s), fill=TEXT)
    d.rectangle((50 * s, 184 * s, 130 * s, 187 * s), fill=ORANGE)
    for i, line in enumerate(["A Raft cluster on a fake clock, broken on purpose,", "with every failure replayable from one number."]):
        d.text((50 * s, 200 * s + 34 * s * i), line, font=font("Regular", 25 * s), fill=MUTED)
    d.text((1040 * s, 340 * s), "two leaders in term 2, seed 54159", font=font("Regular", 14 * s), fill=MUTED, anchor="mm")
    img.resize((w, h), Image.Resampling.LANCZOS).save(out / "banner.png", optimize=True)


def numbers(out):
    """The headline figures. Each comes from a command in the README's Numbers section."""
    cells = [
        ("3.9 s", "for 10,000 seeds", "20 simulated seconds each, 4 cores"),
        ("13,000×", "faster than real time", "1.5 ms per run on one core"),
        ("136 → 6", "faults after shrinking", "seed 54159, in 27 reruns"),
        ("4 of 4", "planted bugs caught", "three nodes, high chaos"),
    ]
    w, h, cw = 1280, 150, 320
    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">',
        f'<rect width="{w}" height="{h}" rx="10" fill="{hexc(BACKGROUND)}"/>',
        '<g font-family="Inter, Segoe UI, Helvetica, Arial, sans-serif" text-anchor="middle">',
    ]
    for i, (big, line1, line2) in enumerate(cells):
        x = cw * i + cw // 2
        if i:
            parts.append(f'<line x1="{cw * i}" y1="30" x2="{cw * i}" y2="{h - 30}" stroke="#34363d"/>')
        parts.append(f'<text x="{x}" y="66" font-size="40" font-weight="700" fill="{hexc(ORANGE)}">{big}</text>')
        parts.append(f'<text x="{x}" y="98" font-size="17" fill="{hexc(TEXT)}">{line1}</text>')
        parts.append(f'<text x="{x}" y="122" font-size="15" fill="{hexc(MUTED)}">{line2}</text>')
    parts.append("</g></svg>\n")
    (out / "numbers.svg").write_text("\n".join(parts))


def seed_map(csv, out):
    """10,000 seeds per bug, one square each, coloured by what went wrong."""
    rows = [line.split(",") for line in csv.read_text().strip().split("\n")[1:]]
    failed = defaultdict(dict)
    for case, seed, kind in rows:
        failed[case][int(seed)] = kind
    cases = ["no bug", "skip-log-check", "stale-read", "commit-old-term --no-noop", "forget-vote"]
    colours = {"logs diverged": RED, "not linearizable": ORANGE, "two leaders": BLUE}
    s, cell, side, gap, top = 2, 2, 200, 48, 92
    w = 5 * side + 4 * gap + 2 * 40
    h = top + side + 70
    img = Image.new("RGB", (w * s, h * s), BACKGROUND)
    d = ImageDraw.Draw(img)
    for i, case in enumerate(cases):
        x0, y0 = (40 + i * (side + gap)) * s, top * s
        # Drawn on its own tile so the rings round rare failures stay inside the square.
        tile = Image.new("RGB", (side * s, side * s), PANEL)
        td = ImageDraw.Draw(tile)
        fails = failed.get(case, {})
        rare = len(fails) < 100
        for seed, kind in fails.items():
            cx, cy = (seed % 100) * cell * s, (seed // 100) * cell * s
            td.rectangle((cx, cy, cx + cell * s - 1, cy + cell * s - 1), fill=colours[kind])
            if rare:
                r = 7 * s
                mx, my = cx + cell * s / 2, cy + cell * s / 2
                td.ellipse((mx - r, my - r, mx + r, my + r), outline=colours[kind], width=s)
        img.paste(tile, (x0, y0))
        label = case.replace(" --no-noop", "")
        d.text((x0 + side * s / 2, 36 * s), label, font=font("Medium", 17 * s), fill=TEXT, anchor="mm")
        sub = "without the no-op" if "no-noop" in case else "planted bug" if case != "no bug" else "correct Raft"
        d.text((x0 + side * s / 2, 60 * s), sub, font=font("Regular", 13 * s), fill=MUTED, anchor="mm")
        n = len(fails)
        d.text((x0 + side * s / 2, (top + side + 24) * s), f"{n:,} of 10,000 fail", font=font("Bold", 16 * s), fill=TEXT if n else GREEN, anchor="mm")
        kinds = sorted({k for k in fails.values()})
        if kinds:
            d.text((x0 + side * s / 2, (top + side + 46) * s), kinds[0], font=font("Regular", 13 * s), fill=colours[kinds[0]], anchor="mm")
    img.resize((w, h), Image.Resampling.LANCZOS).save(out / "seed-map.png", optimize=True)


def shrink_strip(doc, out):
    """The seed's 136 faults over 20 seconds, then a close-up of the first 1.7 s with the 6 the
    shrinker kept."""
    before, after = doc["plan_before"], doc["outcome"]["plan"]
    key = lambda p: json.dumps(p, sort_keys=True)
    kept = {key(p) for p in after}
    at = doc["outcome"]["violation"]["at"]
    duration = doc["outcome"]["settings"]["duration"]
    zoom = 1_700_000
    s, w, h = 2, 1280, 470
    left, right = 150, 40
    img = Image.new("RGB", (w * s, h * s), BACKGROUND)
    d = ImageDraw.Draw(img)
    late = (66, 68, 75)

    def axis(span):
        return lambda t: (left + (w - left - right) * t / span) * s

    def row(y, name, sub, plan, x, span, marks=False):
        d.text((24 * s, y * s), name, font=font("Medium", 18 * s), fill=TEXT, anchor="lm")
        d.text((24 * s, (y + 22) * s), sub, font=font("Regular", 14 * s), fill=MUTED, anchor="lm")
        d.line((x(0), y * s, x(span), y * s), fill=LINE, width=s)
        last_end, drop = -1e9, 0
        for p in plan:
            if p["at"] > span:
                continue
            colour = ORANGE if key(p) in kept else MUTED if p["at"] <= at else late
            d.line((x(p["at"]), (y - 20) * s, x(p["at"]), (y + 20) * s), fill=colour, width=2 * s)
            if marks and key(p) in kept:
                what = {"crash": f"n{p.get('node')} crashes", "restart": f"n{p.get('node')} back"}.get(p["fault"], p["fault"])
                f = font("Regular", 13 * s)
                half = f.getlength(what) / 2
                drop = 0 if x(p["at"]) - half > last_end + 6 * s or drop else 20
                if drop:
                    d.line((x(p["at"]), (y + 20) * s, x(p["at"]), (y + 46) * s), fill=ORANGE, width=s)
                d.text((x(p["at"]), (y + 30 + drop) * s), what, font=f, fill=TEXT, anchor="mt")
                last_end = x(p["at"]) + half

    full = axis(duration)
    d.text((24 * s, 24 * s), "The whole run, 20 seconds", font=font("Medium", 15 * s), fill=MUTED, anchor="lt")
    row(84, "planned", f"{len(before)} faults", before, full, duration)
    d.line((full(at), 50 * s, full(at), 118 * s), fill=RED, width=2 * s)
    d.rectangle((full(0), 52 * s, full(zoom), 116 * s), outline=TEXT, width=s)
    for sec in range(0, duration // 1_000_000 + 1, 5):
        d.text((full(sec * 1_000_000), 126 * s), f"{sec} s", font=font("Regular", 13 * s), fill=MUTED, anchor="mt")

    close = axis(zoom)
    d.text((24 * s, 172 * s), "The first 1.7 seconds", font=font("Medium", 15 * s), fill=MUTED, anchor="lt")
    row(236, "planned", f"{sum(p['at'] <= at for p in before)} before the failure", before, close, zoom)
    row(340, "kept", f"{len(after)} faults", after, close, zoom, marks=True)
    d.line((close(at), 200 * s, close(at), 420 * s), fill=RED, width=2 * s)
    d.text((close(at) - 8 * s, 202 * s), "two leaders, 1.641 s", font=font("Medium", 14 * s), fill=RED, anchor="rt")
    for tenth in range(0, 18, 2):
        d.text((close(tenth * 100_000), 430 * s), f"{tenth / 10:.1f} s", font=font("Regular", 13 * s), fill=MUTED, anchor="mt")
    x = (w - right) * s
    for colour, text in [(late, "after the failure"), (MUTED, "dropped"), (ORANGE, "kept")]:
        d.text((x, 24 * s), text, font=font("Regular", 13 * s), fill=MUTED, anchor="rt")
        x -= font("Regular", 13 * s).getlength(text) + 8 * s
        d.rectangle((x - 4 * s, 24 * s, x, 40 * s), fill=colour)
        x -= 22 * s
    img.resize((w, h), Image.Resampling.LANCZOS).save(out / "shrink.png", optimize=True)


def pipeline(out):
    boxes = [
        ("Seed", ["one 64-bit number", "picks every delay,", "fault and timeout"]),
        ("Fault plan", ["crashes, partitions,", "packet loss, each", "with its undo"]),
        ("Simulator", ["five Raft nodes and", "three clients on one", "thread, fake clock"]),
        ("Checks", ["two leaders, diverged", "logs, and a history", "no order explains"]),
        ("Shrinker", ["drops faults while", "the same failure", "still happens"]),
        ("Timeline", ["the few events that", "matter, drawn", "as an SVG"]),
    ]
    w, h, bw, gap = 1280, 250, 180, 36
    x0 = (w - (6 * bw + 5 * gap)) // 2
    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">',
        '<defs><marker id="head" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto">'
        f'<path d="M0,0 L10,5 L0,10 z" fill="{hexc(MUTED)}"/></marker></defs>',
        f'<rect width="{w}" height="{h}" rx="10" fill="#202126"/>',
        f'<g font-family="Inter, Segoe UI, Helvetica, Arial, sans-serif" fill="{hexc(TEXT)}" text-anchor="middle">',
        f'<text x="{w // 2}" y="36" font-size="15" fill="{hexc(MUTED)}">a 20-second run takes about 1.5 ms, so four cores get through about 2,500 seeds a second</text>',
    ]
    for i, (title, lines) in enumerate(boxes):
        bx = x0 + i * (bw + gap)
        stroke = hexc(ORANGE) if title in ("Simulator", "Shrinker") else "#3a3c43"
        parts.append(f'<rect x="{bx}" y="66" width="{bw}" height="150" rx="8" fill="#2a2b31" stroke="{stroke}"/>')
        parts.append(f'<text x="{bx + bw // 2}" y="100" font-size="17" font-weight="600">{title}</text>')
        for k, line in enumerate(lines):
            parts.append(f'<text x="{bx + bw // 2}" y="{134 + 20 * k}" font-size="13" fill="{hexc(MUTED)}">{line}</text>')
        if i:
            parts.append(f'<line x1="{bx - gap + 4}" y1="141" x2="{bx - 4}" y2="141" stroke="{hexc(MUTED)}" stroke-width="1.5" marker-end="url(#head)"/>')
    parts.append("</g></svg>\n")
    (out / "pipeline.svg").write_text("\n".join(parts))


def main():
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    run_json, seeds_csv, out = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3])
    out.mkdir(parents=True, exist_ok=True)
    doc = json.loads(run_json.read_text())
    rep = Replay(doc, since=WINDOW)
    banner(rep, out)
    numbers(out)
    pipeline(out)
    seed_map(seeds_csv, out)
    shrink_strip(doc, out)
    cluster_gif(rep, out)


if __name__ == "__main__":
    main()
