# mrc-queue

Queue stores ordered submission packages, reservations and retained handoffs in the managed SQLite database. Host controls admission, cancellation, drain and continuation. Submit composes changes that need both the original input and a prepared runtime.

Run `mrc-queue describe --json` to discover the executable contract. Each `mrc-queue invoke` accepts one newline-terminated `mrc-component` request. Provide the absolute managed database path in `config.database_path`. The process returns a correlated product on stdout and structured error reports on stderr. Its public collection operations use the same Wire request and result types as the managed client. Atomic handoff operations use that same component frame.

```json
{"protocol":"mrc-component","version":1,"trace_id":"11111111-1111-4111-8111-111111111111","operation":"queue_create","config":{"database_path":"/home/me/.local/share/mrc/submissions.sqlite"},"input":{"name":"Work"}}
```

The parent directory must exist. The first admitted storage request creates a private managed database if the path is absent. Host selects that database with `mrcd --queue-database PATH` and invokes `mrc-queue` from PATH or the executable selected by `MRC_QUEUE_BIN`. Omit the Host option for a deployment without Queue. Use a distinct path for each managed store. Prior standalone text databases and legacy State exports retain their original formats.

A successful drain can continue to the next pending package. A definite process failure stops admission of subsequent items and clears automatic continuation. The next explicit start resumes from the remaining items. Interruption and uncertain settlement retain the handoff for explicit investigation and recovery. A lost reply to a mutation requires inspecting the collection before retrying.
