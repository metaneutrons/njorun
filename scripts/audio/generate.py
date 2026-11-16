#!/usr/bin/env python3
"""Generate original, bounded 16 kHz mono s16le notification tones."""
import math
from pathlib import Path
import struct

RATE = 16000
TONES = {
    "chime": [(784, .18), (1047, .28)],
    "success": [(523, .12), (659, .12), (784, .25)],
    "warning": [(660, .18), (0, .08), (660, .18)],
    "error": [(440, .24), (330, .32)],
    "alarm": [(880, .18), (0, .07), (1175, .18), (0, .07), (880, .18)],
}

def generate():
    root = Path(__file__).resolve().parents[2] / "assets/audio"
    root.mkdir(parents=True, exist_ok=True)
    for name, notes in TONES.items():
        samples = []
        for frequency, duration in notes:
            count = round(duration * RATE)
            for index in range(count):
                fade = min(1, index / (RATE * .012), (count - 1 - index) / (RATE * .035))
                fundamental = math.sin(2 * math.pi * frequency * index / RATE)
                samples.append(round(12000 * fade * fundamental))
        (root / f"{name}.pcm").write_bytes(struct.pack(f"<{len(samples)}h", *samples))

if __name__ == "__main__":
    generate()
