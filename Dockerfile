# Build
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release

# Run
FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --create-home --shell /usr/sbin/nologin tailguard
COPY --from=build /src/target/release/tailguard /usr/local/bin/tailguard
USER tailguard
# Hosts such as Render set PORT themselves; this is the default for plain Docker.
ENV PORT=8080
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s CMD ["tailguard", "--version"]
ENTRYPOINT ["tailguard"]
CMD ["serve"]
