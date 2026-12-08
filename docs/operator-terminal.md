# Operator terminal

An interactive submission can offer the operator a foreground command. The model calls `user_terminal_interaction` with an absolute working directory and an argument list. For example, it can request `{"cwd":"/vol/contexts/mrc","argv":["sudo","make","install"]}`. The originating CLI shows the host, directory and exact arguments. F9 starts the command, Esc declines it, and an unanswered offer expires after 30 seconds. A second offer while the terminal is occupied returns `busy`.

The operator enters text directly in the child terminal. Command output stays visible there. The model receives the exit code, signal, or reason the command could not start. `outcome_unknown` means a confirmed result is unavailable and effects must be checked before another attempt. Existing Execute timeouts still apply. A CLI that closes or moves to another goal releases its return address. Another CLI watching the same goal cannot take its place.

## Enable in the working profile

During ordinary setup Witch creates or resolves the editable `default-custom` profile, then runs the installed Setup command against the ordinary environment. For an existing installation, run this as the owner of the profile after installing the rebuilt programs.

```sh
mrc-setup enable-operator-terminal --environment-config /absolute/path/to/environments/ordinary/config.yaml
```

By default this selects the terminal tool beside the running Setup executable. Supply `--tool-binary /absolute/executor/path/mrc-tool-terminal` if the installed path on the executor differs. Setup creates the `operator-terminal` tool profile and appends its reference to `default-custom` with a revision check. Repeating a successful setup preserves the saved profile. A conflicting existing binding or a revision pin that does not match the current tool-profile revision produces an error. Installation of binaries alone does not edit existing user profiles. Witch also includes the tool in its own invocation.

## Execution hosts

A local executor needs no transport settings. For a remote executor, configure the CLI's environment preferences, or its selected CLI preferences file, with the same explicit SSH connection used by the runtime's Run or Execute endpoint.

```yaml
terminal_requester_ssh:
  ssh_binary: /usr/bin/ssh
  config_file: /home/f/.ssh/config
  destination: mrc-build
```

The CLI uses the existing SSH forwarding implementation to allocate the remote requester socket. The remote tool submits its request there. F9 opens an interactive SSH command on the selected host. SSH credentials and host-key configuration belong to the operator. The default target follows the executor. A local Run with remote Execute, or remote Run with Execute local to Run, uses one declared SSH hop. Two successive SSH invocations or a mismatched connection produce `route_unavailable`. This routing assumes Submit and the submitting CLI share the local host namespace.

To select a different command host deliberately, define an alias in the same CLI preferences and set `terminal_target` in the tool profile's configuration for the tool executable.

```yaml
terminal_targets:
  staging:
    ssh_binary: /usr/bin/ssh
    config_file: /home/f/.ssh/config
    destination: staging-build
```

The values `local` and `remote_executor` are reserved. With no explicit override, an unavailable SSH route never redirects a remote command to the local host. The model's arguments contain no route, socket path, SSH credentials or client selector.

## Ownership and results

Each interactive CLI attachment creates a private leased Mailbox service and one logical mailbox with a dedicated terminal interface. The requester socket admits only a typed terminal offer for that binding. Its owner and consumer sockets remain private. Submit binds the requester when composing the opted-in tool configuration for a direct submission. Run and Execute follow their ordinary tool path. Detached submissions without a return address, one-shot CLI input, and queue or flow work return `no_attached_cli` when the tool is invoked.

| Result | Meaning |
| --- | --- |
| `exited` | The command returned `exit_code`. |
| `signaled` | The foreground process ended on `signal`. |
| `declined`, `expired`, `busy` | The operator declined, did not answer in time, or was handling another request. The command did not start. |
| `no_attached_cli`, `route_unavailable`, `unknown_target` | The intended terminal or configured route could not be reached before execution. |
| `launch_failed` | The CLI could not start the local command or SSH program. |
| `outcome_unknown` | The result was lost after dispatch, or SSH returned its ambiguous exit status 255. |

The SSH client returns the remote command's reported exit status. A failed remote `cd` or `exec` can therefore also produce a nonzero exit code. An SSH process killed locally cannot confirm remote completion.
