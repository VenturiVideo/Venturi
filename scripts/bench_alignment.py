"""Compares word bounds on the recordings of a directory holding, per recording,
NAME.wav (mono 16 kHz), NAME.parakeet.json (the transcript cache) and
NAME.align.json (the output of the `align_words` example).

    uv run --python '>=3.12' --with numpy --with onnxruntime scripts/bench_alignment.py DIR
        prints the figures and writes DIR/bounds.json
    ... DIR splice VARIANT
        writes DIR/splice-VARIANT.wav: the audio on each side of every word
        boundary, apart, for an engine to transcribe again
    ... DIR judge VARIANT
        scores DIR/splice-VARIANT.txt, what `transcribe_parakeet` printed
"""

import json
import re
import sys
import wave
from pathlib import Path

import numpy as np

RATE = 16_000
WINDOW = 512
SECS = WINDOW / RATE
MARGIN = 0.1
PAUSE = 0.3
REACH = 0.8
CLIP = 2.0
SLOT = 4.0
LOW_SCORE = 0.3
HELD_START = 0.25
HELD_END = 0.45
VAD_MODEL = Path(__file__).parent.parent / "crates/vv-vad/model/silero_vad_16k.onnx"


def read_wav(path):
    with wave.open(str(path), "rb") as wav:
        if (wav.getnchannels(), wav.getsampwidth(), wav.getframerate()) != (1, 2, RATE):
            sys.exit(f"{path}: not 16-bit mono {RATE} Hz")
        return np.frombuffer(wav.readframes(wav.getnframes()), np.int16) / 32768


def write_wav(path, samples):
    with wave.open(str(path), "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(RATE)
        out.writeframes((samples * 32767).astype(np.int16).tobytes())


def speech(samples):
    """Per window: it sounds, and the VAD hears speech around it."""
    import onnxruntime

    session = onnxruntime.InferenceSession(str(VAD_MODEL))
    names = [i.name for i in session.get_inputs()]
    state = np.zeros((2, 1, 128), np.float32)
    context = np.zeros(64, np.float32)
    probs, levels = [], []
    for at in range(0, len(samples) - WINDOW, WINDOW):
        chunk = samples[at : at + WINDOW].astype(np.float32)
        out = session.run(
            None, {names[0]: np.concatenate([context, chunk])[None], names[1]: state}
        )
        probs.append(float(out[0].ravel()[0]))
        state, context = out[1], chunk[-64:]
        levels.append(10 * np.log10((chunk**2).mean() + 1e-12))
    probs, levels = np.array(probs), np.array(levels)
    smooth = np.array(
        [np.median(levels[max(0, i - 1) : i + 2]) for i in range(len(levels))]
    )
    near = np.array([probs[max(0, i - 3) : i + 4].max() for i in range(len(probs))])
    return (smooth > np.percentile(levels, 10) + 8) & (near > 0.35)


def runs(sound):
    edges = np.flatnonzero(np.diff(np.concatenate([[0], sound.astype(int), [0]])))
    return [(a * SECS, b * SECS) for a, b in zip(edges[::2], edges[1::2])]


def snapped(bounds, stretches):
    """Words in the quiet move to the nearest sound; quiet at their ends goes."""
    out = []
    for start, end in bounds:
        inside = [(a, b) for a, b in stretches if a < end and start < b]
        if inside:
            out.append([max(start, inside[0][0]), min(end, inside[-1][1])])
            continue
        before = [b for _, b in stretches if b <= start and start - b < REACH]
        after = [a for a, _ in stretches if a >= end and a - end < REACH]
        length = end - start
        if after and (not before or after[0] - end <= start - before[-1]):
            out.append([after[0], after[0] + length])
        elif before:
            out.append([before[-1] - length, before[-1]])
        else:
            out.append([start, end])
    return out


def combined(placed, engine, stretches):
    """Starts from the alignment. CTC marks a letter when it recognizes it,
    short of a held vowel or of a final stop's release, so a word ends with
    its sound before a pause, else where the engine ended it, between its
    last letter and the next word."""
    out = [list(p[:2]) for p in placed]
    for i, (start, end) in enumerate(p[:2] for p in placed):
        run = next(((a, b) for a, b in stretches if a <= end and start <= b), None)
        if not run:
            continue
        first = i == 0 or placed[i - 1][1] < run[0]
        if first and run[0] < start < run[0] + HELD_START:
            out[i][0] = run[0]
        following = placed[i + 1][0] if i + 1 < len(placed) else np.inf
        sound_end = max(b for a, b in stretches if a <= end)
        if end < sound_end < min(following, end + HELD_END):
            out[i][1] = sound_end
        else:
            out[i][1] = max(end, min(engine[i][1], following))
    return out


def load(folder):
    recordings = []
    for path in sorted(folder.glob("*.align.json")):
        name = path.name.removesuffix(".align.json")
        samples = read_wav(folder / f"{name}.wav")
        words = json.loads((folder / f"{name}.parakeet.json").read_text())["words"]
        placed = json.loads(path.read_text())
        sound = speech(samples)
        stretches = runs(sound)
        engine = [(w["start"], w["end"]) for w in words]
        recordings.append(
            {
                "name": name,
                "samples": samples,
                "texts": [w["text"] for w in words],
                "placed": placed,
                "sound": sound,
                "bounds": {
                    "parakeet": engine,
                    "vad": snapped(engine, stretches),
                    "align": [p[:2] for p in placed],
                    "combined": combined(placed, engine, stretches),
                },
            }
        )
    return recordings


def core(start, end):
    if start + MARGIN < end - MARGIN:
        return start + MARGIN, end - MARGIN
    third = (end - start) / 3
    return start + third, end - third


def figures(recordings):
    total = sum(len(r["texts"]) for r in recordings)
    low = sum(p[2] < LOW_SCORE for r in recordings for p in r["placed"])
    wild = sum(p[3] for r in recordings for p in r["placed"])
    print(f"{total} words, {low} scored under {LOW_SCORE}, {wild} with digits\n")
    print(f"{'':10} {'core quiet':>10} {'all quiet':>10} {'overlaps':>9}")
    for variant in recordings[0]["bounds"]:
        core_quiet = all_quiet = overlaps = 0
        for r in recordings:
            bounds, sound = r["bounds"][variant], r["sound"]

            def heard(a, b):
                first = int(a / SECS)
                return sound[first : max(first + 1, int(np.ceil(b / SECS)))].any()

            core_quiet += sum(not heard(*core(*b)) for b in bounds)
            all_quiet += sum(not heard(*b) for b in bounds)
            overlaps += sum(b[0] < a[1] - 0.03 for a, b in zip(bounds, bounds[1:]))
        print(f"{variant:10} {core_quiet:10} {all_quiet:10} {overlaps:9}")


def boundaries(recordings, variant):
    """The points between two words, with the words on each side."""
    for r in recordings:
        bounds, texts = r["bounds"][variant], r["texts"]
        engine = r["bounds"]["combined"]
        for i in range(len(texts) - 1):
            cut = (bounds[i][1] + bounds[i + 1][0]) / 2
            paused = engine[i + 1][0] - engine[i][1] >= PAUSE
            yield r, cut, texts[i], texts[i + 1], paused


def splice(recordings, variant, path):
    rng = np.random.default_rng(0)
    slots = []
    for r, cut, *_ in boundaries(recordings, variant):
        samples, at = r["samples"], int(cut * RATE)
        length = int(CLIP * RATE)
        for clip in (samples[max(0, at - length) : at], samples[at : at + length]):
            slot = rng.normal(0, 10 ** (-52 / 20), int(SLOT * RATE))
            lead = RATE
            slot[lead : lead + len(clip)] = clip
            slots.append(slot)
    write_wav(path, np.concatenate(slots))


def plain(text):
    return re.sub(r"[^\w']", "", text.lower())


def judge(recordings, variant, path):
    heard = {}
    for line in path.read_text().splitlines():
        match = re.match(r"\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)\s+(.*)", line)
        if match and plain(match[4]):
            heard.setdefault(int(float(match[1]) // SLOT), []).append(plain(match[4]))
    score = {}
    for i, (_, _, left, right, paused) in enumerate(boundaries(recordings, variant)):
        before, after = heard.get(2 * i, []), heard.get(2 * i + 1, [])
        for ok in (before[-1:] == [plain(left)], after[:1] == [plain(right)]):
            good, count = score.get(paused, (0, 0))
            score[paused] = (good + ok, count + 1)
    for paused, (good, count) in sorted(score.items()):
        where = "at a pause" if paused else "in speech "
        print(f"{variant:10} {where} {good}/{count} = {good / count:.1%}")


def main():
    folder = Path(sys.argv[1])
    recordings = load(folder)
    match sys.argv[2:]:
        case ["splice", variant]:
            splice(recordings, variant, folder / f"splice-{variant}.wav")
        case ["judge", variant]:
            judge(recordings, variant, folder / f"splice-{variant}.txt")
        case _:
            figures(recordings)
            bounds = {r["name"]: r["bounds"] for r in recordings}
            (folder / "bounds.json").write_text(json.dumps(bounds))


main()
