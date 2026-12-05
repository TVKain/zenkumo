# The Zenkumo Instance as a container: `zenkumo serve` as a non-root user,
# with the Virtual Drive's home (its Catalog) in the /data volume, so it
# survives replacing the container.
#
#   docker run -d -p 127.0.0.1:7878:7878 -v zenkumo:/data IMAGE
#
# Its first start logs a one-time Setup Code (`docker logs`): sign in with
# it from the desktop app to make the Owner and choose the Passphrase,
# which creates the drive (ADR 0014). It starts locked after a restart,
# unless the Owner had it unlock itself; unlock it from a signed-in
# computer with `zenkumo unlock`. The
# Instance serves plain HTTP: publish the port only to this machine or a
# private network, or put a TLS reverse proxy in front of it.

# Where the binary comes from: `build`, from source, or `prebuilt`, the
# release binaries in dist/<arch>/zenkumo (see .github/workflows/release.yml).
ARG BINARY=build

FROM rust:1.99-slim-trixie AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked --bin zenkumo \
    && cp target/release/zenkumo /zenkumo

FROM scratch AS prebuilt
ARG TARGETARCH
COPY --chmod=755 dist/${TARGETARCH}/zenkumo /zenkumo

FROM ${BINARY} AS binary

FROM debian:trixie-slim
# Root certificates, to reach Providers such as Discord over HTTPS.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data --no-create-home zenkumo \
    && mkdir /data \
    && chown zenkumo:zenkumo /data
COPY --from=binary /zenkumo /usr/local/bin/zenkumo
USER zenkumo
ENV ZENKUMO_HOME=/data
# Everything the Instance writes is in /data, so the container can run
# with --read-only.
VOLUME /data
EXPOSE 7878
ENTRYPOINT ["zenkumo"]
# Inside the container, 0.0.0.0 is the only way to be reached at all; which
# machines can reach it is decided by how the port is published.
CMD ["serve", "--listen", "0.0.0.0:7878", "--allow-plain-http"]
