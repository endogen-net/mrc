# Build as the current user. Install copies the selected profile from this checkout.
# make [PROFILE=debug] [ALL=1]
# make install [PREFIX=/usr/local] [DESTDIR=] [PROFILE=debug]
.DEFAULT_GOAL := build
PREFIX ?= $(if $(filter 0,$(shell id -u)),/usr/local,$(HOME)/.local)
BINDIR ?= $(PREFIX)/bin
DESTDIR ?=
PROFILE ?= release
ALL ?= 0

# One standard Cargo cache outside the source tree; caller overrides win.
CARGO_TARGET_DIR ?= $(if $(strip $(XDG_CACHE_HOME)),$(XDG_CACHE_HOME),$(HOME)/.cache)/mrc/target
export CARGO_TARGET_DIR

ifeq ($(filter $(PROFILE),release debug),)
$(error PROFILE must be release or debug)
endif
ifeq ($(filter $(ALL),0 1),)
$(error ALL must be 0 or 1)
endif

# Cargo builds the required Wire crates through each consumer. The Wire workspace also includes test-only dependencies.
COMPONENTS := terminal-ui bubblepicker scratch reporting invocation error output output-registration auth state goal policy understanding artifact turn tools/exec tools/files tools/git tools/code tools/artifact tools/understanding execute runtime-gate tools/host tools/runtime tools/broker tools/goal tools/state tools/error tools/setup queue tools/queue context run mailbox host broker setup submit consolidate cli cron flow gateway wizard
CARGO_FLAGS := --locked $(if $(filter release,$(PROFILE)),--release)
BINARIES := mrc-error mrc-observe mrc-auth mrc-state mrc-goal \
 mrc-policy mrc-understanding mrc-artifact mrc-turn mrc-execute \
 mrc-runtime-invoke mrc-runtime-gate mrc-tool-host mrc-host-client mrc-tool-runtime \
 mrc-runtime-client mrc-tool-broker mrc-broker-client mrc-tool-goal mrc-tool-state \
 mrc-tool-error mrc-tool-setup mrc-queue mrc-tool-queue mrc-context \
 mrc-run mrc-submit mrc-consolidate mrc-tool-exec mrc-tool-files \
 mrc-tool-git mrc-tool-code mrc-tool-artifact mrc-tool-understanding mrc-mailbox \
 mrcd mrc-broker mrc-setup mrc-cli mrc-switch mrc-tool-terminal \
 mrc-run-scratch mrc-goal-scratch mrc-tool-compare mrc-tool-follow mrc-tool-inform mrc-tool-tmux mrc-crond mrc-cron mrc-flow mrc-gateway mrc-bubblepicker

# Install reads this profile even when the caller has a different Cargo cache.
RELEASE_DIR := build/$(PROFILE)/bin
SHARED := $(BINARIES) mrc-wizard mrc-bound-tool
install: programs := $(SHARED) mrc-witch
uninstall: programs := $(SHARED)
install-witch uninstall-witch: programs := mrc-witch

.PHONY: all build witch-bundle wizard-bundle install uninstall install-witch uninstall-witch print-target-dir
all witch-bundle wizard-bundle: build

print-target-dir:
	@printf '%s\n' "$(CARGO_TARGET_DIR)"

build: SHELL := /bin/bash
build:
ifeq ($(filter /%,$(CARGO_TARGET_DIR)),)
	$(error CARGO_TARGET_DIR must be absolute for suite builds)
endif
	@set -eu; \
	if ! command -v cargo >/dev/null 2>&1 && [[ -f "$${CARGO_HOME:-$$HOME/.cargo}/env" ]]; then \
		source "$${CARGO_HOME:-$$HOME/.cargo}/env"; \
	fi; \
	if ! command -v cargo >/dev/null 2>&1; then \
		printf 'Cargo is not available. Install Rust or add Cargo to PATH.\n' >&2; exit 1; \
	fi; \
	for component in $(COMPONENTS); do \
		printf '\n==> Building %s ($(PROFILE))\n' "$$component"; \
		if ! (cd "components/$$component" && cargo build $(CARGO_FLAGS)); then \
			printf 'Build failed: %s; remaining builds were not run.\n' "$$component" >&2; exit 1; \
		fi; \
	done
	@mkdir -p "$(RELEASE_DIR)"
	@printf '\n==> Staging executables in %s\n' "$(RELEASE_DIR)"
	@# A complete profile has a bundle packed from these exact executables.
	@rm -f "$(RELEASE_DIR)/mrc-witch"
	@install -C -m 0755 -t "$(RELEASE_DIR)" -- $(foreach name,$(BINARIES) mrc-wizard,"$(CARGO_TARGET_DIR)/$(PROFILE)/$(name)")
	@install -C -m 0755 "$(CARGO_TARGET_DIR)/$(PROFILE)/bound-tool" "$(RELEASE_DIR)/mrc-bound-tool"
	@printf '\n==> Packing mrc-witch from %s executables (compression may take a while)\n' "$(words $(SHARED))"
	@"$(CARGO_TARGET_DIR)/$(PROFILE)/wizard-pack" "$(RELEASE_DIR)" "$(RELEASE_DIR)/mrc-witch" $(SHARED)
	@printf '\n==> Build complete: %s executables in %s\n' "$(words $(SHARED) mrc-witch)" "$(RELEASE_DIR)"

install install-witch:
	@set -eu; \
	dest="$(DESTDIR)$(BINDIR)"; \
	printf '\n==> Checking %s executables from %s\n' "$(words $(programs))" "$(RELEASE_DIR)"; \
	for name in $(programs); do \
		src="$(RELEASE_DIR)/$$name"; \
		if [ ! -f "$$src" ] || [ ! -x "$$src" ]; then \
			printf 'Missing executable: %s. Run make PROFILE=$(PROFILE) first.\n' "$$src" >&2; exit 1; \
		fi; \
		if [ -d "$$dest/$$name" ]; then \
			printf 'Binary destination is a directory: %s\n' "$$dest/$$name" >&2; exit 1; \
		fi; \
	done; \
	install -d -- "$$dest"; \
	stage=$$(mktemp -d -- "$$dest/.mrc-install-XXXXXXXX"); \
	trap 'rm -rf -- "$$stage"' EXIT; \
	trap 'exit 1' HUP INT TERM; \
	printf '==> Staging %s executables for installation in %s\n' "$(words $(programs))" "$$dest"; \
	install -m 0755 -t "$$stage" -- $(foreach name,$(programs),"$(RELEASE_DIR)/$(name)"); \
	i=0; \
	for name in $(programs); do \
		mv -fT -- "$$stage/$$name" "$$dest/$$name"; \
		i=$$((i + 1)); \
		printf '  [%s/%s] Installed %s\n' "$$i" "$(words $(programs))" "$$dest/$$name"; \
	done; \
	printf 'Installed %s in %s\n' "$(if $(filter install-witch,$@),mrc-witch,MRC components including mrc-cli and mrc-wizard and the mrc-witch bundle)" "$$dest"; \
	case ":$$PATH:" in \
		*:"$(BINDIR)":*) ;; \
		*) printf 'Notice: %s is not in the current PATH. Add it to PATH wherever MRC is invoked, including non-interactive SSH sessions. Shell configuration was not changed.\n' "$(BINDIR)" >&2 ;; \
	esac

uninstall uninstall-witch:
	@set -eu; dest="$(DESTDIR)$(BINDIR)"; \
	for name in $(programs); do rm -f -- "$$dest/$$name"; done
