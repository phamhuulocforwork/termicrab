LAB := docker/ssh-lab
COMPOSE := docker compose -f $(LAB)/compose.yaml

.PHONY: ssh-lab-keys ssh-lab-up ssh-lab-down ssh-lab-reset ssh-lab-logs ssh-lab-ps ssh-lab-health ssh-lab-test ssh-lab-test-all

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
