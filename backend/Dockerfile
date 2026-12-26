FROM rust:1.91.1-bookworm AS dependencies
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main(){}' > src/main.rs && cargo fetch --locked
ENV CARGO_BUILD_JOBS=4

# Keep compiled dependencies in exportable layers. The GitHub Actions cache
# does not carry BuildKit cache mounts between runners. Discard the stub and
# its artifacts before copying the real crate, regardless of source mtimes.
FROM dependencies AS test-deps
RUN rustup component add rustfmt clippy
RUN cargo clippy --locked --all-targets -- -D warnings && \
    cargo test --locked --no-run && \
    cargo clean --package nwuicu && rm src/main.rs

FROM test-deps AS checks
COPY assets/ assets/
COPY migrations/ migrations/
COPY src/ src/
# Export only the test binaries from this step, not the crate's incremental
# build directory. The dependency layer above stays available for the next run.
RUN cargo fmt --check && cargo clippy --locked --all-targets -- -D warnings && \
    cargo test --locked && \
    find target/debug/deps -maxdepth 1 -type f -executable -name 'nwuicu-*' -exec cp -t /tmp/ {} + && \
    cargo clean --package nwuicu

FROM debian:bookworm-slim AS test
COPY --from=checks /tmp/nwuicu-* /tests/
COPY --from=checks /usr/lib/*/libcrypto.so.3 /usr/local/lib/
COPY --from=checks /usr/lib/*/libssl.so.3 /usr/local/lib/
ENV LD_LIBRARY_PATH=/usr/local/lib
WORKDIR /app
CMD ["sh", "-ec", "[ \"${NWU_INTEGRATION:-}\" = 1 ] || exit 1; for test in /tests/*; do \"$test\" --include-ignored --test-threads=1; done"]

FROM dependencies AS release-deps
RUN cargo build --locked --release && \
    cargo clean --package nwuicu --release && rm src/main.rs

FROM release-deps AS build
COPY assets/ assets/
COPY migrations/ migrations/
COPY src/ src/
RUN cargo build --locked --release && \
    cp target/release/nwuicu /nwuicu && \
    /nwuicu version | grep -q '^NWU.ICU Rust ' && \
    cargo clean --package nwuicu --release && \
    mkdir -p /runtime && \
    ldd /nwuicu | awk '{for(i=1;i<=NF;i++)if ($i ~ /^\//)print $i}' | xargs -r cp -L --parents -t /runtime && \
    cp -L --parents /etc/ssl/certs/ca-certificates.crt /usr/share/zoneinfo/Asia/Shanghai /runtime && \
    cp /nwuicu /runtime/
ARG UPLOAD_UID=10001
ARG UPLOAD_GID=10001
RUN mkdir -p /runtime/etc /runtime/app/media /runtime/app/data /runtime/app/guest-uploads /runtime/app/tmp && \
    chown -R "$UPLOAD_UID:$UPLOAD_GID" /runtime/app && \
    printf 'nwuicu:x:%s:%s:NWU.ICU:/app:/sbin/nologin\n' "$UPLOAD_UID" "$UPLOAD_GID" > /runtime/etc/passwd

FROM scratch AS runtime
ARG UPLOAD_UID=10001
ARG UPLOAD_GID=10001
ARG BACKEND_COMMIT=unknown
ARG BACKEND_GITHUB_URL=
LABEL org.opencontainers.image.source=$BACKEND_GITHUB_URL org.opencontainers.image.revision=$BACKEND_COMMIT
COPY --from=build /runtime/ /
COPY deploy/*.conf /app/deploy/
WORKDIR /app
USER $UPLOAD_UID:$UPLOAD_GID
ENV TMPDIR=/app/tmp TZ=Asia/Shanghai
RUN ["/nwuicu","version"]
EXPOSE 8000
CMD ["/nwuicu","serve"]
