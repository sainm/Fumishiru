# API / worker 共通イメージ。開発用の設定とは別に本番候補の構成と実機受入が必要。
# 依存のビルドを先に済ませるため、マニフェストだけ先にコピーする層を分けている。

FROM rust:1-bookworm AS builder

WORKDIR /src

# 1) 依存だけをビルドする層。ソース変更でここが無効化されない。
COPY Cargo.toml Cargo.lock* ./
COPY crates/domain/Cargo.toml       crates/domain/Cargo.toml
COPY crates/contracts/Cargo.toml    crates/contracts/Cargo.toml
COPY crates/store/Cargo.toml        crates/store/Cargo.toml
COPY crates/providers/Cargo.toml    crates/providers/Cargo.toml
COPY crates/engine-rag/Cargo.toml   crates/engine-rag/Cargo.toml
COPY crates/engine-retrieval/Cargo.toml crates/engine-retrieval/Cargo.toml
COPY crates/engine-graph/Cargo.toml crates/engine-graph/Cargo.toml
COPY crates/app/Cargo.toml          crates/app/Cargo.toml
COPY crates/api/Cargo.toml          crates/api/Cargo.toml
COPY crates/worker/Cargo.toml       crates/worker/Cargo.toml

RUN mkdir -p crates/domain/src crates/contracts/src crates/store/src crates/providers/src \
             crates/engine-rag/src crates/engine-retrieval/src crates/engine-graph/src \
             crates/app/src crates/api/src crates/worker/src \
 && for d in domain contracts store providers engine-rag engine-retrieval engine-graph \
             app; do \
      echo "" > crates/$d/src/lib.rs; \
    done \
 && echo "fn main() {}" > crates/api/src/main.rs \
 && echo "" > crates/api/src/lib.rs \
 && echo "fn main() {}" > crates/worker/src/main.rs \
 && echo "" > crates/worker/src/lib.rs \
 && cargo build --locked --release --bin fumishiru-api --bin fumishiru-worker

# 2) 実ソースで差し替えて再ビルド（上の層のキャッシュが効く）
COPY crates ./crates
RUN touch crates/*/src/lib.rs crates/*/src/main.rs \
 && cargo build --locked --release --bin fumishiru-api --bin fumishiru-worker

RUN cargo build --locked --release -p app --example hash_password

FROM debian:bookworm-slim

RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl fonts-noto-cjk \
 && rm -rf /var/lib/apt/lists/*

COPY --from=builder /src/target/release/fumishiru-api    /usr/local/bin/fumishiru-api
COPY --from=builder /src/target/release/fumishiru-worker /usr/local/bin/fumishiru-worker

COPY --from=builder /src/target/release/examples/hash_password /usr/local/bin/fumishiru-hash-password

COPY --chmod=0755 deployment/docker/check-originals.sh /usr/local/bin/fumishiru-check-originals

# Old compose/entrypoint overrides continue working during rollout.
RUN ln -s fumishiru-api /usr/local/bin/systivra-api \
 && ln -s fumishiru-worker /usr/local/bin/systivra-worker \
 && install -d -m 0750 -o 10001 -g 10001 /data
VOLUME /data

USER 10001:10001
EXPOSE 8080
ENTRYPOINT ["fumishiru-api"]
