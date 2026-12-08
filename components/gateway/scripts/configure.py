#!/usr/bin/env python3
"""Configure Gateway with one shared key phrase. No client profile or certificate."""
import argparse
import getpass
import json
import os
import pathlib
import re
import sys
import unicodedata


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--directory', required=True, type=pathlib.Path)
    parser.add_argument('--bind', default='127.0.0.1:17340')
    parser.add_argument('--output-replay', action='store_true',
                        help='Retain output at Gateway and replay after reconnect (default: live-only)')
    parser.add_argument('--route', action='append', required=True, metavar='NAME=/ABSOLUTE/SOCKET',
                        help='Expose a named native service socket; repeat for more routes')
    parser.add_argument('--phrase-stdin', action='store_true',
                        help='Read one UTF-8 phrase line from stdin instead of prompting')
    args = parser.parse_args()
    routes = {}
    for route in args.route:
        name, separator, path = route.partition('=')
        if (not separator or not re.fullmatch(r'[A-Za-z0-9_.-]{1,128}', name)
                or not pathlib.Path(path).is_absolute() or len(path.encode('utf-8')) > 107
                or any(ord(c) < 32 or ord(c) == 127 for c in path) or name in routes):
            parser.error('Each route needs a unique NAME and absolute Unix socket path (at most 107 bytes)')
        routes[name] = path
    if len(routes) > 128:
        parser.error('At most 128 routes are supported')
    if args.phrase_stdin:
        raw = sys.stdin.buffer.read(1027)
        if raw.endswith(b'\n'):
            raw = raw[:-1]
            if raw.endswith(b'\r'):
                raw = raw[:-1]
        try:
            phrase = raw.decode('utf-8')
        except UnicodeDecodeError:
            parser.error('Phrase must be UTF-8')
    else:
        # getpass otherwise falls back to echoed stdin in some environments.
        if not sys.stdin.isatty():
            parser.error('Use a terminal or --phrase-stdin; never pass secrets as arguments')
        phrase = getpass.getpass('Shared key phrase: ')
        if phrase != getpass.getpass('Repeat key phrase: '):
            parser.error('Phrases do not match')
    if not 16 <= len(phrase.encode('utf-8')) <= 1024 or any(
            unicodedata.category(c) == 'Cc' for c in phrase):
        parser.error('Phrase requires 16 to 1024 UTF-8 bytes without control characters')
    # Create a fresh directory only; never overwrite an existing deployment.
    os.umask(0o077)
    directory = args.directory.absolute()
    directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    secret = directory / 'key-phrase'
    with secret.open('x', encoding='utf-8') as stream:
        stream.write(phrase + '\n')
    config = dict(bind=args.bind, key_phrase_file=str(secret), routes=routes,
                  output_replay=args.output_replay)
    with (directory / 'gateway.json').open('x', encoding='utf-8') as stream:
        stream.write(json.dumps(config, indent=2) + '\n')
    print('Created gateway.json and private key-phrase file. '
          'On the client enter IP, port and the same phrase. No profile is needed.')


if __name__ == '__main__':
    main()
