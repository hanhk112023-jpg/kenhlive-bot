# syntax=docker/dockerfile:1
FROM rust:1-slim-bookworm AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
# Build phụ thuộc trước để tận dụng cache layer.
RUN mkdir src && echo 'fn main() {}' > src/main.rs && cargo build --release --locked && rm -rf src target/release/fcmhub-telegram-rust*
COPY src ./src
RUN touch src/main.rs && cargo build --release --locked

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
    && useradd --system --create-home --uid 10001 bot && mkdir /data && chown bot /data
COPY --from=build /app/target/release/fcmhub-telegram-rust /usr/local/bin/bot
# Dữ liệu thẻ mẫu ban đầu; volume /data giữ SQLite bền vững giữa các lần chạy.
COPY --chown=bot data/bot.sqlite3 /opt/seed/bot.sqlite3
COPY --chown=bot data/seed_cards.json /opt/seed/seed_cards.json
USER bot
ENV DB_PATH=/data/bot.sqlite3
ENV SEED_CARDS_PATH=/opt/seed/seed_cards.json
VOLUME /data
CMD ["sh", "-c", "[ -f \"$DB_PATH\" ] || cp /opt/seed/bot.sqlite3 \"$DB_PATH\"; exec bot"]
