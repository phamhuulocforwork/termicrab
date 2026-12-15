LAB := docker/ssh-lab
COMPOSE := docker compose -f $(LAB)/compose.yaml

.PHONY: dev dev-lint install icons ssh-lab-keys ssh-lab-up ssh-lab-down ssh-lab-reset ssh-lab-logs ssh-lab-ps ssh-lab-health ssh-lab-test ssh-lab-test-all

PREFIX ?= $(HOME)/.local

packaging/termicrab-128.png: assets/brand/logo.svg
	rsvg-convert -w 128 -h 128 $< -o $@

packaging/termicrab-256.png: assets/brand/logo.svg
	rsvg-convert -w 256 -h 256 $< -o $@

icons: packaging/termicrab-128.png packaging/termicrab-256.png

install:
	bash packaging/install.sh

# Rebuild and restart the app whenever a source file changes. State (vault
# unlock, tabs, SSH sessions) is lost on each restart; that is the tradeoff
# for not needing a hot-reload toolchain.
dev:
	cargo watch -c -i .superpowers -i docs -x run

# Continuous lint pass, for when you would rather not relaunch the GUI.
dev-lint:
	cargo watch -i .superpowers -i docs -x 'clippy --all-targets -- -D warnings'

ssh-lab-keys:
	bash $(LAB)/scripts/generate-keys.sh

ssh-lab-up:
	bash $(LAB)/scripts/initialize.sh

ssh-lab-down:
	$(COMPOSE) down --remove-orphans

ssh-lab-reset:
	bash $(LAB)/scripts/reset.sh $(ARGS)

ssh-lab-logs:
	$(COMPOSE) logs -f

ssh-lab-ps:
	$(COMPOSE) ps

ssh-lab-health:
	bash $(LAB)/scripts/healthcheck.sh

ssh-lab-test:
	cargo test --test ssh_lab -- --ignored

ssh-lab-test-all: ssh-lab-up ssh-lab-health ssh-lab-test
