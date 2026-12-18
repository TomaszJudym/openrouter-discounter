# fmt check, clippy (deny warnings), tests
check:
    cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test

fmt:
    cargo fmt

build:
    cargo build --release

dry-run:
    cargo run --release -- --dry-run
