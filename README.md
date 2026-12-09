<img src="img/logo/mrc.svg" alt="MRC logo" width="360">

# MRC - Model Runtime Components

[Watch a video demonstration of MRC](https://www.youtube.com/watch?v=4t_Be5JLLxE)

## Features

| Feature | Description |
|---|---|
| **Dynamic reasoning** | The model adjusts its own reasoning level. |
| **Lean context management** | Rolling history and on-demand retrieval of earlier information. |
| **Transparent diagnostics** | See execution as it happens, without progress spinners. |
| **Modular runtimes** | Combine independent components for different purposes. |
| **Live control** | Steer and inspect ongoing model interactions. |
| **Independent recovery** | Wizard and Witch provide paths to investigate and repair failures. |

[More features](https://mrc.endogen.net/?doc=FEATURES.md)

## What MRC is

MRC is a modular environment for interacting with AI models and executing model-requested operations on a target computer. It consists of independent components that can be assembled into runtimes for different purposes.

At its core is *model interaction*: submitting a prompt to a model, executing the tool calls it returns, and feeding the results back until the model produces a final answer.

MRC uses *model interaction* rather than *agent* as its foundational concept. Model interaction, tool execution, state retention, context construction, and runtime management are distinct mechanisms that can be understood, configured, and combined as needed.

A runtime can be as simple as a stateless interaction called by a script, or it can include persistent history, context management, and execution across multiple hosts. The supplied terminal client and its project-management features are applications built on this foundation; they do not define it.

## Warning

By design, MRC has no separate permission system and no general approval gates. In its default configuration, the AI model can execute commands with the full operating-system permissions of the account running the executor, including outside the current project's working directories. MRC will not ask for approval before executing ordinary tool calls.

**The responsibility for directing the AI and understanding the consequences of its operations is yours.**

You are expected to know the system you are working with, recognize when you lack sufficient knowledge, and investigate before acting. You should make your intentions clear through dialogue with the AI rather than leaving critical decisions to its assumptions.

The model can misunderstand instructions or make mistakes. MRC does not attempt to compensate for this through application-level permission restrictions. Use conventional Linux permissions and isolation mechanisms to establish the access boundaries you consider appropriate.

MRC is provided without warranty, subject to the disclaimer and limitation of liability in the [Apache License 2.0](LICENSE).

## Installation

### Requirements

- Linux
- OpenAI ChatGPT/Codex account
- Git
- Rust/Cargo
- A C build toolchain
- GNU Make
- Bash

### Build and install

Run these commands as your regular user to build and install MRC:

```sh
git clone https://github.com/endogen-net/mrc.git
cd mrc
make
make install
```

**User-local installation is recommended.** `make install` places the binaries in `~/.local/bin` without requiring root privileges.

The installation directory must be in `PATH` wherever MRC is invoked, including non-interactive SSH sessions. For a user-local installation, add `$HOME/.local/bin` to the environment's `PATH` (for example, `export PATH="$HOME/.local/bin:$PATH"`). A working login shell does not imply that non-login SSH commands receive the same environment. `make install` prints a notice when the installation directory is absent from its current `PATH`; it does not modify shell configuration. MRC does not add search directories or fall back to another installation when executable lookup fails.

For a system-wide installation in `/usr/local/bin`, replace the final command with `sudo make install`.

Both installation methods keep configuration and data under the respective user accounts. A system-wide installation does not require running MRC as root.

### Setup

After installation, start Witch as your regular user:

```sh
mrc-witch
```

Follow the sign-in prompt to authenticate with your OpenAI ChatGPT/Codex account. Upon successful authentication, you will reach the `witch >` prompt.

Start by asking Witch:

> What would a default MRC setup involve?

Discuss the setup until you understand what it entails. Once you are satisfied, simply say:

> Set that up for me.

MRC is designed to be configured and maintained through dialogue with AI, without requiring you to edit configuration files manually. You do not need to know the configuration syntax, but you are expected to understand the implications of the operations you direct the AI to perform.

The default setup includes a live test prompt to verify that the ordinary environment works. Witch reports what it configured and whether the test succeeded.

Once setup is complete, press `Ctrl+D` or type `/detach` to return to the shell.

Start the supplied terminal client:

```sh
mrc-cli
```

## Basic usage

Start `mrc-cli` to enter your default Goal. Type a prompt and press Enter. MRC displays model responses, tool execution, and diagnostics in the terminal as the work progresses.

### Goals

A Goal is a named body of work with its own stated purpose, working directories, instructions, and interaction history. You can maintain separate Goals for different projects and tasks, switching between them without losing continuity.

Press `Ctrl+G` or type `/goal` to select a Goal. You can ask the model to create and configure Goals for you.

### Controlling a Run

While a Run is in progress, you can observe its execution and intervene when necessary.

| Command | Description |
|---|---|
| `/steer` | Give additional instructions to the ongoing Run. |
| `/pause` | Pause the Run at the next execution boundary. |
| `/inspect` | Examine the Run and its recorded operations. |
| `/resume` | Continue a paused Run. |
| `/queue` | View queued work. |


You can detach the client while work continues under the host service. Multiple clients can also attach to the same Goal and receive live updates simultaneously.

### Wizard and recovery

Press `Ctrl+W` or type `/wizard` to visit Wizard for the current Goal. Wizard can inspect an ongoing Run, investigate failures, and help configure or repair the system.

Press `Ctrl+D` or type `/detach` to return to the ordinary CLI.

If the ordinary environment or Wizard cannot start, run `mrc-witch` independently from the shell to investigate and repair the installation.

For guidance, simply ask the model through the ordinary CLI, Wizard, or Witch.

## Configuration and data files

MRC follows the Linux XDG directory conventions. Configuration and data are kept under the user's account, even with a system-wide installation.

| Location | Contents |
|---|---|
| `~/.config/mrc/` | Environment configuration, runtime profiles, and tool profiles. |
| `~/.local/share/mrc/` | Goals, interaction history, and retained artifacts. |
| `~/.local/state/mrc/` | Operational state, service sockets, and CLI history. |

Wizard and Witch maintain separate environments and data directories. Witch operates independently of the ordinary environment configuration.


## Contributions

Ideas, bug reports, and improvements are welcome through [GitHub Discussions](https://github.com/endogen-net/mrc/discussions).

A clear description of what you want to accomplish is enough. You do not need to submit code.

I use AI for implementation. Submitted code is treated as a working specification rather than something to merge directly.

See [CONTRIBUTING.md](CONTRIBUTING.md) for the contribution guidelines and terms.

## State of the project

MRC is in its early stages of release and active development. The system is operational, with further refinements and improvements to come.

I develop MRC in my spare time through an AI-assisted development process. I make the architectural and design decisions and evaluate the system through use, while AI handles the source-code implementation.

As MRC is one of my main tools, I expect to continue improving it through regular use.


## Further documentation

For technical documentation, features, examples, and development notes, visit [mrc.endogen.net](https://mrc.endogen.net).
