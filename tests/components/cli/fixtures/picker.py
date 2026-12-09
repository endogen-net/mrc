#!/usr/bin/python3
"""PTY picker fixture: keyboard is the controlling tty, not candidate stdin."""
import os, sys, termios
rows = sys.stdin.readlines()
assert sys.argv[1:] == ['--group', 'mrc-goals']
assert rows[0] == 'chosen\ta goal\ta goal\n'
fd = os.open('/dev/tty', os.O_RDWR)
flags = termios.tcgetattr(fd)[3]
assert flags & termios.ICANON
assert flags & termios.ECHO
os.write(fd, b'picker-ready\n')
os.read(fd, 1024)
os.close(fd)
mode = os.environ['MRC_PROMPT_TEST_CHILD']
if mode == 'picker-cancel':
    sys.exit(1)
if mode == 'picker-error':
    sys.exit(2)
sys.stdout.write(rows[0].split('\t', 1)[0] + '\n')
