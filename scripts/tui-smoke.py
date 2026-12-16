#!/usr/bin/env python3
"""Drive the terminal interface in a real PTY. Requires pexpect and pyte."""
import argparse
import json
import os
from pathlib import Path
import tempfile
import time

import pexpect
import pyte


def entry(binary, live, two=False):
    screen = pyte.Screen(100, 26)
    stream = pyte.Stream(screen)
    args = [] if live else ['--demo']
    with pexpect.spawn(binary, args=args, env={**os.environ, 'TERM': 'xterm-256color'},
                       dimensions=(26, 100), encoding='utf-8') as child:
        def read_until(*words, timeout=6):
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                try:
                    stream.feed(child.read_nonblocking(timeout=.3, size=8192))
                except pexpect.TIMEOUT:
                    pass
                output = '\n'.join(
                    ''.join(screen.buffer[y][x].data for x in range(screen.columns))
                    for y in range(screen.lines)
                )
                if all(word in output for word in words):
                    return output
            raise AssertionError(f'missing {words!r}\n{output.rstrip()}')

        def send(text):
            child.send(text)

        def edit_via(text):
            send('\t\t\t\x15')
            send(f'\x1b[200~{text}\x1b[201~')
            read_until(text)

        if live:
            read_until('12306 实时', '必经站', 'VNP', 'AOH')
            if two:
                # Two changes found from the GTFS with the waypoint field empty.
                send('\x15IOQ\t\x15NQZ\t\x1b[17~\r')
                output=read_until('优化方案', 'GTFS', '总价', '已核实', timeout=32)
                assert '2/3' in output, output
            else:
                edit_via('济南西，南京南')
                send('\r')
                output = read_until('优化方案', '济南西 → 南京南', '总价', '已核实', timeout=32)
            print(output.rstrip())
            assert '当前范围内无符合条件' not in output, '12306 responded but no itinerary'
            send('\r')
            extra='换车 2 次' if two else '济南西 → 南京南'
            print(read_until('分段明细', extra, '线路示意', 'Esc 返回方案').rstrip())
        else:
            read_until('离线演示', 'HNY,CSS')
            send('\r')
            output = read_until('优化方案', '衡阳东 → 长沙南', 'G905')
            assert 'G901' not in output, output
            send('3\r')
            read_until('分段明细', '线路示意', 'G905')
            send('\x1b')
            read_until('优化方案', '最低价')
            send('\x1b')
            read_until('行程查询', 'HNY,CSS')
            edit_via('CSS,HNY')
            send('\r')
            read_until('长沙南 → 衡阳东', '当前范围内无符合条件')
            # Return and verify a duplicate (including a station entered in Chinese).
            send('\x1b')
            read_until('行程查询')
            send('\x15\x1b[200~广州南，CSS\x1b[201~\r')
            read_until('重名')
        send('\x11')  # Ctrl+Q
        child.expect(pexpect.EOF, timeout=5)
        assert '\x1b[?1049l' in child.before, 'alternate screen was not restored'
    assert child.exitstatus == 0, child.exitstatus
    print('RailOpt terminal smoke passed')


def catalog(binary):
    def run(cache, offline):
        screen = pyte.Screen(100, 26)
        stream = pyte.Stream(screen)
        env = {**os.environ, 'TERM': 'xterm-256color', 'RAILOPT_STATION_CACHE': str(cache)}
        if offline:
            env.update({key: 'http://127.0.0.1:1' for key in (
                'HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY', 'http_proxy', 'https_proxy', 'all_proxy',
            )})
            env.update(NO_PROXY='', no_proxy='')
        with pexpect.spawn(binary, env=env, dimensions=(26, 100), encoding='utf-8') as child:
            def wait(*needles, timeout=14):
                deadline = time.monotonic() + timeout
                while time.monotonic() < deadline:
                    try:
                        stream.feed(child.read_nonblocking(timeout=.25, size=8192))
                    except pexpect.TIMEOUT:
                        pass
                    output = '\n'.join(
                        ''.join(screen.buffer[y][x].data for x in range(screen.columns))
                        for y in range(screen.lines)
                    )
                    if all(needle in output for needle in needles):
                        return
                raise AssertionError(f'missing {needles!r}\n{output.rstrip()}')

            wait('12306 实时', 'VNP')
            child.send('\x1bOR')  # F3
            wait('车站目录', '本地目录' if offline else '已保存到本地')
            rows = json.loads(cache.read_text(encoding='utf-8'))
            assert len(rows) >= 3000
            by_name = {row['name']: row['code'] for row in rows}
            assert by_name['香港西九龙'] == 'XJA'
            assert '万象' not in by_name
            child.send('\x1b')
            wait('行程查询')
            # Full pinyin in origin, partial Chinese name in destination, and
            # both an initialism and a Chinese name in the waypoint field.
            child.send('\x15eerduo')
            wait('车站联想', '鄂尔多斯')
            child.send('\x1b[B\t')
            wait(f"鄂尔多斯 [{by_name['鄂尔多斯']}]")
            child.send('\t\x15\x1b[200~黄龙九\x1b[201~')
            wait('车站联想', '黄龙九寨')
            child.send('\t')
            wait(f"黄龙九寨 [{by_name['黄龙九寨']}]")
            child.send('\t\t\x15\x1b[200~jnx,南京南\x1b[201~\x1b[H')
            wait('车站联想', '济南西')
            # Complete the first token while the next token remains intact.
            child.send('\t')
            wait('济南西 [JGK],南京南')
            if offline:
                child.send('\x1bOR\x1bOS')  # F3 then F4, with no upstream connectivity
                wait('目录同步失败')
            child.send('\x11')
            child.expect(pexpect.EOF, timeout=5)
        assert child.exitstatus == 0, child.exitstatus
        return len(rows)

    with tempfile.TemporaryDirectory(prefix='railopt-stations-') as directory:
        cache = Path(directory) / 'stations.json'
        count = run(cache, offline=False)
        original = cache.read_bytes()
        assert run(cache, offline=True) == count
        assert cache.read_bytes() == original
    print(f'Official catalog: {count} domestic stations. Cache, autocomplete and offline refresh protection passed.')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('binary')
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument('--live', action='store_true')
    modes.add_argument('--catalog', action='store_true')
    modes.add_argument('--two-transfers', action='store_true')
    args = parser.parse_args()
    binary = os.path.abspath(args.binary)
    if args.catalog:
        catalog(binary)
    else:
        entry(binary, args.live or args.two_transfers, args.two_transfers)
