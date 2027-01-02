# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 The Unlist contributors
# The server, without the window.
FROM rust:1.100.1-slim-trixie AS build
WORKDIR /src
COPY . .
RUN apt-get update && apt-get install -y --no-install-recommends cmake g++ make \
 && cargo build --release --locked --no-default-features

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tzdata \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 1000 --no-create-home unlist
COPY --from=build /src/target/release/unlist /usr/local/bin/unlist
ENV UNLIST_DATA_DIR=/data UNLIST_KEY_FILE=/key/unlist.key
EXPOSE 8000
VOLUME ["/data", "/key"]
# Docker makes missing folders as root. Hand them to the user without rights, and go on as that user.
ENTRYPOINT ["/bin/sh", "-c", "umask 077; chown -R unlist:unlist /data /key && exec setpriv --reuid=unlist --regid=unlist --init-groups unlist \"$@\"", "unlist"]
CMD ["serve"]
