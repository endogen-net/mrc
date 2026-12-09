"""Real controlling-terminal tests; stdin/stdout remain separate pipes."""
import fcntl
import json
import os
import pty
import re
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time

binary = sys.argv[1]


def run(history, data, key=None, terminate=False, resize=False, group=None, extra=()):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 12, 80, 0, 0))
    before = termios.tcgetattr(slave)

    def setup():
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

    args = [binary, '--history', history, *extra]
    if group is not None:
        args += ['--group', group]
    process = subprocess.Popen(args, stdin=subprocess.PIPE,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                               preexec_fn=setup, pass_fds=(slave,))
    process.stdin.write(data)
    process.stdin.close()
    screen = b''
    deadline = time.monotonic() + 5
    try:
        while b'searchable' not in screen and b'press / to search' not in screen:
            assert time.monotonic() < deadline, ('UI timeout', screen, process.poll())
            if select.select([master], [], [], .1)[0]:
                screen += os.read(master, 65536)
        assert b'\x1b[?1049h' in screen, screen
        if resize:
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 20, 70, 0, 0))
            os.kill(process.pid, signal.SIGWINCH)
            time.sleep(.1)
        if terminate:
            process.terminate()
        else:
            for keys, check in key if isinstance(key, list) else [(key, None)]:
                os.write(master, keys)
                if check is not None:
                    frame = b''
                    end = time.monotonic() + 3
                    while time.monotonic() < end:
                        if select.select([master], [], [], .1)[0]:
                            frame += os.read(master, 65536)
                        elif frame:
                            break
                    screen += frame
                    check(re.sub(rb'\x1b\[[0-9;?]*[A-Za-z]', b'', frame.split(b'\x1b[2J')[-1]))
        process.wait(timeout=5)
        while select.select([master], [], [], .05)[0]:
            screen += os.read(master, 65536)
        output, error = process.stdout.read(), process.stderr.read()
        assert termios.tcgetattr(slave) == before, 'terminal mode not restored'
        assert b'\x1b[?1049l' in screen, 'alternate screen not restored'
        assert not error, error
        return process.returncode, output, screen
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
        os.close(master)
        os.close(slave)


with tempfile.TemporaryDirectory() as directory:
    history = os.path.join(directory, 'history.json')
    data = b'private-alpha\tAlpha\nprivate-beta\tBeta\n'
    code, output, screen = run(history, data, b'/beta\r')
    assert (code, output) == (0, b'private-beta\n'), (code, output)
    assert b'private-' not in screen, 'identifier leaked into display'
    state = json.load(open(history))
    assert state['items'][0]['id'] == 'private-beta'
    assert state['items'][0]['key'] == 'b'
    code, output, screen = run(history, b'private-alpha\tAlpha\nprivate-beta\tRenamed label\n', b'b', resize=True)
    assert (code, output) == (0, b'private-beta\n')
    assert b'Renamed label' in screen and b'Alpha' not in screen
    assert json.load(open(history))['items'][0]['name'] == 'Renamed label'
    previous = open(history, 'rb').read()
    for key in (b'\x1b', b'\x03'):
        code, output, _ = run(history, data, key)
        assert (code, output) == (1, b'')
        assert open(history, 'rb').read() == previous, 'cancel changed history'
    code, output, _ = run(history, data, terminate=True)
    assert (code, output) == (1, b'')
    assert open(history, 'rb').read() == previous
    # Search replaces the shortcut view, lists immediately without keys,
    # filters, and Escape restores the original shortcut view.
    def search_open(frame):
        assert b'Search' in frame and b'/ ' in frame and b'-----------------' in frame, frame
        assert b'Alpha' in frame and b'Beta' in frame, frame
        assert b'[' not in frame and b']' not in frame, frame

    def search_filtered(frame):
        assert b'Alpha' in frame and b'Beta' not in frame, frame
        assert b'[' not in frame and b']' not in frame, frame

    def shortcuts_restored(frame):
        assert b'[b]' in frame and b'Beta' in frame and b'Alpha' not in frame, frame
        assert b'-----------------' not in frame, frame

    code, output, _ = run(history, data, [
        (b'/', search_open), (b'alpha', search_filtered),
        (b'\x1b', shortcuts_restored), (b'\x03', None)])
    assert (code, output) == (1, b'')
    assert open(history, 'rb').read() == previous
    # Every input stays searchable, including beyond the shortcut capacity.
    full = b''.join(f'id{n}\tItem{n}\n'.encode() for n in range(100))
    code, output, screen = run(os.path.join(directory, 'full.json'), full, b'/Item99\r')
    assert (code, output) == (0, b'id99\n')
    assert b'100 searchable' in screen
    assert len(json.load(open(os.path.join(directory, 'full.json')))['items']) == 1
    # Fresh lists ignore shortcut presses; Escape leaves search before cancelling.
    fresh = os.path.join(directory, 'fresh.json')
    code, output, screen = run(fresh, data, b'b/absent\r\x03')
    assert (code, output) == (1, b'')
    initial = screen.split(b'\x1b[2J')[1]
    initial = initial.split(b'\x1b[2J')[0]
    assert b'press / to search' in initial
    assert b'Alpha' not in initial and b'Beta' not in initial and b'searchable' not in initial
    assert not os.path.exists(fresh)
    # Search arrows choose another result; spaces are query text.
    code, output, _ = run(fresh, data, b'/\x1b[B\r')
    assert (code, output) == (0, b'private-beta\n')
    # Space toggles between the two most recently selected items.
    grouped = os.path.join(directory, 'groups.json')
    code, output, screen = run(grouped, data, b'/beta\r', group='project/goals')
    assert (code, output) == (0, b'private-beta\n')
    code, output, screen = run(grouped, data, b'/alpha\r', group='project/goals')
    assert b'\x1b[38;5;8m [' in screen, 'opening bracket is not dark gray'
    assert b'\x1b[38;5;8m]' in screen, 'closing bracket is not dark gray'
    assert (code, output) == (0, b'private-alpha\n')
    code, output, _ = run(grouped, data, b' ', group='project/goals')
    assert (code, output) == (0, b'private-beta\n')
    code, output, screen = run(grouped, data, b'/alpha\r', group='other-list')
    assert screen.find(b'Alpha') < screen.find(b'Beta'), 'group inherited another list order'
    assert (code, output) == (0, b'private-alpha\n')
    state = json.load(open(grouped))['groups']
    assert state['project/goals']['items'][0]['id'] == 'private-beta'
    assert state['other-list']['items'][0]['id'] == 'private-alpha'
    # With no second item, Space must do nothing; the following key cancels.
    code, output, _ = run(grouped, b'only\tOnly item\n', b' \x1b', group='singleton')
    assert (code, output) == (1, b'')
    code, output, screen = run(os.path.join(directory, 'selector.json'),
        b'stable-private\tvol/contexts/picker\tsecret-selector\n', b'/picker\r',
        extra=('--delimiter', '/', '--delimiter-color', '#aabbcc', '--delimiter-margin', ' '))
    assert (code, output) == (0, b'stable-private\n')
    assert b'secret-selector' not in screen and b'stable-private' not in screen
    plain = re.sub(rb'\x1b\[[0-9;?]*[A-Za-z]', b'', screen)
    assert b'vol / contexts / picker' in plain, plain
    assert b'\x1b[38;2;170;187;204m/' in screen, screen
    # The hidden selector repeats the path node, but must not be appended to
    # the label, including after restoring the selected item's history.
    goals = b'goal-one\t/projects/mrc/development\tdevelopment\ngoal-two\t/projects/bubblepicker\tbubblepicker\n'
    goal_history = os.path.join(directory, 'goal-selector.json')
    for key in (b'/development\r', b'd'):
        code, output, screen = run(goal_history, goals, key, group='mrc-goals')
        assert (code, output) == (0, b'goal-one\n')
        plain = re.sub(rb'\x1b\[[0-9;?]*[A-Za-z]', b'', screen)
        assert b'/projects/mrc/development' in plain, plain
        assert key == b'd' or b'/projects/bubblepicker' in plain, plain
        assert b'developmentdevelopment' not in plain and b'development\xef\xbf\xbddevelopment' not in plain, plain
        assert b'\xef\xbf\xbd' not in plain, plain
        assert b'goal-one' not in plain and b'goal-two' not in plain, plain
print('PTY: search, deferred keys, >62 inputs, groups, private fields, recency, cancellation, signals and restoration passed')
