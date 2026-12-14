.PHONY: fmt clippy test pre-push bench bench-quick

fmt:
	cargo fmt --all -- --check

clippy:
	cargo clippy --all-targets -- -D warnings

test:
	cargo test --release

pre-push: fmt clippy test

bench:
	cargo run --release -- all --rounds 5

bench-quick:
	cargo run --release -- all --rounds 1 --quick
