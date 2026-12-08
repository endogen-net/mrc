# Gateway and reverse SSH forwarding with systemd

Gateway owns its internal TLS listener and OPAQUE phrase authentication. An independent SSH
process forwards TCP connections; Gateway neither reads SSH configuration nor
creates or supervises tunnels. The relay needs no Gateway phrase or TLS key.

```text
Client <== TLS + channel-bound OPAQUE ==> relay:published-port
                                 |
                       reverse SSH forwarding
                                 |
                         127.0.0.1:local-port
                                 |
                              Gateway
```

## User-service composition

`../systemd/mrc-gateway.service` and `../systemd/mrc-gateway-tunnel.service` are
optional deployment examples, not installer actions. They assume:

- Gateway is installed at `/usr/local/bin/mrc-gateway` by `sudo make install` with its default prefix;
- configuration and the private key-phrase file are in `~/.config/mrc/gateway/`;
- local dependencies use the service names `mrcd`, `mrc-broker` and
  `mrc-runtime-gate`; adjust the unit dependencies for a different deployment;
- the external SSH configuration is `~/.config/mrc/gateway/tunnel.ssh.conf`.

Install the built binary and units explicitly, after reviewing the paths:

```sh
# From the project root: build as the ordinary user, then install with sudo.
make
sudo make install
install -Dm644 components/gateway/systemd/mrc-gateway.service \
  ~/.config/systemd/user/mrc-gateway.service
install -Dm644 components/gateway/systemd/mrc-gateway-tunnel.service \
  ~/.config/systemd/user/mrc-gateway-tunnel.service
systemd-analyze --user verify ~/.config/systemd/user/mrc-gateway*.service
systemctl --user daemon-reload
systemctl --user enable --now mrc-gateway.service
```

For a custom installation prefix, adjust `ExecStart` explicitly. The installer
only builds/copies executables: it does not install units, migrate configuration,
reload systemd or restart services. After an upgrade, explicitly restart Gateway
when ready to activate the installed executable and any configuration migration.

Gateway wants the tunnel but does not require a working SSH connection. The tunnel
is ordered after Gateway. `PartOf=mrc-gateway.service` propagates explicit stop
and restart to the tunnel. Starting Gateway pulls in the tunnel again. SSH exits
on initial forwarding failure and systemd reconnects after ten seconds; Gateway
and hosted Model Interactions are not restarted by tunnel failure. A connection
can be unavailable while SSH detects a failed transport or reconnects; service
`active` alone does not prove the remote listener works.

The Gateway stop timeout exceeds its 25-second transport-cleanup window.
Stopping/restarting Gateway closes native-route connections but does not send
cancellation or certify hosted work has stopped. Gateway retains no observation
buffers or command ledger. Its control epoch changes; inspect native owner state
and never replay uncertain mutations after reconnection or restart.

Enabled user services start with the user manager. Boot-before-login startup also
requires user lingering (`loginctl show-user "$USER" -p Linger`); enabling lingering
is an explicit host administration choice, not a Gateway or installer operation.

## SSH configuration

Configure Gateway with local bind `127.0.0.1:17340`. Clients enter the relay's
reachable IP, published port and the shared key phrase. The same numeric port
on different hosts is fine. There is no phone profile or certificate setup.

An example `tunnel.ssh.conf` (substitute the host, identity and trusted host-key file):

```sshconfig
Host mrc-gateway-relay
    HostName relay.example.net
    User mrc-gateway-tunnel
    Port 22
    IdentityFile /absolute/private/path/tunnel_ed25519
    IdentityAgent none
    IdentitiesOnly yes
    UserKnownHostsFile /absolute/private/path/tunnel_known_hosts
    StrictHostKeyChecking yes
    BatchMode yes
    PasswordAuthentication no
    KbdInteractiveAuthentication no
    ForwardAgent no
    ForwardX11 no
    RequestTTY no
    ControlMaster no
    ControlPath none
    ExitOnForwardFailure yes
    ConnectTimeout 15
    ServerAliveInterval 30
    ServerAliveCountMax 3
    RemoteForward RELAY_INTERFACE_IP:17340 127.0.0.1:17340
```

Use a dedicated SSH key/account with public-key-only authentication, no session
channels (`MaxSessions 0`), remote TCP forwarding only, and `PermitListen` restricted
to that one relay address and port. A restricted authorized key can additionally
use `restrict,port-forwarding,permitlisten="RELAY_INTERFACE_IP:17340"`. Ensure the
account is eligible for public-key authentication under the relay's account/PAM
policy; do not enable password login merely to unlock an account.

A reachable remote bind requires `GatewayPorts clientspecified`, scoped to this
dedicated account, not a global relaxation. Include `AllowTcpForwarding remote`
and disable agent, X11 and stream-local forwarding. End a drop-in's `Match User`
block with `Match all` to avoid accidentally scoping later configuration.
Validate effective settings with `sshd -t` and `sshd -T -C ...` before reloading
SSHD; preserve administrative access and verify other users' settings are unchanged.

Host-key trust must already be established independently. Do not disable host-key
checking or automatically trust a new server during service startup. Keep keys,
and the shared phrase outside the source tree; use directory mode 0700 and
secret-file mode 0600. A public-address listener does not prove firewall or external
network reachability. Firewall policy is a separate explicit deployment action.

## Operations and focused acceptance

```sh
systemctl --user status mrc-gateway.service mrc-gateway-tunnel.service
journalctl --user -u mrc-gateway.service -u mrc-gateway-tunnel.service
systemctl --user restart mrc-gateway.service
systemctl --user stop mrc-gateway.service
```

Check the local and remote listeners, then verify channel-bound phrase
authentication, ping and a read-only Goal page through the actual remote listener.

Gateway's TLS, authentication, framing and parsing rejection diagnostics go to its
own stderr stream, captured under `mrc-gateway.service` in the systemd journal.
They are not sent to MRC Error retention. No Gateway log-file store or duplicate
archive is created; persistence and rotation follow the host journal configuration,
which these units do not change. Repeated reasons are counted and summarized once
per minute (also flushed on graceful shutdown), rather than logging every attempt.
Raw messages, credentials and arbitrary native parser text are never included.
These warnings describe a rejected connection, not failure of hosted work or proof
of an attack. Clean TLS disconnects are normal. A plain SSH forward does not convey
the internet client's IP to Gateway; connection IDs are local correlation IDs,
not source identities. Downstream components retain their own reporting behavior.

Where external access is not yet enabled, an administrative SSH TCP channel to
the relay's published listener can verify the reverse route without transferring
Gateway credentials there or claiming public reachability. Verify separately:

1. SSH termination reconnects the tunnel with Gateway's PID unchanged.
2. Gateway stop removes both services and the remote listener.
3. Gateway start and explicit restart bring both services back.
4. An updated v2 phone client connects using only IP, port and phrase, once network
   access is allowed. Wrong phrases and a TLS-terminating relay must fail.

Existing v1 deployments must be migrated deliberately: create a private phrase
file, replace `certificate`, `private_key` and `token_file` in Gateway configuration
with `key_phrase_file`, update clients, then explicitly install/restart Gateway.
Do not point the helper at an existing configuration directory or overwrite the
SSH identity/configuration. Old clients cannot connect to v2; there is no fallback.
Changing the phrase requires Gateway restart and re-entry on clients. Restart
still changes the command epoch; never replay uncertain requests during migration.

Do not submit model work just to test TCP/TLS routing. A read-only deployment probe
is not acceptance of prompt, steering, cancellation, output fanout or live-provider
behavior.
