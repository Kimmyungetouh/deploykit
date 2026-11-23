CARGO ?= cargo
CARGO_TARGET_DIR ?= target
.PHONY: build install test smoke dist

build:
	$(CARGO) build --locked --release --target-dir "$(CARGO_TARGET_DIR)"
	@mkdir -p bin
	install -m 755 "$(CARGO_TARGET_DIR)/release/deploykit" bin/deploykit

install:
	./install.sh

test:
	$(CARGO) test --locked

smoke: build
	./tests/smoke.sh ./bin/deploykit

dist:
	CARGO="$(CARGO)" ./scripts/package.sh
