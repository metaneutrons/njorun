#!/usr/bin/env python3
"""Measure real ESP images and the remaining budget for two recovery slots on 16 MiB."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--recovery-elf', type=Path, default=ROOT / 'target/build/p4-build/cargo-recovery/riscv32imafc-esp-espidf/release/njorun-recovery-probe')
parser.add_argument('--main-elf', type=Path, default=ROOT / 'target/build/p4-build/cargo/riscv32imafc-esp-espidf/release/njorun-p4-smoke')
parser.add_argument('--output', type=Path)
parser.add_argument('--max-recovery-bytes', type=int, default=2*1024*1024)
args = parser.parse_args()
with tempfile.TemporaryDirectory() as directory:
    work = Path(directory)
    table = work / 'measurement.csv'
    table.write_text('app, app, ota_0, 0x20000, 0xfe0000,\n')
    def image(elf, name):
        output = work / name
        subprocess.run(['espflash', 'save-image', '--chip', 'esp32p4', '--flash-size', '16mb',
                        '--partition-table', str(table), str(elf), str(output)], check=True,
                       stdout=subprocess.DEVNULL)
        data = output.read_bytes()
        return {'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest(),
                'elf_sha256': hashlib.sha256(elf.read_bytes()).hexdigest()}
    recovery, main = image(args.recovery_elf, 'recovery.bin'), image(args.main_elf, 'main.bin')
minimum = (recovery['bytes'] + 65535) & ~65535
sizes = sorted({minimum, 7*1024*1024//4, 2*1024*1024})
rows = []
for size in sizes:
    if size < minimum:
        continue
    budget = 16*1024*1024 - 0x20000 - 2*size
    rows.append({'recovery_slot_bytes': size, 'recovery_headroom_bytes': size-recovery['bytes'],
                 'main_and_assets_budget_bytes': budget, 'main_fits': main['bytes'] <= budget,
                 'main_deficit_bytes': max(0, main['bytes']-budget)})
report = {'flash_bytes': 16*1024*1024, 'boot_and_metadata_bytes': 0x20000,
          'recovery': recovery, 'main': main, 'options': rows,
          'physical_qualification': False}
text = json.dumps(report, indent=2)+'\n'
if args.output:
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(text)
print(text, end='')

if recovery['bytes'] > args.max_recovery_bytes:
    raise SystemExit('Recovery exceeds the configured image budget')
