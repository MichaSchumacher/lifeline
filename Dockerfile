# Lifeline-Server
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release -p lifeline-server

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 lifeline
COPY --from=build /src/target/release/lifeline-server /usr/local/bin/lifeline-server
USER lifeline
ENV LL_LISTEN=0.0.0.0:8080
EXPOSE 8080
CMD ["lifeline-server"]
