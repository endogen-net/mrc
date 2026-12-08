# mrc-bubblepicker

A persistent, single-keystroke terminal picker for MRC. Uses the terminal's
**alternate screen**, restoring the previous view on exit. Keys are learned only
when you select items; new items are found using `/` search.

## Build and run

Requires Rust 1.88+ on Unix/Linux and a controlling terminal (`/dev/tty`).

```sh
make -C ../..
printf 'goal-123\tInvestigate startup\ngoal-456\tRelease checklist\n' |
    ../../build/release/bin/mrc-bubblepicker --group mrc-goals
```

Each UTF-8 input line is `identifier<TAB>print[<TAB>selector]`:

- **identifier** is supplied by the caller, stable, and never rendered. Selection
  writes exactly that identifier plus a newline to stdout.
- **print** is the displayed name. Changing it does not change
  the item's identity, selection history, or existing key.
- **selector** is optional, hidden text used to suggest shortcuts. Omitted or empty uses
  the displayed name. Existing keys remain stable when the selector changes; new assignments
  and displaced-item repair use the current selector.
- Names may repeat; identifiers must be unique and contain no control characters.
  Empty identifiers/names and malformed lines are errors. Blank lines are ignored.
  Tabs separate fields; more than three fields are rejected.
- Input is read to EOF before opening the picker. Terminal input and display use
  `/dev/tty`, so stdout can be captured or piped without capturing the interface.

```sh
selected=$(printf 'id-1\tFirst task\nid-2\tSecond task\n' |
    mrc-bubblepicker --group mrc-goals)
```

Pass a stable **`--group ID`** identifying the list owner/use (for example,
`mrc-goals` or `project-x/tasks`). Each group remembers its own order and keys,
even when item identifiers overlap. The group identifier is not displayed.

**Space** immediately selects the **second remembered item in the full list**, regardless
of scrolling, and bubbles it to the top. Repeated invocations let you toggle
between the two most recent items. With fewer than two items, Space does nothing.
Shortcut brackets are dark gray; the key itself remains cyan.

With no remembered shortcuts, the initial view shows only `press / to search`.
Press **`/`** to replace the shortcut view with a labeled search bar and a dashed
separator. All input items appear immediately below it, without shortcut keys or
key brackets. Typing filters these results by display name (case-insensitive substring).
Type to filter, use arrows/PageUp/PageDown/Home/End to navigate, and **Enter** to
select the highlighted result. Selection assigns a key and moves it to the top.
Backspace edits the query; Escape leaves search without selecting. Spaces and
shortcut letters are ordinary query text in search mode. Identifiers/selectors
are not searched. With no history, no shortcuts are assumed: press `/` first.

Outside search, `Esc` or `Ctrl-C` cancels, with no stdout and no history changes. Up/Down,
PageUp/PageDown, and Home/End scroll. A key works even if its item is offscreen.
Shortcut letters are case-sensitive: `i` and `I` select different items.

Exit codes: **0** selection, **1** cancelled or empty input, **2** input, terminal,
or persistence error. Errors go to stderr. History is saved before emitting a
selection; a save failure does not emit an identifier.

## Display delimiters

```sh
printf 'goal-123\tvol/contexts/bubblepicker\tbubblepicker\n' |
    mrc-bubblepicker --group directories \
        --delimiter '/' --delimiter-color dark-grey --delimiter-margin ' '
```

This displays `vol / contexts / bubblepicker`, chooses keys from `bubblepicker`, and
returns `goal-123` on selection. The identifier and selector are never displayed.

- `--delimiter STRING`: literal, nonempty string to style wherever it occurs in print.
  Disabled by default; supports multi-character delimiters such as `::`.
- `--delimiter-color COLOR`: named crossterm color (for example `dark-grey`, `cyan`,
  `dark-blue`, `reset`), ANSI index `0`–`255`, or `#RRGGBB`. Default: `dark-grey`.
- `--delimiter-margin TEXT`: literal text placed on both sides of every delimiter.
  Default: one space. Use `''` for no margin, or `'  '` for two spaces per side.

Delimiters at the beginning/end and adjacent delimiters are styled too. These settings
only change rendering, not input parsing, identifiers, selectors, history, or key matching.
Expanded labels are clipped to terminal-cell width. Delimiters and margins cannot contain
terminal control characters.

## Local interactive testing

From the MRC root, after building, use an explicit temporary history file:

```sh
printf 'one\tFirst item\ntwo\tSecond item\n' |
    build/release/bin/mrc-bubblepicker --group manual-test --history /tmp/mrc-picker-test.json
```

Repeat to check recency and shortcut persistence without changing ordinary
picker history. Only the selected identifier is written to stdout.

## Ordering and key policy

There are 62 keys: `a–z`, `0–9`, `A–Z`. Selected items appear in descending
last-selection order. Selecting moves an item to the top without changing its
key. Never-selected items have no keys and appear only in search. Legacy history
entries with no selection timestamp are ignored. All input items stay searchable,
even when the shortcut list has reached its 62-item capacity.

The initial best-effort policy is deliberately explicit so it can be tuned:

1. Try name letters in lowercase, in their order of appearance (case-insensitive).
2. Try any other free lowercase key in `a–z` order.
3. Try name digits, then other free digits in `0–9` order.
4. Only then try name letters in uppercase, followed by other free `A–Z` keys.

Related keys can still be reclaimed under the bottom-half rule below; unrelated
fallback keys are only used when free. This policy applies to new assignments and
repairs; existing saved assignments remain stable.

For example, `Item9` tries `i`, `t`, `e`, `m`, then other lowercase keys,
before considering digits or uppercase.
Unicode labels are supported; only ASCII letters/digits generate related keys.
Terminal controls in labels are replaced for rendering, not executed.

Only when selecting a previously unassigned item, a preferred key may be reclaimed from an existing
item in the **bottom half** (the first `ceil(n/2)` are protected). This may happen
even when unrelated keys are free. The boundary is measured before each admission.
The displaced item keeps its position and gets a free related or fallback key;
it does not steal recursively. At capacity, the previous bottommost item is
removed to free a key. If the displaced owner was itself bottommost, it is removed.
Without a reclaimable related key, a new item uses a free fallback key or evicts
the bottommost item. New arrivals in the same invocation do not steal from one
another, although capacity eviction still applies.

Receiving input never allocates keys or evicts remembered items. Eviction removes
only a shortcut/history entry, not the input item: it can be found and selected
again through search. The default view contains only previously selected items.

## Persistence

Default history path:

- `$XDG_STATE_HOME/bubblepicker/history.json` if XDG_STATE_HOME is absolute;
- otherwise `$HOME/.local/state/bubblepicker/history.json`.

The `bubblepicker` storage directory is deliberately retained from the imported
standalone program. Renaming the executable must not reset remembered shortcuts
or silently migrate user data. `--history` remains the explicit storage selector.

Use `--group ID` for independent lists within this file. Omitting it uses the
original ungrouped history, preserved for compatibility. Group IDs are nonempty,
case-sensitive UTF-8 strings without control characters; they are JSON keys,
not filesystem paths. Use `--history PATH` to override the whole storage file. History associates keys and
last-selection timestamps with **identifiers**, not names. Absent items retain
history but reserve no active keys. Returning items regain their preferred key
where possible; conflicts favor more recently selected items. Available items
evicted from the picker are removed from history when a selection is committed.
Only current stdin items can be selected.

History is JSON, replaced atomically, with a sibling `.lock` file held while the
picker is open. The lock covers all groups in that file. A second picker using the same file
fails rather than losing
updates. Corrupt history produces an error rather than silently discarding it.
Cancellation does not commit admissions or key changes. Absent-item history is
currently retained indefinitely.

## Development and installation

```sh
# From the MRC root:
make
make install                 # ordinary user: ~/.local/bin
cargo test --locked --manifest-path components/bubblepicker/Cargo.toml
MRC_TEST_BUBBLEPICKER="$PWD/build/release/bin/mrc-bubblepicker" \
    cargo test --locked --manifest-path components/cli/Cargo.toml --test terminal bubblepicker_real -- --ignored
```

The terminal integration tests require Python 3 and exercise a real pseudoterminal
with separate piped stdin/stdout. They check hidden identifiers, one-key output,
rename/recency persistence, deferred keys, search, lists over 62 items, resizing, cancellation, signals,
and terminal restoration. MRC's root Makefile builds this component, stages the
binary in `build/PROFILE/bin`, installs it with the other ordinary executables,
and includes it in the Witch bundle. `make install` never compiles; it supports
`PREFIX`, `BINDIR`, and `DESTDIR`. There is no second component installer.

## Integration boundary and import review

Imported from the local Bubble Picker project. The picker remains an independent
terminal process, not a runtime service or model tool. It owns candidate parsing,
selection/key policy, rendering and its locked history store. The CLI supplies
stable IDs and labels, suspends its editor, validates the returned ID and resumes
the terminal; it does not duplicate selection logic or read picker history.

The CLI resolves `mrc-bubblepicker` through its existing component resolver:
an explicit `MRC_COMPONENT_BIN_DIRECTORY` is authoritative, otherwise `PATH` is
used. This also selects the bundled copy in recovery clients. It never falls
back to an unrelated legacy `bubblepicker` executable.

Review covered input/ID validation, control-safe rendering, selection policy,
locking and atomic history publication, cancellation/signals and the existing
unit/CLI/PTY tests. No network, credential or command-execution capability was
found in the imported picker. The import preserves the selection algorithm and
history format. One cleanup gap was corrected: normal terminal-restoration
failure now fails the selection before history/stdout publication; fallback
Drop cleanup failures are reported on stderr instead of silently discarded.

The all-groups history lock while the picker is open and indefinite retention
of absent-item history are existing explicit behavior, not new MRC resource
ownership. Import review is not a dependency-license audit or live-terminal
acceptance; test execution and deployment must be reported separately.
