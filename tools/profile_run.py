"""Capture native GBA frame times and work counters using verified Lab inputs."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

MAX_CAPTURE = 32 * 1024 * 1024


def build(instrument, arm_detail=False):
    variant = 'arm-detail' if arm_detail else 'counters'
    target = Path('target/profile-build') / (variant if instrument else 'time')
    cmd = ['cargo', 'build', '--locked', '--release', '--example', 'profile', '--target-dir', target]
    if instrument:
        cmd.extend(['--features', 'profile-arm' if arm_detail else 'profile'])
    subprocess.run(cmd, check=True)
    return target / 'release/examples/profile'


def merge(cases, rows, lengths, instrument):
    for case, row, length in zip(cases, rows, lengths, strict=True):
        if not isinstance(row, dict) or type(row['first']) is not int or not isinstance(row['digest'], str):
            raise ValueError('expected a profile row with an integer first frame and a digest')
        keys = ('name', 'first', 'content_id', 'recording_checksum')
        if any(row[k] != case[k] for k in keys) or case.setdefault('digest', row['digest']) != row['digest']:
            raise ValueError(f"{case['name']}: pass identity, order, window or output digest changed")
        if instrument:
            counters = row['counters']
            if not isinstance(counters, dict) or not counters or any(
                    not isinstance(series, list) or len(series) != length
                    for series in counters.values()):
                raise ValueError(f"{case['name']}: incomplete counter interval")
            case['counters'] = counters
        else:
            times = row['ns']
            if not isinstance(times, list) or len(times) != length:
                raise ValueError(f"{case['name']}: incomplete timing interval")
            case['trials'].append(times)


def capture(args, workload):
    selection = json.loads(workload)
    if not isinstance(selection, dict) or not isinstance(selection['cases'], list):
        raise ValueError('expected a workload object with a case list')
    routes = selection['cases']
    if any(not isinstance(row, dict) or type(row['frames']) is not int for row in routes):
        raise ValueError('expected workload cases with integer frame counts')
    cases = [dict(name=f"{r['suite']}/{r['id']}", first=args.first, content_id=r['content_id'],
                  recording_checksum=r['recording_checksum'], trials=[])
             for r in routes]
    lengths = [args.frames or r['frames'] - args.first + 1 for r in routes]
    if not cases or any(n <= 0 or args.first + n - 1 > r['frames']
                        for n, r in zip(lengths, routes, strict=True)):
        raise ValueError('select a nonempty window inside every selected recording')
    revision = subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip()
    if subprocess.check_output(['git', 'status', '--porcelain']):
        revision += '-dirty'
    toolchain = subprocess.check_output(['rustc', '-V'], text=True).strip()
    window = [str(args.first)] + ([str(args.frames)] if args.frames else [])
    # Compile both before starting measurements, in distinct release directories.
    timing, counters = build(False), build(True, args.arm_detail)
    for i in range(args.trials):
        print(f'Timing trial {i + 1}/{args.trials}', file=sys.stderr)
        rows = subprocess.check_output([timing, *window], input=workload).splitlines()
        merge(cases, map(json.loads, rows), lengths, False)
    print('Counting guest work (separate build)', file=sys.stderr)
    rows = subprocess.check_output([counters, *window], input=workload).splitlines()
    merge(cases, map(json.loads, rows), lengths, True)
    report = dict(schema='retroflux.profile.v1', project=selection['project'], revision=revision,
                  toolchain=toolchain, cases=cases, drilldowns=[
                      dict(counter='cpu.arm.dispatch', groups=['cpu.arm.family']),
                      dict(counter='dist.cpu.arm.family.Data', recipe='arm-detail',
                           groups=['cpu.arm.alu', 'cpu.arm.operand', 'cpu.arm.flags']),
                      dict(counter='cpu.thumb.dispatch', groups=['cpu.thumb.issue', 'cpu.thumb.family']),
                  ])
    data = json.dumps(report, separators=(',', ':'), allow_nan=False).encode()
    if len(data) > MAX_CAPTURE:
        raise ValueError('capture exceeds 32 MiB; select fewer frames, cases or trials')
    return data


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--case', help='select one acceptance case (default: up to the full suite)')
    parser.add_argument('--fast', action='store_true', help='select the fast subset')
    parser.add_argument('--arm-detail', action='store_true', help='include ARM ALU, operand and flag distributions')
    parser.add_argument('--first', type=int, default=1, help='one-based first frame')
    parser.add_argument('--frames', type=int, help='frames to measure (default: through end)')
    parser.add_argument('--trials', type=int, default=3, help='release timing trials (default: 3)')
    parser.add_argument('--output', type=Path, required=True, help='new capture JSON file')
    args = parser.parse_args()
    if args.first < 1 or (args.frames is not None and args.frames < 1) or not 1 <= args.trials <= 16:
        parser.error('expected a positive window and 1–16 trials')
    if args.output.exists():
        parser.error('output already exists')
    os.umask(0o077)
    cmd = ['sh', 'tools/lab.sh', 'suite', 'workload', '--suite', 'gba', '--json']
    if args.case:
        cmd.extend(['--case', args.case])
    if args.fast:
        cmd.append('--fast')
    # Verified paths go directly from Lab to the native runners; never persist the workload.
    data = capture(args, subprocess.check_output(cmd))
    args.output.parent.mkdir(parents=True, exist_ok=True)
    # Publish only a complete file, and never replace an existing capture.
    with tempfile.NamedTemporaryFile(dir=args.output.parent) as out:
        out.write(data)
        out.flush()
        os.fsync(out.fileno())
        os.link(out.name, args.output)


if __name__ == '__main__':
    try:
        main()
    except (ValueError, OSError, KeyError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
