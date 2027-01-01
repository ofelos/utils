# Die glibc der Build-Umgebung ist die älteste, mit der das Programm läuft. Deshalb
# Debian bookworm und nicht das neuere System des CI-Runners.
FROM rust:1.101-bookworm AS build

RUN rustup component add clippy rustfmt

WORKDIR /build

COPY Cargo.toml Cargo.lock rustfmt.toml ./
COPY src src
COPY tests tests

RUN cargo fmt --check \
    && cargo clippy --locked --all-targets -- -D warnings \
    && cargo test --locked \
    && cargo build --locked --release \
    && install -D target/release/pdfmerge /out/pdfmerge

COPY licenses.sh ./
RUN ./licenses.sh > /out/pdfmerge-licenses.txt

# Nur das Ergebnis, zum Herausschreiben mit: docker build --output dist pdfmerge
FROM scratch
COPY --from=build /out/ /
