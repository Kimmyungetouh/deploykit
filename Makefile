CARGO ?= cargo
CARGO_TARGET_DIR ?= target
.PHONY: build install test smoke dist

build:
	$(CARGO) build --locked --release --target-dir "$(CARGO_TARGET_DIR)"
	@mkdir -p bin
	install -m 755 "$(CARGO_TARGET_DIR)/release/depkit" bin/depkit

install:
	./install.sh

test:
	$(CARGO) test --locked

smoke: build
	./tests/smoke.sh ./bin/depkit

dist:
	CARGO="$(CARGO)" ./scripts/package.sh
